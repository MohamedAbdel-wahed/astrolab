//! The `auto-discover` feature, and that nothing is discovered without it.

use astrolab_laravel::{Astrolab, AstrolabServiceProvider, Query, Report, report, reports};
use laravel::testing::prelude::*;

#[report("discovered")]
struct Discovered;

impl Report for Discovered {
    fn query(&self, q: Query) -> Query {
        q.count()
    }
}

fn create() -> Application {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_providers(|providers| {
            providers.add(AstrolabServiceProvider::default());
        })
        .create()
}

async fn run_it(app: &Application) -> Result<(), &'static str> {
    app.swap(Astrolab::fake());
    Astrolab::report("discovered")
        .last_days(1)
        .get()
        .await
        .map(drop)
        .map_err(|error| error.code())
}

#[cfg(feature = "auto-discover")]
#[laravel::test(app = create)]
async fn a_report_registers_itself(app: Application) {
    assert_eq!(run_it(&app).await, Ok(()));
}

#[cfg(feature = "auto-discover")]
fn listed() -> Application {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_providers(|providers| {
            providers.add(AstrolabServiceProvider::default().with_reports(reports![Discovered]));
        })
        .create()
}

#[cfg(feature = "auto-discover")]
#[laravel::test(app = listed)]
async fn listing_a_discovered_report_as_well_is_harmless(app: Application) {
    assert_eq!(run_it(&app).await, Ok(()));
}

#[cfg(not(feature = "auto-discover"))]
#[laravel::test(app = create)]
async fn without_the_feature_only_listed_reports_exist(app: Application) {
    let _ = reports![Discovered];
    assert_eq!(run_it(&app).await, Err("report_unknown"));
}
