//! A line far over `max_record_bytes` is thrown away without being held, but not without looking
//! at the clock and at the cancellation token.
#![cfg(unix)]
use astrolab::{clock::FixedClock, config::Config, exec, limits::CancellationToken, plan, spec};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// A store whose one raw file is a sparse 16 GiB without a newline: reading it takes several
/// seconds.
fn store(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("astrolab-stop-{name}-{}", std::process::id()));
    let path = dir.join("events/raw/dt=2026-03-01/events-a.ndjson");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::File::create(path).unwrap().set_len(16 << 30).unwrap();
    dir
}

fn count(from: &str, to: &str) -> Value {
    json!({"spec_version":"1.0","source":{"kind":"events"},
        "time":{"from":from,"to":to},
        "query":{"kind":"aggregate","select":[{"fn":"count","as":"n"}]}})
}

/// Reads the day before its window, for who was seen then.
fn retention() -> Value {
    json!({"spec_version":"1.0","source":{"kind":"events"},
        "time":{"from":"2026-03-02T00:00:00Z","to":"2026-03-09T00:00:00Z"},
        "query":{"kind":"retention","cohort_event":"x","identity":"user_id",
            "cohort_bucket":"day","offsets":[0,1]}})
}

fn timeout_code(
    root: &Path,
    wire: &Value,
    workers: usize,
    timeout_ms: u64,
    cancel_after: Option<u64>,
) {
    let mut config = Config::default();
    config.storage.root = root.to_str().unwrap().to_owned();
    config.limits.timeout_ms = timeout_ms;
    let spec = spec::from_slice(wire.to_string().as_bytes()).unwrap();
    let mut plan = plan::build(
        &spec,
        &config,
        &FixedClock::parse("2026-03-10T00:00:00Z").unwrap(),
    )
    .unwrap();
    plan.set_scan(workers, 1 << 18);
    let token = CancellationToken::default();
    let cancel = token.clone();
    let canceller = cancel_after.map(|after| {
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(after));
            cancel.cancel();
        })
    });
    let started = Instant::now();
    let result = exec::execute(&plan, token, None);
    let took = started.elapsed();
    if let Some(canceller) = canceller {
        canceller.join().unwrap();
    }
    assert_eq!(
        result.unwrap_err().code(),
        "timeout",
        "{workers} workers, {took:?}"
    );
    assert!(
        took < Duration::from_millis(1500),
        "{workers} workers took {took:?}"
    );
}

#[test]
fn an_endless_line_is_left_at_the_timeout_and_at_a_cancel() {
    let dir = store("scan");
    let wire = count("2026-03-01T00:00:00Z", "2026-03-02T00:00:00Z");
    for workers in [1, 2] {
        timeout_code(&dir, &wire, workers, 100, None);
        timeout_code(&dir, &wire, workers, 600_000, Some(100));
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn an_endless_line_in_the_history_is_left_too() {
    let dir = store("history");
    // Someone to look for in the days before.
    let path = dir.join("events/raw/dt=2026-03-02/events-a.ndjson");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(
        path,
        "{\"ts\":\"2026-03-02T00:00:00Z\",\"event\":\"x\",\"user_id\":\"u\",\"writer_id\":\"a\",\"ingest_seq\":0}\n",
    )
    .unwrap();
    for workers in [1, 2] {
        timeout_code(&dir, &retention(), workers, 100, None);
        timeout_code(&dir, &retention(), workers, 600_000, Some(100));
    }
    fs::remove_dir_all(dir).unwrap();
}
