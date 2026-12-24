//! What a scan of compacted parts really holds, against what it charges to `max_memory_mb`.
//!
//! The allocation counter the other tests use counts only its own thread, and the scan makes its
//! rows on others, so this measures the process: each case runs in a child of this test binary and
//! reads the child's peak resident size.
#![cfg(target_os = "linux")]
use astrolab::{
    clock::FixedClock, compact::run, config::Config, exec, limits::CancellationToken, plan, spec,
};
use serde_json::Value;
use serde_json::json;
use std::{fmt::Write as _, fs, io::Write as _, path::Path, process::Command};

const CHILD: &str = "ASTROLAB_MEMORY_CHILD";
const CHILD_LONG: &str = "ASTROLAB_MEMORY_LONG";
const PARTS: u64 = 8;
const ROWS: u64 = 25_000;

fn config(root: &Path) -> Config {
    let mut config = Config::default();
    config.storage.root = root.to_str().unwrap().to_owned();
    config.limits.timeout_ms = 600_000;
    config
}

fn status(field: &str) -> u64 {
    fs::read_to_string("/proc/self/status")
        .unwrap()
        .lines()
        .find_map(|l| l.strip_prefix(field))
        .and_then(|v| v.split_whitespace().next()?.parse::<u64>().ok())
        .unwrap()
        * 1024
}

/// Stacks, allocator arenas and the decoder's scratch are not the query's.
fn far_more_than_charged(held: u64, charged: u64) -> bool {
    held > charged + 48
}

/// Parts of long rows, every one of which reaches the analysis.
fn store(root: &Path) {
    let mut seed = 1_u64;
    for part in 0..PARTS {
        let path = root.join(format!(
            "events/raw/dt=2026-03-{:02}/events-a.ndjson",
            part + 1
        ));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut text = String::new();
        for i in 0..ROWS {
            // Text that does not compress away.
            let mut blob = String::new();
            for _ in 0..40 {
                seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                write!(blob, "{seed:016x}").unwrap();
            }
            writeln!(
                text,
                r#"{{"ts":"2026-03-{:02}T00:00:00Z","event":"x","writer_id":"a","ingest_seq":{i},"blob":"{blob}"}}"#,
                part + 1
            )
            .unwrap();
        }
        fs::write(path, text).unwrap();
    }
    run::run(&config(root), &CancellationToken::default()).unwrap();
}

/// Run in the child: one query with `workers` threads.
fn report(config: &Config, wire: &Value, workers: usize, rows: u64) {
    let spec = spec::from_slice(wire.to_string().as_bytes()).unwrap();
    let mut plan = plan::build(
        &spec,
        config,
        &FixedClock::parse("2026-04-02T00:00:00Z").unwrap(),
    )
    .unwrap();
    plan.set_scan(workers, 1 << 18);
    // Resets the peak resident size to the present one.
    fs::write("/proc/self/clear_refs", "5").unwrap();
    let before = status("VmRSS:");
    let (result, charged) = exec::execute_measured(&plan).unwrap();
    let held = status("VmHWM:").saturating_sub(before);
    assert_eq!(result.meta.rows_scanned, rows);
    println!("HELD {held} CHARGED {charged}");
}

/// Runs `test` in a process of its own for each number of threads, and returns those for which
/// `too_much` says of the megabytes held and charged that it was.
fn children(
    test: &str,
    variable: &str,
    root: &Path,
    too_much: fn(u64, u64) -> bool,
) -> Vec<(usize, u64, u64)> {
    let mut failures = Vec::new();
    for workers in [1, 2, 4] {
        let out = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture"])
            .env(variable, format!("{workers} {}", root.display()))
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        let words: Vec<&str> = text
            .split("HELD ")
            .nth(1)
            .unwrap_or_else(|| panic!("{text}"))
            .split_whitespace()
            .collect();
        let held: u64 = words[0].parse().unwrap();
        let charged: u64 = words[2].parse().unwrap();
        eprintln!(
            "MEMORY {test} {workers} workers: held {} MB, charged {} MB",
            held >> 20,
            charged >> 20
        );
        if too_much(held >> 20, charged >> 20) {
            failures.push((workers, held >> 20, charged >> 20));
        }
    }
    failures
}

#[test]
fn a_scan_charges_what_it_holds() {
    if let Ok(case) = std::env::var(CHILD) {
        let (workers, root) = case.split_once(' ').unwrap();
        let wire = json!({"spec_version":"1.0","source":{"kind":"events"},
            "time":{"from":"2026-03-01T00:00:00Z","to":"2026-04-01T00:00:00Z"},
            "query":{"kind":"aggregate","select":[{"fn":"count","as":"n"}],
                "filter":{"field":"blob","op":"ne","value":""}}});
        report(
            &config(Path::new(root)),
            &wire,
            workers.parse().unwrap(),
            PARTS * ROWS,
        );
        return;
    }
    let dir = std::env::temp_dir().join(format!("astrolab-memory-{}", std::process::id()));
    let root = dir.join("root");
    store(&root);
    let failures = children(
        "a_scan_charges_what_it_holds",
        CHILD,
        &root,
        far_more_than_charged,
    );
    fs::remove_dir_all(dir).unwrap();
    assert!(
        failures.is_empty(),
        "held far more than charged: {failures:?}"
    );
}

