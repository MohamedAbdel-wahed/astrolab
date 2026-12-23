//! Shared helpers: the fluent form of every checked-in spec, and a minimal Laravel application.
#![allow(dead_code)]

use astrolab_laravel::core::spec::{Compression, Output};
use astrolab_laravel::{
    Astrolab, AstrolabConfig, AstrolabServiceProvider, Query, Report, ReportName, reports,
};
use laravel::foundation::ApplicationBuilder;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;

pub struct DailyRevenue;

impl ReportName for DailyRevenue {
    fn name(&self) -> &'static str {
        "daily-revenue"
    }
}

impl Report for DailyRevenue {
    fn query(&self, q: Query) -> Query {
        q.events("order_paid")
            .sum("amount")
            .group_by("city")
            .daily()
    }
}

pub fn configure() -> ApplicationBuilder {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_providers(|providers| {
            providers.add(AstrolabServiceProvider::default().with_reports(reports![DailyRevenue]));
        })
}

pub fn create() -> Application {
    configure().create()
}

/// The builder chain for each document in `spec/v1/examples`, keyed by file stem.
pub fn example(name: &str) -> Query {
    let december = ("2026-12-03T00:00:00Z", "2026-12-04T00:00:00Z");
    let month = ("2026-11-04T00:00:00Z", "2026-12-04T00:00:00Z");
    match name {
        "adhoc-distinct-monthly" => Astrolab::events()
            .where_("city", "Cairo")
            .count_distinct("user_id")
            .monthly()
            .between("2026-01-01T00:00:00Z", "2027-01-01T00:00:00Z"),
        "daily-revenue" => DailyRevenue
            .query(Astrolab::events())
            .named("daily-revenue")
            .between(month.0, month.1),
        "export-revenue-csv" => example("daily-revenue")
            .output(Output::Csv {
                filename: "revenue.csv".into(),
                compression: Compression::None,
                overwrite: false,
            })
            .cached(600.seconds()),
        "funnel-checkout" => Astrolab::funnel(["product_viewed", "added_to_cart", "order_paid"])
            .identity("user_id")
            .within(1.days())
            .between(month.0, month.1),
        "nginx-error-rate" => Astrolab::logs("nginx")
            .error_rate()
            .by_endpoint()
            .named("nginx_error_rate")
            .between(december.0, december.1),
        "nginx-slowest-endpoints" => Astrolab::logs("nginx")
            .slowest_endpoints(10)
            .between(december.0, december.1),
        "retention-signup" => Astrolab::retention("user_signed_up")
            .identity("user_id")
            .weekly()
            .days([1, 7, 30])
            .between("2026-06-01T00:00:00Z", "2026-12-04T00:00:00Z"),
        "security-failed-logins" => Astrolab::security()
            .failed_logins()
            .threshold(20)
            .per_minutes(10)
            .order_by_desc("peak")
            .between(december.0, december.1),
        other => panic!("no builder chain for example {other}: add one"),
    }
}

/// Operator config in which `security()` resolves to the `auth` log source.
pub fn example_config() -> AstrolabConfig {
    let mut config = AstrolabConfig::default();
    add_source(&mut config, "nginx", "nginx");
    add_source(&mut config, "auth", "nginx");
    config.core.security.source = Some(ident("auth"));
    config
}

/// Adds the core's documented log source `from` under `name`.
pub fn add_source(config: &mut AstrolabConfig, name: &str, from: &str) {
    let source = astrolab_laravel::core::config::Config::default().sources[&ident(from)].clone();
    config.core.sources.insert(ident(name), source);
}

pub fn ident(name: &str) -> astrolab_laravel::Ident {
    astrolab_laravel::Ident::new(name).expect("test identifier")
}

/// The builder chain for each conformance fixture's `spec.json`.
pub fn fixture(name: &str) -> Query {
    let attempt = |steps: &[&str]| {
        Astrolab::funnel(steps.iter().copied())
            .identity("user_id")
            .within(1.hours())
            .between("2026-11-10T00:00:00Z", "2026-11-11T00:00:00Z")
    };
    let hits = |zone: &str, days: u32| {
        Astrolab::events()
            .events("hit")
            .count_as("n")
            .daily()
            .timezone(zone)
            .last_days(days)
    };
    let threshold = || {
        Astrolab::events()
            .events("login_failed")
            .count_as("failures")
            .group_by("remote_addr")
            .threshold(20)
            .per_minutes(10)
            .between("2026-12-03T00:00:00Z", "2026-12-03T01:00:00Z")
    };
    match name {
        "agg-daily-revenue-by-city" => DailyRevenue
            .query(Astrolab::events())
            .named("daily_revenue")
            .between("2026-11-04T00:00:00Z", "2026-11-07T00:00:00Z")
            .order_by("bucket")
            .order_by("city"),
        "nginx-p95-slowest" => Astrolab::logs("nginx")
            .quantile("request_time", 0.95, "p95_request_time")
            .count_as("requests")
            .group_by_as("path", "endpoint")
            .order_by_desc("p95_request_time")
            .limit(10)
            .between("2026-12-03T00:00:00Z", "2026-12-04T00:00:00Z"),
        "funnel-three-step" => Astrolab::funnel(["product_viewed", "added_to_cart", "order_paid"])
            .identity("user_id")
            .within(1.days())
            .between("2026-11-10T00:00:00Z", "2026-11-12T00:00:00Z"),
        "funnel-abandon-then-convert" => {
            attempt(&["product_viewed", "added_to_cart", "order_paid"])
        }
        "funnel-duplicate-step-one-event" | "funnel-duplicate-step-two-events" => {
            attempt(&["x", "x"])
        }
        "funnel-equal-timestamps" => attempt(&["a", "b"]),
        "relative-window-africa-cairo" => hits("Africa/Cairo", 3),
        "relative-window-dst-spring-forward" => hits("America/New_York", 7),
        "retention-first-ever" => Astrolab::retention("signup")
            .return_event("login")
            .identity("user_id")
            .daily()
            .days([1, 3])
            .where_("plan", "pro")
            .between("2026-11-02T00:00:00Z", "2026-11-05T00:00:00Z"),
        "retention-censored" => Astrolab::retention("session_start")
            .identity("user_id")
            .weekly()
            .days([0, 1, 7])
            .between("2026-11-02T00:00:00Z", "2026-11-10T00:00:00Z"),
        "retention-dst-cairo" => Astrolab::retention("signup")
            .return_event("login")
            .identity("user_id")
            .daily()
            .days([1])
            .timezone("Africa/Cairo")
            .between("2026-10-27T21:00:00Z", "2026-10-29T22:00:00Z"),
        "threshold-sliding-evasion" => threshold().sliding(),
        "threshold-tumbling-misses-evasion" => threshold().tumbling(),
        other => panic!("no builder chain for fixture {other}: add one"),
    }
}
