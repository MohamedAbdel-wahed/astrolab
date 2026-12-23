//! Provider registration, the fake, typed results and error mapping.

mod common;

use std::time::Duration;

use astrolab_laravel::{
    Astrolab, AstrolabConfig, AstrolabServiceProvider, Error, Op, Query, Report, ReportName, Value,
    core::{
        self,
        error::{IoKind, LimitName, PathRefusal, SpecIssue},
        spec::TimeWeekStart,
    },
    reports, row,
};
use common::ident;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;

const FROM: &str = "2026-11-04T00:00:00Z";
const TO: &str = "2026-12-04T00:00:00Z";

fn window(query: Query) -> Query {
    query.between(FROM, TO)
}

fn config() -> core::config::Config {
    AstrolabConfig::default().engine_config()
}

#[derive(Debug, serde::Deserialize, PartialEq)]
struct Revenue {
    city: String,
    amount_sum: String,
}

#[laravel::test(app = common::create)]
async fn a_registered_report_is_built_with_the_callers_window(app: Application) {
    let fake = app.swap(Astrolab::fake());
    fake.fake_report(
        "daily-revenue",
        vec![row([
            ("city", Value::Str("Cairo".into())),
            ("amount_sum", Value::I64(5)),
        ])],
    );

    let result = window(Astrolab::report("daily-revenue"))
        .limit(10)
        .get()
        .await
        .unwrap();

    assert_eq!(result.rows.len(), 1);
    fake.assert_queried_count(1);
    let spec = serde_json::to_value(&fake.queries()[0]).unwrap();
    assert_eq!(spec["report"], "daily_revenue");
    assert_eq!(spec["time"]["from"], FROM);
    assert_eq!(spec["time"]["bucket"], "day");
    assert_eq!(spec["query"]["limit"], 10);
    fake.assert_queried(|spec| spec.report.as_ref().map(|r| r.as_str()) == Some("daily_revenue"));
}

#[laravel::test(app = common::create)]
async fn rows_deserialize_into_a_serde_struct(app: Application) {
    let fake = app.swap(Astrolab::fake());
    fake.fake_report(
        "daily-revenue",
        vec![row([
            ("city", Value::Str("Cairo".into())),
            (
                "amount_sum",
                Value::Money {
                    minor: 12_550,
                    currency: "EGP".into(),
                    scale: 2,
                },
            ),
        ])],
    );
    let result = window(Astrolab::report("daily-revenue"))
        .get()
        .await
        .unwrap();

    assert_eq!(
        result.typed::<Revenue>().unwrap(),
        [Revenue {
            city: "Cairo".into(),
            amount_sum: "12550".into()
        }]
    );
    assert_eq!(result.typed::<u8>().unwrap_err(), Error::ResultTypeMismatch);
}

#[laravel::test(app = common::create)]
async fn the_fake_still_refuses_an_invalid_query(app: Application) {
    let fake = app.swap(Astrolab::fake());
    let error = Astrolab::events()
        .count()
        .last_days(0)
        .get()
        .await
        .unwrap_err();

    assert_eq!(error.code(), "spec_invalid");
    fake.assert_nothing_queried();
}

#[laravel::test(app = common::create)]
async fn an_unregistered_report_is_a_typed_error(app: Application) {
    app.swap(Astrolab::fake());
    let error = window(Astrolab::report("nope")).get().await.unwrap_err();

    assert_eq!(error.code(), "report_unknown");
    assert_eq!(error.to_string(), "report nope is not registered");
    let hostile = window(Astrolab::report("/etc/passwd"))
        .get()
        .await
        .unwrap_err();
    assert!(!hostile.to_string().contains('/'));
}

#[laravel::test(app = common::create)]
async fn the_provider_boots_and_resolves_the_configured_engine(app: Application) {
    app.boot().await.unwrap();
    let astrolab = laravel::resolve::<Astrolab>().await.unwrap();
    assert_eq!(astrolab.config().limits.timeout_ms, 5000);
}

#[laravel::test]
async fn environment_variables_override_the_core_defaults() {
    let app = common::configure()
        .with_envs([
            ("ASTROLAB_TIMEOUT_MS", "1234"),
            ("ASTROLAB_STORAGE_ROOT", "var/astrolab"),
        ])
        .create();
    app.boot().await.unwrap();
    let section = app.config().section::<AstrolabConfig>().engine_config();
    assert_eq!(section.limits.timeout_ms, 1234);
    assert_eq!(section.storage.root, "var/astrolab");
    assert_eq!(section.limits.max_result_rows, 10_000);
}

