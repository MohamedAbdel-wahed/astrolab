//! Every fixture in `spec/conformance` passes through the adapter: the builder chain must equal the
//! fixture's `spec.json`, and `.get().await` must reproduce `expected.json`.

mod common;

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
};

use astrolab_laravel::{
    Astrolab,
    core::{
        clock::FixedClock,
        config::SourceConfig,
        spec::{Source, from_slice},
    },
};
use laravel::testing::prelude::*;
use serde_json::Value;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../spec/conformance")
}

fn json(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

/// The core's comparison rules (semantics section 6): integers exact, floats within tolerance.
fn assert_close(actual: &Value, expected: &Value, path: &str) {
    match (actual, expected) {
        (Value::Number(a), Value::Number(e)) => match e.as_i64() {
            Some(e) => assert_eq!(a.as_i64(), Some(e), "{path}"),
            None => {
                let (a, e) = (a.as_f64().unwrap(), e.as_f64().unwrap());
                let tolerance = 1e-12_f64.max(1e-9 * a.abs().max(e.abs()));
                assert!((a - e).abs() <= tolerance, "{path}: {a} != {e}");
            }
        },
        (Value::Array(a), Value::Array(e)) => {
            assert_eq!(a.len(), e.len(), "{path}: {actual} != {expected}");
            for (i, (a, e)) in a.iter().zip(e).enumerate() {
                assert_close(a, e, &format!("{path}[{i}]"));
            }
        }
        (Value::Object(a), Value::Object(e)) => {
            assert_eq!(a.len(), e.len(), "{path}: {actual} != {expected}");
            for (key, e) in e {
                assert_close(&a[key], e, &format!("{path}.{key}"));
            }
        }
        _ => assert_eq!(actual, expected, "{path}"),
    }
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("astrolab-laravel-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[laravel::test(app = common::create)]
async fn every_conformance_fixture_passes_through_the_adapter(app: Application) {
    let manifest: toml::Value =
        toml::from_str(&fs::read_to_string(root().join("manifest.toml")).unwrap()).unwrap();
    let fixtures = manifest["fixture"].as_array().unwrap();
    let mut passed = 0;
    for entry in fixtures {
        let path = entry["path"].as_str().unwrap();
        let name = path.strip_prefix("fixtures/").unwrap();
        let dir = root().join(path);
        // Absolute fixtures use a fixed late instant, so no wall clock enters a fixture.
        let now = entry
            .get("now")
            .and_then(toml::Value::as_str)
            .unwrap_or("2027-01-01T00:00:00Z");
        let clock = FixedClock::parse(now).unwrap();
        let spec = from_slice(&fs::read(dir.join("spec.json")).unwrap()).unwrap();

        let storage = TempDir::new(name);
        let mut config = common::example_config();
        config.core.storage.root = storage.0.to_str().unwrap().to_owned();
        let by_day = entry["requires"]
            .as_array()
            .is_some_and(|tags| tags.iter().any(|t| t.as_str() == Some("day_partitions")));
        match &spec.source {
            Source::Events { .. } if by_day => {
                let input = fs::read_to_string(dir.join("input/events.ndjson")).unwrap();
                for line in input.lines() {
                    let event: Value = serde_json::from_str(line).unwrap();
                    let day = &event["ts"].as_str().unwrap()[..10];
                    let partition = storage.0.join(format!("events/raw/dt={day}"));
                    fs::create_dir_all(&partition).unwrap();
                    fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(partition.join("events.ndjson"))
                        .and_then(|mut file| writeln!(file, "{line}"))
                        .unwrap();
                }
            }
            Source::Events { .. } => {
                let window = config.core.resolve_window(&spec.time, &clock).unwrap();
                let from = serde_json::to_value(window.from).unwrap();
                let day = &from.as_str().unwrap()[..10];
                // The planner reads day partitions of the raw event store, in UTC.
                let day_utc = if from.as_str().unwrap().ends_with('Z') {
                    day.to_owned()
                } else {
                    let utc = astrolab_laravel::core::timestamp::Timestamp::from_micros(
                        window.from.micros(),
                    )
                    .unwrap();
                    serde_json::to_value(utc).unwrap().as_str().unwrap()[..10].to_owned()
                };
                let partition = storage.0.join(format!("events/raw/dt={day_utc}"));
                fs::create_dir_all(&partition).unwrap();
                fs::copy(
                    dir.join("input/events.ndjson"),
                    partition.join("events.ndjson"),
                )
                .unwrap();
            }
            Source::Logs { name } => {
                let source = config.core.sources.get_mut(name).unwrap();
                let SourceConfig::Logs { base_dir, glob, .. } = source else {
                    panic!("{name:?} is not a log source");
                };
                *base_dir = dir
                    .join("input")
                    .canonicalize()
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .to_owned();
                *glob = format!("{}.log", name.as_str());
            }
            Source::Database { .. } => panic!("no database fixtures exist yet"),
        }

        let query = common::fixture(name);
        let built = query.to_spec(&config.engine_config()).unwrap();
        assert_eq!(
            serde_json::to_value(&built).unwrap(),
            serde_json::to_value(&spec).unwrap(),
            "{name}: builder chain differs from spec.json"
        );

        app.swap(Astrolab::new(config.engine_config()).with_clock(Arc::new(clock)));
        let result = query
            .get()
            .await
            .unwrap_or_else(|error| panic!("{name}: {error:?}"));

        let expected = json(&dir.join("expected.json"));
        assert_close(
            &serde_json::to_value(&result.rows).unwrap(),
            &expected["rows"],
            &format!("{name} rows"),
        );
        let meta = serde_json::to_value(&result.meta).unwrap();
        let expected_meta = expected["meta"].as_object().unwrap();
        for key in ["rows_scanned", "skipped_lines"] {
            assert!(
                expected_meta.contains_key(key),
                "{name}: meta.{key} not pinned"
            );
        }
        for (key, value) in expected_meta {
            assert_close(&meta[key], value, &format!("{name} meta.{key}"));
        }
        passed += 1;
    }
    assert_eq!(
        passed, 14,
        "a fixture was added or removed; update this test deliberately"
    );
}
