//! `#[report]` and the names the provider accepts at boot.

use astrolab_laravel::{AstrolabServiceProvider, Query, Report, ReportName, report, reports};
use laravel::testing::prelude::*;

#[report("signups")]
struct Signups;

impl Report for Signups {
    fn query(&self, q: Query) -> Query {
        q.count()
    }
}

/// Named by hand, so that auto-discovery cannot pick the bad name up.
struct Unnameable;

impl ReportName for Unnameable {
    fn name(&self) -> &'static str {
        "not a name"
    }
}

impl Report for Unnameable {
    fn query(&self, q: Query) -> Query {
        q.count()
    }
}

struct Underscored;

impl ReportName for Underscored {
    fn name(&self) -> &'static str {
        "weekly_signups"
    }
}

impl Report for Underscored {
    fn query(&self, q: Query) -> Query {
        q.count()
    }
}

struct Hyphenated;

impl ReportName for Hyphenated {
    fn name(&self) -> &'static str {
        "weekly-signups"
    }
}

impl Report for Hyphenated {
    fn query(&self, q: Query) -> Query {
        q.count()
    }
}

async fn boot(reports: Vec<std::sync::Arc<dyn Report>>) -> Result<(), String> {
    let app = Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_providers(move |providers| {
            providers.add(AstrolabServiceProvider::default().with_reports(reports));
        })
        .create();
    app.boot().await.map_err(|error| error.to_string())
}

#[test]
fn the_attribute_names_the_report() {
    assert_eq!(Signups.name(), "signups");
}

#[laravel::test]
async fn an_invalid_name_stops_the_boot_and_names_the_type() {
    let error = boot(reports![Unnameable]).await.unwrap_err();

    assert!(error.contains("Unnameable"), "{error}");
    assert!(error.contains("not a valid report name"), "{error}");
}

#[laravel::test]
async fn two_spellings_of_one_name_collide() {
    let error = boot(reports![Underscored, Hyphenated]).await.unwrap_err();

    assert!(error.contains("Underscored"), "{error}");
    assert!(error.contains("Hyphenated"), "{error}");
}

#[laravel::test]
async fn listing_one_report_twice_is_not_a_collision() {
    boot(reports![Signups, Signups]).await.unwrap();
}
