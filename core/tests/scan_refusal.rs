//! A refused file name reaches the caller's observer whichever thread of the scan met it.
#![cfg(unix)]
use astrolab::{
    clock::FixedClock, compact::run, config::Config, exec, limits::CancellationToken,
    paths::with_refusal_observer, plan, spec,
};
use serde_json::json;
use std::{
    fs,
    path::Path,
    sync::{Arc, Mutex},
};

/// The names refused while the events of 1 March are counted on `workers` threads.
fn refused(root: &Path, workers: usize) -> Vec<String> {
    let mut config = Config::default();
    config.storage.root = root.to_str().unwrap().to_owned();
    let wire = json!({"spec_version":"1.0","source":{"kind":"events"},
        "time":{"from":"2026-03-01T00:00:00Z","to":"2026-03-02T00:00:00Z"},
        "query":{"kind":"aggregate","select":[{"fn":"count","as":"n"}]}});
    let spec = spec::from_slice(wire.to_string().as_bytes()).unwrap();
    let mut plan = plan::build(
        &spec,
        &config,
        &FixedClock::parse("2026-03-02T00:00:00Z").unwrap(),
    )
    .unwrap();
    plan.set_scan(workers, 1 << 18);
    let names = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&names);
    let result = with_refusal_observer(
        Arc::new(move |_, name, _| seen.lock().unwrap().push(name.to_owned())),
        || exec::execute(&plan, CancellationToken::default(), None),
    );
    assert_eq!(result.unwrap_err().code(), "path_refused");
    names.lock().unwrap().clone()
}

fn write_event(path: &Path) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(
        path,
        "{\"ts\":\"2026-03-01T00:00:00Z\",\"event\":\"x\",\"writer_id\":\"a\",\"ingest_seq\":0}\n",
    )
    .unwrap();
}

#[test]
fn a_refused_raw_file_and_a_refused_part_are_observed_from_every_thread() {
    let dir = std::env::temp_dir().join(format!("astrolab-refusal-{}", std::process::id()));
    let outside = dir.join("outside");
    write_event(&outside);

    let raw = dir.join("raw");
    let day = raw.join("events/raw/dt=2026-03-01");
    fs::create_dir_all(&day).unwrap();
    std::os::unix::fs::symlink(&outside, day.join("events-a.ndjson")).unwrap();

    let packed = dir.join("packed");
    write_event(&packed.join("events/raw/dt=2026-03-01/events-a.ndjson"));
    let mut config = Config::default();
    config.storage.root = packed.to_str().unwrap().to_owned();
    run::run(&config, &CancellationToken::default()).unwrap();
    let parts = packed.join("events/parquet/dt=2026-03-01");
    let part = fs::read_dir(&parts)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    fs::remove_file(&part).unwrap();
    std::os::unix::fs::symlink(&outside, &part).unwrap();

    for workers in [1, 2, 4] {
        assert!(
            refused(&raw, workers).contains(&"events-a.ndjson".to_owned()),
            "raw, {workers} workers"
        );
        let name = part.file_name().unwrap().to_str().unwrap().to_owned();
        assert!(
            refused(&packed, workers).contains(&name),
            "part, {workers} workers"
        );
    }
    fs::remove_dir_all(dir).unwrap();
}