struct Twin;

impl ReportName for Twin {
    fn name(&self) -> &'static str {
        "daily-revenue"
    }
}

impl Report for Twin {
    fn query(&self, q: Query) -> Query {
        q.count()
    }
}

#[laravel::test]
async fn duplicate_report_names_stop_the_boot_and_name_both_types() {
    let app = laravel::Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_providers(|providers| {
            providers.add(
                AstrolabServiceProvider::default()
                    .with_reports(reports![common::DailyRevenue, Twin]),
            );
        })
        .create();

    let error = app.boot().await.expect_err("boot must fail").to_string();

    assert!(error.contains("DailyRevenue"), "{error}");
    assert!(error.contains("Twin"), "{error}");
}

fn code_of(query: Query) -> (&'static str, Error) {
    let error = query.to_spec(&config()).expect_err("must be refused");
    (error.code(), error)
}

#[test]
fn a_query_without_a_window_fails_locally() {
    assert_eq!(
        code_of(Astrolab::events().count()).1,
        Error::MissingTimeWindow
    );
}

#[test]
fn the_core_validates_what_the_builder_produces() {
    let bad_name = code_of(window(Astrolab::events().sum("a b"))).1;
    assert_eq!(
        bad_name,
        Error::SpecInvalid {
            issue: SpecIssue::Identifier
        }
    );
    let reversed = code_of(Astrolab::events().count().between(TO, FROM)).1;
    assert_eq!(
        reversed,
        Error::SpecInvalid {
            issue: SpecIssue::TimeRange
        }
    );
    let out_of_bounds = code_of(window(Astrolab::events().count().limit(0))).0;
    assert_eq!(out_of_bounds, "spec_invalid");
}

#[test]
fn calls_the_query_kind_cannot_carry_are_refused_not_dropped() {
    let funnel = || window(Astrolab::funnel(["a", "b"]).identity("user_id"));
    assert_eq!(
        code_of(funnel().within(1.days()).limit(5)).1,
        Error::NotApplicable { method: "limit" }
    );
    assert_eq!(
        code_of(window(Astrolab::events().count().identity("user_id"))).1,
        Error::NotApplicable { method: "identity" }
    );
    assert_eq!(code_of(funnel()).1, Error::Incomplete { missing: "within" });
}

#[test]
fn durations_are_whole_fixed_length_seconds() {
    let funnel = |within: Query| within.to_spec(&config());
    let base = || window(Astrolab::funnel(["a", "b"]).identity("user_id"));
    let seconds = |query: Query| {
        serde_json::to_value(funnel(query).unwrap()).unwrap()["query"]["within_seconds"].clone()
    };
    assert_eq!(seconds(base().within(Duration::from_secs(90))), 90);
    assert_eq!(seconds(base().within(1.weeks().days(1))), 691_200);
    assert_eq!(
        funnel(base().within(1.months())).unwrap_err(),
        Error::InvalidDuration
    );
    assert_eq!(
        funnel(base().within(1500.milliseconds())).unwrap_err(),
        Error::InvalidDuration
    );
    assert_eq!(
        funnel(base().within(Duration::from_millis(1500))).unwrap_err(),
        Error::InvalidDuration
    );
}

#[test]
fn security_without_a_configured_source_is_refused() {
    let query = window(
        Astrolab::security()
            .failed_logins()
            .threshold(20)
            .per_minutes(10),
    );
    assert_eq!(code_of(query).1, Error::SecurityNotConfigured);
}

#[laravel::test]
async fn an_export_query_is_not_silently_run_as_rows() {
    let spec = common::example("export-revenue-csv")
        .to_spec(&config())
        .unwrap();
    let error = Astrolab::fake().execute(spec).await.unwrap_err();
    assert_eq!(error, Error::NotApplicable { method: "get" });
}

