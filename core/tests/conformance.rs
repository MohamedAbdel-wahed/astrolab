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
use std::{fs, path::Path};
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
];
fn compare(a: &Value, b: &Value, relative: f64, absolute: f64, path: &str) -> Result<(), String> {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            if let (Some(x), Some(y)) = (x.as_i64(), y.as_i64()) {
                if x == y {
                    return Ok(());
                }
            } else if let (Some(x), Some(y)) = (x.as_f64(), y.as_f64()) {
                if (x - y).abs() <= absolute.max(relative * x.abs().max(y.abs())) {
                    return Ok(());
                }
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
    let config = Config::default();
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
    let actual = serde_json::to_value(
        exec::execute(&plan, CancellationToken::default(), None).map_err(|e| e.to_string())?,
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
    for name in &m.compare_meta {
        if !expected_meta.contains_key(name) {
            return Err(format!(
                "fixture authoring error: manifest compare_meta requires absent meta.{name}"
            ));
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
fn main() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../spec/conformance");
    let manifest: Manifest =
        toml::from_str(&fs::read_to_string(root.join("manifest.toml")).expect("read manifest"))
            .expect("valid manifest");
    let (mut passed, mut failed, mut skipped) = (0, 0, 0);
    for f in &manifest.fixture {
        match run(&root, &manifest, f) {
            Ok(true) => passed += 1,
            Ok(false) => skipped += 1,
            Err(e) => {
                failed += 1;
                eprintln!("FAIL {}: {e}", f.path);
            }
        }
    }
    println!(
        "test result: {}. {passed} passed; {failed} failed; {skipped} ignored; 0 measured; 0 filtered out",
        if failed == 0 { "ok" } else { "FAILED" }
    );
    if failed > 0 {
        std::process::exit(1);
    }
}
