//! Drives the Laravel Rust adapter for `scripts/cross_adapter.sh`.
//!
//! `spec|run <case>` prints one JSON line: the spec, or `{rows, meta}` or `{error}`.
//! `normalise` reads a spec document on stdin and prints it as the core's types write it, which
//! fills in the schema's defaults the same way for all three adapters.
//! `CA_CONFIG` is the same `astrolab.toml` the engine binary reads for the other two adapters.
#![forbid(unsafe_code)]
#![deny(missing_docs)]

use std::{env, error::Error as StdError, fs, io, path::PathBuf, sync::Arc, time::Duration};

use astrolab_laravel::{
    Astrolab, Error, Query,
    core::{
        clock::FixedClock,
        config::Config,
        spec::{Compression, Output, from_slice},
    },
};
use laravel::Application;
use serde_json::{Value, json};

const DECEMBER: (&str, &str) = ("2026-12-03T00:00:00Z", "2026-12-04T00:00:00Z");
const MONTH: (&str, &str) = ("2026-11-04T00:00:00Z", "2026-12-04T00:00:00Z");

fn daily_revenue() -> Query {
    Astrolab::events()
        .events("order_paid")
        .sum("amount")
        .group_by("city")
        .daily()
}

/// The builder chain for every case.
fn build(case: &str) -> Result<Query, String> {
    let attempt = |steps: &[&str]| {
        Astrolab::funnel(steps.iter().copied())
            .identity("user_id")
            .within(Duration::from_secs(3_600))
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
    let logins = || {
        Astrolab::events()
            .events("login_failed")
            .count_as("failures")
            .group_by("remote_addr")
            .threshold(20)
            .per_minutes(10)
            .between("2026-12-03T00:00:00Z", "2026-12-03T01:00:00Z")
    };
    let all = || Astrolab::events().between("2026-01-01T00:00:00Z", "2027-01-01T00:00:00Z");
    Ok(match case {
        // spec/v1/examples
        "adhoc-distinct-monthly" => Astrolab::events()
            .where_("city", "Cairo")
            .count_distinct("user_id")
            .monthly()
            .between("2026-01-01T00:00:00Z", "2027-01-01T00:00:00Z"),
        "daily-revenue" => daily_revenue()
            .named("daily-revenue")
            .between(MONTH.0, MONTH.1),
        "export-revenue-csv" => build("daily-revenue")?
            .output(Output::Csv {
                filename: "revenue.csv".into(),
                compression: Compression::None,
                overwrite: false,
            })
            .cached(Duration::from_secs(600)),
        "funnel-checkout" => Astrolab::funnel(["product_viewed", "added_to_cart", "order_paid"])
            .identity("user_id")
            .within(Duration::from_secs(86_400))
            .between(MONTH.0, MONTH.1),
        "nginx-error-rate" => Astrolab::logs("nginx")
            .error_rate()
            .by_endpoint()
            .named("nginx_error_rate")
            .between(DECEMBER.0, DECEMBER.1),
        "nginx-slowest-endpoints" => Astrolab::logs("nginx")
            .slowest_endpoints(10)
            .between(DECEMBER.0, DECEMBER.1),
        "retention-signup" => Astrolab::retention("user_signed_up")
            .identity("user_id")
            .weekly()
            .days([1, 7, 30])
            .between("2026-06-01T00:00:00Z", MONTH.1),
        "security-failed-logins" => Astrolab::security()
            .failed_logins()
            .threshold(20)
            .per_minutes(10)
            .order_by_desc("peak")
            .between(DECEMBER.0, DECEMBER.1),

        // spec/conformance fixtures
        "agg-daily-revenue-by-city" => daily_revenue()
            .named("daily_revenue")
            .between(MONTH.0, "2026-11-07T00:00:00Z")
            .order_by("bucket")
            .order_by("city"),
        "nginx-p95-slowest" => Astrolab::logs("nginx")
            .quantile("request_time", 0.95, "p95_request_time")
            .count_as("requests")
            .group_by_as("path", "endpoint")
            .order_by_desc("p95_request_time")
            .limit(10)
            .between(DECEMBER.0, DECEMBER.1),
        "funnel-three-step" => Astrolab::funnel(["product_viewed", "added_to_cart", "order_paid"])
            .identity("user_id")
            .within(Duration::from_secs(86_400))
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
        "threshold-sliding-evasion" => logins().sliding(),
        "threshold-tumbling-misses-evasion" => logins().tumbling(),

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

        // exact money beyond 2^53, from the script's own input
        "money-beyond-2-53" => all()
            .events("order_paid")
            .sum("amount")
            .min("amount")
            .max("amount")
            .group_by("city")
            .order_by("city"),

        // failing queries
        "error-source-unknown" => Astrolab::logs("nope")
            .count_as("n")
            .between(DECEMBER.0, DECEMBER.1),
        "error-field-not-allowed" => all().count_as("n").group_by("user_id"),
        "error-security-not-configured" => Astrolab::security()
            .failed_logins()
            .threshold(20)
            .per_minutes(10)
            .between(DECEMBER.0, DECEMBER.1),
        "error-limit-exceeded" => all().count_as("n"),
        "error-money-not-minor-units" | "error-arithmetic-overflow" => all().sum("amount"),
        "error-bad-timezone" => all().count_as("n").daily().timezone("Mars/Olympus"),

        other => return Err(format!("unknown case {other}")),
    })
}

fn config() -> Result<Config, Box<dyn StdError>> {
    Ok(Config::from_toml(&fs::read_to_string(env::var(
        "CA_CONFIG",
    )?)?)?)
}

async fn run(case: &str) -> Result<Result<Value, Error>, Box<dyn StdError>> {
    let mut engine = Astrolab::new(config()?);
    if let Ok(now) = env::var("CA_NOW") {
        engine = engine.with_clock(Arc::new(FixedClock::parse(&now)?));
    }
    // The adapter runs the core on Laravel's blocking pool, which exists only inside an
    // application.
    // Its base path is the case's temporary directory.
    let base = PathBuf::from(env::var("CA_CONFIG")?);
    let base = base.parent().ok_or("CA_CONFIG names no directory")?;
    let app = Application::configure().for_testing(base).create();
    let query = build(case)?;
    let spec = match query.to_spec(engine.config()) {
        Ok(spec) => spec,
        Err(error) => return Ok(Err(error)),
    };
    Ok(match app.scope(async || engine.execute(spec).await).await {
        Ok(result) => Ok(json!({
            "rows": serde_json::to_value(&result.rows)?,
            "meta": serde_json::to_value(&result.meta)?,
        })),
        Err(error) => Err(error),
    })
}

fn main() -> Result<(), Box<dyn StdError>> {
    let args: Vec<String> = env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let value = match args.as_slice() {
        ["normalise"] => {
            serde_json::to_value(from_slice(&io::read_to_string(io::stdin())?.into_bytes())?)?
        }
        ["spec", case] => match build(case)?.to_spec(&config()?) {
            Ok(spec) => serde_json::to_value(spec)?,
            Err(error) => json!({ "error": error.code() }),
        },
        ["run", case] => tokio::runtime::Runtime::new()?
            .block_on(run(case))?
            .unwrap_or_else(|error| json!({ "error": error.code() })),
        _ => return Err("usage: cross-adapter-rust spec|run <case> | normalise".into()),
    };
    println!("{value}");
    Ok(())
}
