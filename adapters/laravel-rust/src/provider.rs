//! The service provider.
use std::{path::Path, sync::Arc};

use astrolab::{config::SourceConfig, error::SpecIssue};

use laravel::{
    auth::{Ability, Authenticatable},
    config::{Config, Env},
    container::{Container, Registrar},
    foundation::ServiceProvider,
    time::ToSpan,
};

use crate::{
    Astrolab, AstrolabConfig, AstrolabSwitches, Error, Report, Reports,
    commands::{Compact, Doctor, Install, MakeReport, Prune, Update},
    dashboard::{self, Gate},
    track::flush_tracked,
};

/// Puts relative storage and log directories under the application's base path, so they do not
/// depend on the process working directory. Joining keeps an absolute directory as it is.
fn anchor(base: &Path, config: &mut astrolab::config::Config) -> Result<(), Error> {
    let logs = config
        .sources
        .values_mut()
        .filter_map(|source| match source {
            SourceConfig::Logs { base_dir, .. } => Some(base_dir),
            _ => None,
        });
    for directory in [&mut config.storage.root, &mut config.storage.export_dir]
        .into_iter()
        .chain(logs)
    {
        *directory = base
            .join(&directory)
            .into_os_string()
            .into_string()
            .map_err(|_| Error::SpecInvalid {
                issue: SpecIssue::Configuration,
            })?;
    }
    Ok(())
}

/// Registers Astrolab: `providers.add(AstrolabServiceProvider::default())`.
#[derive(Default)]
pub struct AstrolabServiceProvider {
    reports: Vec<Arc<dyn Report>>,
    gate: Option<Arc<dyn Gate>>,
}

impl AstrolabServiceProvider {
    /// Adds named reports, usually written with [`crate::reports!`].
    #[must_use]
    pub fn with_reports(mut self, reports: Vec<Arc<dyn Report>>) -> Self {
        self.reports.extend(reports);
        self
    }

    /// Says who may open the dashboard where `APP_ENV` is not `local`: a method of one of the
    /// application's policies, such as `AdminPolicy::view_dashboard`. Until this is called,
    /// nobody may. A method that takes `&User` refuses guests.
    ///
    /// ```no_run
    /// use astrolab_laravel::AstrolabServiceProvider;
    /// use laravel::auth::{Authenticatable, policy};
    /// # #[derive(Clone)] struct User { id: i64, is_admin: bool }
    /// # impl Authenticatable for User {
    /// #     type Id = i64;
    /// #     fn auth_id(&self) -> i64 { self.id }
    /// #     fn auth_password(&self) -> Option<&laravel::hash::PasswordHash> { None }
    /// #     fn remember_token(&self) -> Option<&str> { None }
    /// # }
    ///
    /// struct AdminPolicy;
    ///
    /// #[policy]
    /// impl AdminPolicy {
    ///     fn view_dashboard(user: &User) -> bool {
    ///         user.is_admin
    ///     }
    /// }
    ///
    /// # fn main() {
    /// AstrolabServiceProvider::default().with_gate(AdminPolicy::view_dashboard);
    /// # }
    /// ```
    #[must_use]
    pub fn with_gate<U: Authenticatable, M: 'static>(
        mut self,
        ability: impl Ability<U, (), M> + 'static,
    ) -> Self {
        self.gate = Some(dashboard::gate(ability));
        self
    }
}

impl ServiceProvider for AstrolabServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        config.discover(env!("CARGO_CRATE_NAME"), env);
    }

    fn register(&self, app: &mut Registrar) {
        app.ticks()
            .every(1.seconds(), flush_tracked)
            .name("astrolab:flush")
            .run_on_shutdown();
        app.commands().add::<Install>();
        app.commands().add::<Doctor>();
        app.commands().add::<MakeReport>();
        app.commands().add::<Compact>();
        app.commands().add::<Prune>();
        app.commands().add::<Update>();
        dashboard::routes(app, self.gate.clone());
        let enabled = app.config().section::<AstrolabSwitches>().enabled;
        if enabled && app.config().section::<AstrolabConfig>().schedule {
            // Prune deletes only what compact has verified, so it runs after it.
            for (command, at) in [("astrolab:compact", "03:00"), ("astrolab:prune", "04:00")] {
                app.schedule()
                    .command(command)
                    .daily_at(at)
                    .without_overlapping();
            }
        }
        app.singleton(async |app| {
            let mut config = app.config().section::<AstrolabConfig>().engine_config();
            anchor(&app.config().app.base_path, &mut config)?;
            let enabled = app.config().section::<AstrolabSwitches>().enabled;
            Ok(Astrolab::new(config).switched(enabled))
        });
        let reports = self.reports.clone();
        #[cfg(feature = "auto-discover")]
        let reports = [reports, crate::report::discovered()].concat();
        app.singleton(move |_| {
            let reports = reports.clone();
            async move { Ok(Reports::new(reports)?) }
        });
    }

    async fn boot(&self, app: &Container) -> laravel::Result<()> {
        app.resolve::<Astrolab>().await?;
        app.resolve::<Reports>().await?;
        Ok(())
    }
}
