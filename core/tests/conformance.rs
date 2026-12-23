//! Manifest-driven conformance executable. Skips are printed even without --nocapture.
use astrolab::{
    clock::FixedClock,
    config::Config,
    exec,
    limits::CancellationToken,
    paths::SourceDir,
    plan::{self, Input},
    spec::{self, Ident, Source, TimeWindow},
};
use serde::Deserialize;
use serde_json::Value;
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
};
#[derive(Deserialize)]
struct Manifest {
    compare_meta: Vec<String>,
    float_relative_tolerance: f64,
    float_absolute_tolerance: f64,
    fixture: Vec<Fixture>,
}
#[derive(Deserialize)]
struct Fixture {
    path: String,
    requires: Vec<String>,
    now: Option<String>,
}
#[derive(Deserialize)]
struct Settings {
    #[serde(default)]
    requires: Vec<String>,
    now: Option<String>,
}
const SUPPORTED: &[&str] = &[
    "aggregate",
    "events",
    "ndjson",
    "bucket_day",
    "sum",
    "group_by",
    "order_by",
    "skip_malformed_lines",
    "money_exact",
    "columns_meta",
    "funnel",
    "funnel_ordered",
    "funnel_within",
    "logs",
    "nginx_combined",
    "quantile_r7",
    "limit",
    "funnel_best_attempt",
    "funnel_consume_once",
    "ingest_seq_tiebreak",
    "relative_window",
    "timezone_offset",
    "frozen_clock",
    "timezone_dst",
    "threshold",
    "threshold_sliding",
    "threshold_tumbling",
    "nginx_combined_request_time",
    "quantile",
    "quantile_linear_r7",
    "retention",
    "day_partitions",
    "retention_first_ever",
    "retention_look_ahead",
    "retention_censoring",
];
fn compare(a: &Value, b: &Value, relative: f64, absolute: f64, path: &str) -> Result<(), String> {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            let close = match y.as_i64() {
                Some(y) => x.as_i64() == Some(y),
                _ => matches!(
                    (x.as_f64(), y.as_f64()),
                    (Some(x), Some(y)) if (x - y).abs() <= absolute.max(relative * x.abs().max(y.abs()))
                ),
            };
            if close {
                return Ok(());
            }
        }
        (Value::Array(x), Value::Array(y)) if x.len() == y.len() => {
            for (i, (a, b)) in x.iter().zip(y).enumerate() {
                compare(a, b, relative, absolute, &format!("{path}[{i}]"))?;
            }
            return Ok(());
        }
        (Value::Object(x), Value::Object(y)) if x.len() == y.len() => {
            for (k, a) in x {
                let b = y.get(k).ok_or_else(|| format!("{path}.{k} missing"))?;
                compare(a, b, relative, absolute, &format!("{path}.{k}"))?;
            }
            return Ok(());
        }
        _ if a == b => return Ok(()),
        _ => {}
    }
    Err(format!("{path}: actual {a}, expected {b}"))
}
fn run(root: &Path, m: &Manifest, f: &Fixture) -> Result<bool, String> {
    let dir = root.join(&f.path);
    let settings: Settings =
        toml::from_str(&fs::read_to_string(dir.join("fixture.toml")).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    let missing: Vec<_> = f
        .requires
        .iter()
        .chain(&settings.requires)
        .filter(|tag| !SUPPORTED.contains(&tag.as_str()))
        .collect();
    if !missing.is_empty() {
        println!("SKIP {}: unsupported capabilities {missing:?}", f.path);
        return Ok(false);
    }
    let spec = spec::from_slice(&fs::read(dir.join("spec.json")).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    let now = settings.now.as_ref().or(f.now.as_ref());
    if matches!(spec.time.window, TimeWindow::Relative(_)) && now.is_none() {
        return Err("relative-window fixture has no frozen now".into());
    }
    // Absolute fixtures without now use a fixed late instant too; no wall clock enters a fixture.
    let clock = FixedClock::parse(now.map(String::as_str).unwrap_or("2027-01-01T00:00:00Z"))
        .map_err(|e| e.to_string())?;
    let mut config = Config::default();
    // Tests run in parallel and share the process-wide query slots.
    config.limits.max_concurrent_queries = 1000;
    if f.requires.iter().any(|tag| tag == "day_partitions") {
        let store = Store::new(&dir.join("input/events.ndjson"))?;
        config.storage.root = store.0.to_str().ok_or("store path")?.to_owned();
        let plan = plan::build(&spec, &config, &clock).map_err(|e| e.to_string())?;
        return check(m, f, &dir, &plan);
    }
    let (source, file) = match &spec.source {
        Source::Events { name } => (
            name.clone().unwrap_or(Ident::new("events").unwrap()),
            "events.ndjson".to_owned(),
        ),
        Source::Logs { name } => (name.clone(), format!("{}.log", name.as_str())),
        _ => return Err("unsupported fixture source".into()),
    };
    let input =
        SourceDir::open_dir(source, &dir.join("input"), &file).map_err(|e| e.to_string())?;
    let plan = plan::build_with_input(&spec, &config, &clock, Input::Flat(input))
        .map_err(|e| e.to_string())?;
    check(m, f, &dir, &plan)
}
/// A configured store holding a fixture's events, partitioned by the UTC day of `ts`.
struct Store(PathBuf);
impl Store {
    fn new(input: &Path) -> Result<Self, String> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "conformance-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        ));
        let store = Self(root);
        let text = fs::read_to_string(input).map_err(|e| e.to_string())?;
        for line in text.lines() {
            let event: Value = serde_json::from_str(line).map_err(|e| e.to_string())?;
            let day = event["ts"].as_str().and_then(|ts| ts.get(..10));
            let dir = store.0.join(format!("events/raw/dt={}", day.ok_or("ts")?));
            fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(dir.join("events.ndjson"))
                .and_then(|mut file| writeln!(file, "{line}"))
                .map_err(|e| e.to_string())?;
        }
        Ok(store)
    }
}
impl Drop for Store {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn check(m: &Manifest, f: &Fixture, dir: &Path, plan: &plan::Plan) -> Result<bool, String> {
    let actual = serde_json::to_value(
        exec::execute(plan, CancellationToken::default(), None).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    let expected: Value =
        serde_json::from_slice(&fs::read(dir.join("expected.json")).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    compare(
        &actual["rows"],
        &expected["rows"],
        m.float_relative_tolerance,
        m.float_absolute_tolerance,
        "rows",
    )?;
    let expected_meta = expected["meta"]
        .as_object()
        .ok_or("expected meta missing")?;
    // `rows_scanned` and `skipped_lines` are the counting contract (semantics section 2) and every
    // fixture must pin them. A manifest `compare_meta` name a fixture does not carry (today only
    // `columns` for nginx-p95-slowest) cannot be compared, because inventing the expectation from
    // the engine's own output would defeat the fixture. It is reported, never silently dropped.
    for name in ["rows_scanned", "skipped_lines"] {
        if !expected_meta.contains_key(name) {
            return Err(format!(
                "fixture authoring error: expected.json must pin meta.{name}"
            ));
        }
    }
    for name in &m.compare_meta {
        if !expected_meta.contains_key(name) {
            println!(
                "NOTE {}: manifest compare_meta lists `{name}` but the fixture does not pin it; not compared",
                f.path
            );
        }
    }
    // Also pin deterministic metadata explicitly supplied by an individual fixture, including
    // effective_window and skipped_null_identity, beyond the manifest's common subset.
    for (name, value) in expected_meta {
        compare(
            &actual["meta"][name],
            value,
            m.float_relative_tolerance,
            m.float_absolute_tolerance,
            &format!("meta.{name}"),
        )?;
    }
    println!("PASS {}", f.path);
    Ok(true)
}
fn fixture(path: &str) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../spec/conformance");
    let manifest: Manifest =
        toml::from_str(&fs::read_to_string(root.join("manifest.toml")).expect("read manifest"))
            .expect("valid manifest");
    let entry = manifest
        .fixture
        .iter()
        .find(|f| f.path == format!("fixtures/{path}"))
        .expect("fixture in manifest");
    assert!(
        run(&root, &manifest, entry).unwrap_or_else(|e| panic!("{path}: {e}")),
        "required fixture must run"
    );
}
macro_rules! fixtures {
    ($($name:ident => $path:literal),* $(,)?) => {$(
        #[test]
        fn $name() { fixture($path); }
    )*};
}
fixtures! {
    daily_revenue => "agg-daily-revenue-by-city",
    funnel_three_step => "funnel-three-step",
    nginx_p95 => "nginx-p95-slowest",
    funnel_best_attempt => "funnel-abandon-then-convert",
    funnel_consume_once => "funnel-duplicate-step-one-event",
    funnel_two_events => "funnel-duplicate-step-two-events",
    funnel_equal_timestamps => "funnel-equal-timestamps",
    relative_cairo => "relative-window-africa-cairo",
    relative_dst => "relative-window-dst-spring-forward",
    sliding_evasion => "threshold-sliding-evasion",
    tumbling_evasion => "threshold-tumbling-misses-evasion",
    retention_first_ever => "retention-first-ever",
    retention_censored => "retention-censored",
    retention_dst_cairo => "retention-dst-cairo",
}

#[test]
fn comparator_preserves_integer_money_and_row_order_contracts() {
    use serde_json::json;
    let check = |a: Value, b: Value| compare(&a, &b, 1e-9, 1e-12, "test");
    assert!(check(json!(1.0000000001), json!(1)).is_err());
    assert!(check(json!("9007199254740993"), json!("9007199254740992")).is_err());
    assert!(check(json!([1, 2]), json!([2, 1])).is_err());
    assert!(check(json!(1.0 + 1e-10), json!(1.0)).is_ok());
    assert!(check(json!(1e-13), json!(0.0)).is_ok());
    assert!(check(json!(1.0 + 1e-7), json!(1.0)).is_err());
}
