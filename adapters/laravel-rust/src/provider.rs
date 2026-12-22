//! The service provider.
use std::sync::Arc;

use laravel::{
    config::{Config, Env},
    container::{Container, Registrar},
    foundation::ServiceProvider,
};

use crate::{Astrolab, AstrolabConfig, Report, Reports};

/// Registers Astrolab: `providers.add(AstrolabServiceProvider::default())`.
#[derive(Default)]
pub struct AstrolabServiceProvider {
    reports: Vec<Arc<dyn Report>>,
}

impl AstrolabServiceProvider {
    /// Adds named reports, usually written with [`crate::reports!`].
    #[must_use]
    pub fn with_reports(mut self, reports: Vec<Arc<dyn Report>>) -> Self {
        self.reports.extend(reports);
        self
    }
}

impl ServiceProvider for AstrolabServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        config.discover(env!("CARGO_CRATE_NAME"), env);
    }

    fn register(&self, app: &mut Registrar) {
        app.singleton(async |app| {
            let config = app.config().section::<AstrolabConfig>().engine_config();
            Ok(Astrolab::new(config))
        });
        let reports = self.reports.clone();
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