/// A quantile's samples are charged as memory, eight bytes each, and are not states.
#[test]
fn quantile_samples_are_memory_and_not_states() {
    let dir = std::env::temp_dir().join(format!("astrolab-samples-{}", std::process::id()));
    let path = dir.join("events/raw/dt=2026-03-01/events-a.ndjson");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut text = String::new();
    for i in 0..100_000 {
        writeln!(
            text,
            r#"{{"ts":"2026-03-01T00:00:00Z","event":"x","writer_id":"a","ingest_seq":{i},"v":{i}}}"#
        )
        .unwrap();
    }
    fs::write(path, text).unwrap();
    let wire = json!({"spec_version":"1.0","source":{"kind":"events"},
        "time":{"from":"2026-03-01T00:00:00Z","to":"2026-03-02T00:00:00Z"},
        "query":{"kind":"aggregate","select":[{"fn":"quantile","field":"v","q":0.95,"as":"p"}]}});
    let run = |states: u64, memory: u64| {
        let mut config = config(&dir);
        config.limits.max_distinct_states = states;
        config.limits.max_memory_mb = memory;
        let spec = spec::from_slice(wire.to_string().as_bytes()).unwrap();
        let mut plan = plan::build(
            &spec,
            &config,
            &FixedClock::parse("2026-04-02T00:00:00Z").unwrap(),
        )
        .unwrap();
        plan.set_scan(1, 1 << 18);
        exec::execute_measured(&plan)
    };
    let (result, charged) = run(1, 64).unwrap();
    assert_eq!(result.meta.rows_scanned, 100_000);
    // The list has grown to 131072 samples.
    assert!(charged >= 131_072 * 8, "{charged}");
    assert!(charged < 131_072 * 8 + (4 << 20), "{charged}");
    assert_eq!(run(1, 1).unwrap_err().code(), "limit_exceeded");
    fs::remove_dir_all(dir).unwrap();
}

/// Long lines under a raised `max_record_bytes`: the reading thread holds no more of them than it
/// is reserved for.
#[test]
fn long_lines_ahead_of_the_query_are_charged() {
    const LINE: usize = 30 << 20;
    let long = |root: &Path| {
        let mut config = config(root);
        config.limits.max_record_bytes = 31 << 20;
        // Room for the threads, and for no more than two of the lines to be reserved at once.
        config.limits.max_memory_mb = 340;
        config
    };
    if let Ok(case) = std::env::var(CHILD_LONG) {
        let (workers, root) = case.split_once(' ').unwrap();
        let wire = json!({"spec_version":"1.0","source":{"kind":"events"},
            "time":{"from":"2026-03-01T00:00:00Z","to":"2026-04-01T00:00:00Z"},
            "query":{"kind":"aggregate","select":[{"fn":"count","as":"n"}],
                "filter":{"field":"event","op":"ne","value":"x"}}});
        report(&long(Path::new(root)), &wire, workers.parse().unwrap(), 14);
        return;
    }
    let dir = std::env::temp_dir().join(format!("astrolab-long-{}", std::process::id()));
    let path = dir.join("events/raw/dt=2026-03-01/events-a.ndjson");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    // Escapes are slow to parse, so the reading thread gets well ahead.
    let blob = "\\n".repeat(LINE / 2 - 100);
    let mut file = fs::File::create(path).unwrap();
    for i in 0..14 {
        writeln!(
            file,
            r#"{{"ts":"2026-03-01T00:00:00Z","event":"x","writer_id":"a","ingest_seq":{i},"blob":"{blob}"}}"#
        )
        .unwrap();
    }
    drop(file);
    let failures = children(
        "long_lines_ahead_of_the_query_are_charged",
        CHILD_LONG,
        &dir,
        far_more_than_charged,
    );
    fs::remove_dir_all(dir).unwrap();
    assert!(
        failures.is_empty(),
        "held far more than charged: {failures:?}"
    );
}

/// A task's rows are handed on in pieces: a part of many rows is never all held as records at
/// once. What it is charged is no guide here: a part is reserved for generously before it is read.
#[test]
fn a_part_of_many_rows_is_taken_piece_by_piece() {
    const CHILD_WIDE: &str = "ASTROLAB_MEMORY_WIDE";
    const WIDE: u64 = 200_000;
    let fields = || (0..8).map(|i| format!("f{i}"));
    if let Ok(case) = std::env::var(CHILD_WIDE) {
        let (workers, root) = case.split_once(' ').unwrap();
        let filters: Vec<Value> = fields()
            .map(|field| json!({"field":field,"op":"ne","value":""}))
            .collect();
        let wire = json!({"spec_version":"1.0","source":{"kind":"events"},
            "time":{"from":"2026-03-01T00:00:00Z","to":"2026-04-01T00:00:00Z"},
            "query":{"kind":"aggregate","select":[{"fn":"count","as":"n"}],
                "filter":{"all":filters}}});
        report(
            &config(Path::new(root)),
            &wire,
            workers.parse().unwrap(),
            WIDE,
        );
        return;
    }
    let dir = std::env::temp_dir().join(format!("astrolab-wide-{}", std::process::id()));
    let path = dir.join("events/raw/dt=2026-03-01/events-a.ndjson");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let props: String = fields()
        .map(|field| format!(r#","{field}":"abcdefgh""#))
        .collect();
    let mut text = String::new();
    for i in 0..WIDE {
        writeln!(
            text,
            r#"{{"ts":"2026-03-01T00:00:00Z","event":"x","writer_id":"a","ingest_seq":{i}{props}}}"#
        )
        .unwrap();
    }
    fs::write(path, text).unwrap();
    run::run(&config(&dir), &CancellationToken::default()).unwrap();
    // Pieces of rows come to about 25 MB here, all of the rows at once to well over 100 MB.
    let failures = children(
        "a_part_of_many_rows_is_taken_piece_by_piece",
        CHILD_WIDE,
        &dir,
        |held, _| held > 80,
    );
    fs::remove_dir_all(dir).unwrap();
    assert!(
        failures.is_empty(),
        "held the rows all at once: {failures:?}"
    );
}