#[test]
fn every_core_error_keeps_its_code_and_message() {
    let name = || ident("x");
    let cases = [
        core::Error::SpecInvalid {
            issue: SpecIssue::Shape,
        },
        core::Error::LimitExceeded {
            limit: LimitName::MaxResultRows,
            value: 1,
        },
        core::Error::Timeout,
        core::Error::TooBusy,
        core::Error::SourceUnknown { source: name() },
        core::Error::FieldNotAllowed { field: name() },
        core::Error::SecurityNotConfigured,
        core::Error::MoneyMustBeMinorUnits { field: name() },
        core::Error::ArithmeticOverflow { field: name() },
        core::Error::ResultTooLarge { value: 1 },
        core::Error::ProtocolVersionUnsupported,
        core::Error::AnalysisUnsupported,
        core::Error::NumericFieldRequired { field: name() },
        core::Error::FirstSeenUnavailable,
        core::Error::EngineUnavailable,
        core::Error::PathRefused {
            source: name(),
            reason: PathRefusal::Symlink,
        },
        core::Error::IoError {
            source: name(),
            kind: IoKind::NotFound,
        },
    ];
    for case in cases {
        let (code, message) = (case.code(), case.to_string());
        let mapped = Error::from(case);
        assert_eq!(mapped.code(), code);
        assert_eq!(mapped.to_string(), message);
    }
}

#[laravel::test(app = common::create)]
async fn engine_refusals_arrive_as_typed_errors_without_paths(app: Application) {
    // A store that was never written is empty; one that is not a directory is an error.
    let file = std::env::temp_dir().join(format!(
        "astrolab-laravel-secret-file-{}",
        std::process::id()
    ));
    std::fs::write(&file, "").unwrap();
    let mut config = AstrolabConfig::default();
    config.core.storage.root = file.to_str().unwrap().to_owned();
    app.swap(Astrolab::new(config.engine_config()));

    let missing = window(Astrolab::events().count()).get().await.unwrap_err();
    assert_eq!(missing.code(), "io_error");
    assert!(!missing.to_string().contains("secret"));
    std::fs::remove_file(file).unwrap();

    let unknown = window(Astrolab::logs("nope").count())
        .get()
        .await
        .unwrap_err();
    assert_eq!(
        unknown,
        Error::UnknownSource {
            source: ident("nope")
        }
    );

    let storage =
        std::env::temp_dir().join(format!("astrolab-laravel-empty-{}", std::process::id()));
    std::fs::create_dir_all(storage.join("events/raw")).unwrap();
    let mut config = AstrolabConfig::default();
    config.core.storage.root = storage.to_str().unwrap().to_owned();
    app.swap(Astrolab::new(config.engine_config()));
    let retention = common::example("retention-signup").get().await.unwrap();
    std::fs::remove_dir_all(&storage).unwrap();
    assert!(retention.rows.is_empty(), "{:?}", retention.rows);
}

#[test]
fn filters_and_modifiers_reach_the_spec() {
    let query = window(
        Astrolab::events()
            .where_op("a", Op::Gt, 1.5)
            .where_in("b", ["x", "y"])
            .where_not_in("c", [1, 2])
            .where_between("d", 1, 9)
            .where_null("e")
            .where_not_null("f")
            .sum_as("amount", "total"),
    )
    .time_field("paid_at")
    .week_start(TimeWeekStart::Sunday)
    .offset(3);
    let spec = serde_json::to_value(query.to_spec(&config()).unwrap()).unwrap();

    assert_eq!(
        spec["query"]["filter"],
        serde_json::json!({"all": [
            {"op": "gt", "field": "a", "value": 1.5},
            {"op": "in", "field": "b", "values": ["x", "y"]},
            {"op": "not_in", "field": "c", "values": [1, 2]},
            {"op": "between", "field": "d", "low": 1, "high": 9},
            {"op": "is_null", "field": "e"},
            {"op": "is_not_null", "field": "f"},
        ]})
    );
    assert_eq!(spec["query"]["select"][0]["as"], "total");
    assert_eq!(spec["query"]["offset"], 3);
    assert_eq!(spec["time"]["field"], "paid_at");
    assert_eq!(spec["time"]["week_start"], "sunday");
}

#[test]
fn a_measure_on_a_funnel_and_an_unrepresentable_value_are_refused() {
    let funnel = window(Astrolab::funnel(["a", "b"]).sum("amount"));
    assert_eq!(
        code_of(funnel).1,
        Error::NotApplicable { method: "measure" }
    );
    let nan = window(Astrolab::events().where_("a", f64::NAN).count());
    assert_eq!(code_of(nan).1, Error::InvalidValue);
}
