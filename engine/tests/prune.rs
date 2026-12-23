//! `prune` through the binary: the CLI and the daemon, and ingest running beside it.
use astrolab_engine::testkit::*;
use serde_json::{Value, json};
use std::{
    fs,
    sync::atomic::{AtomicBool, Ordering},
    thread,
};

/// Past the default raw retention for good; parts are kept far longer here, so that no date in
/// this file ever expires from them.
const DAY: &str = "2020-01-05";

fn sandbox() -> Sandbox {
    let sb = Sandbox::new(env!("CARGO_BIN_EXE_astrolab"));
    let text = sb
        .config_text("", "")
        .replace("[storage]", "[storage]\nretention_days_parquet = 100000");
    fs::write(sb.path("astrolab.toml"), text).unwrap();
    sb
}

fn ok(out: Out) -> Value {
    assert_eq!(out.code, 0, "{}", out.stderr);
    out.stdout_json()
}

#[test]
fn the_cli_and_the_daemon_prune_and_dry_run() {
    let sb = sandbox();
    let day = DAY;
    let at = format!("{day}T10:00:00Z");
    assert_eq!(sb.ingest(&[event(&at, "hit", "u", "c", 1)]).code, 0);
    ok(sb.cli(&["compact"], b""));
    let raw = sb.path(&format!("storage/events/raw/dt={day}/events-web-1.ndjson"));
    assert!(raw.exists(), "control: the file ingest wrote");
    let bytes = fs::metadata(&raw).unwrap().len();
    let report = json!({"raw_deleted": 1, "raw_kept": 0, "parts_deleted": 0,
                        "bytes_freed": bytes, "days_expired": 0});
    let daemon = sb.spawn_daemon(&[]);
    assert_eq!(ok(sb.cli(&["prune", "--dry-run"], b"")), report);
    let reply = call(&sb.socket(), "prune", &json!({"dry_run": true}));
    assert_eq!(reply["result"], report, "{reply}");
    assert!(raw.exists());
    for payload in [json!({"dry_run": 1}), json!({"dryrun": true}), json!([])] {
        let reply = call(&sb.socket(), "prune", &payload);
        assert_eq!(reply["error"]["code"], "invalid_request", "{payload}");
    }
    assert!(raw.exists(), "a refused request deletes nothing");
    let reply = call(&sb.socket(), "prune", &json!({}));
    assert_eq!(reply["result"], report, "{reply}");
    assert!(!raw.exists());
    let nothing = json!({"raw_deleted": 0, "raw_kept": 0, "parts_deleted": 0,
                         "bytes_freed": 0, "days_expired": 0});
    assert_eq!(ok(sb.cli(&["prune"], b"")), nothing);
    drop(daemon);
}

#[test]
fn an_engine_with_another_retention_than_expected_deletes_nothing() {
    let sb = sandbox();
    assert_eq!(
        sb.ingest(&[event(&format!("{DAY}T10:00:00Z"), "hit", "u", "c", 1)])
            .code,
        0
    );
    ok(sb.cli(&["compact"], b""));
    let raw = sb.path(&format!("storage/events/raw/dt={DAY}/events-web-1.ndjson"));
    let daemon = sb.spawn_daemon(&[]);
    // The engine has 14 and 100000.
    for (raw_days, parquet_days) in [(15, 100_000), (14, 400), (0, 0)] {
        for dry_run in [false, true] {
            let reply = call(
                &sb.socket(),
                "prune",
                &json!({"dry_run": dry_run, "retention_days_raw": raw_days,
                        "retention_days_parquet": parquet_days}),
            );
            assert_eq!(reply["error"]["code"], "invalid_request", "{reply}");
            assert_eq!(reply["error"]["details"]["reason"], "retention_mismatch");
        }
        let (raw_days, parquet_days) = (raw_days.to_string(), parquet_days.to_string());
        let out = sb.cli(
            &[
                "prune",
                "--retention-days-raw",
                &raw_days,
                "--retention-days-parquet",
                &parquet_days,
            ],
            b"",
        );
        assert_ne!(out.code, 0);
        assert!(out.stderr.contains("retention_mismatch"), "{}", out.stderr);
    }
    // Only one of the two is not an expectation.
    let reply = call(&sb.socket(), "prune", &json!({"retention_days_raw": 14}));
    assert_eq!(reply["error"]["details"]["reason"], "payload_shape");
    assert_ne!(sb.cli(&["prune", "--retention-days-raw=14"], b"").code, 0);
    assert!(raw.exists(), "a refused prune deletes nothing");

    let same = ["--retention-days-raw=14", "--retention-days-parquet=100000"];
    let dry = ok(sb.cli(&["prune", "--dry-run", same[0], same[1]], b""));
    assert_eq!(dry["raw_deleted"], 1);
    assert!(raw.exists());
    let reply = call(
        &sb.socket(),
        "prune",
        &json!({"retention_days_raw": 14, "retention_days_parquet": 100_000}),
    );
    assert_eq!(reply["result"]["raw_deleted"], 1, "{reply}");
    assert!(!raw.exists());
    drop(daemon);
}

#[test]
fn dry_run_is_a_flag_of_prune_alone() {
    let sb = sandbox();
    for args in [
        &["compact", "--dry-run"][..],
        &["compact", "--retention-days-raw", "14"],
        &["prune", "--retention-days-raw", "x"],
        &["prune", "--dry-run=false"],
        &["prune", "--dry-run", "false"],
        &["prune", "--now", "2030-01-01T00:00:00Z"],
    ] {
        assert_eq!(sb.cli(args, b"").code, 2, "{args:?}");
    }
}

#[test]
fn prune_takes_the_compaction_lock() {
    let sb = sandbox();
    let root = sb.path("storage");
    let held = astrolab_core::compact::manifest::Compaction::begin(&root).unwrap();
    let out = sb.cli(&["prune"], b"");
    assert_eq!(
        (out.code, out.error_code().as_str()),
        (1, "compaction_locked")
    );
    let daemon = sb.spawn_daemon(&[]);
    let reply = call(&sb.socket(), "prune", &json!({}));
    assert_eq!(reply["error"]["code"], "compaction_locked");
    drop((held, daemon));
}

/// Another process ingests into an old day while prune and compaction run over it, round after
/// round. Every accepted event is answered exactly once.
#[test]
fn a_late_event_ingested_while_pruning_is_never_lost() {
    const ROUNDS: u64 = 60;
    let sb = sandbox();
    let day = DAY;
    let at = format!("{day}T10:00:00Z");
    let stop = AtomicBool::new(false);
    /// Stops the other side however this one ends, or a failed assertion would hang the test.
    struct Stop<'a>(&'a AtomicBool);
    impl Drop for Stop<'_> {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }
    thread::scope(|scope| {
        let maintenance = scope.spawn(|| {
            let mut deleted = 0;
            while !stop.load(Ordering::SeqCst) {
                ok(sb.cli(&["compact"], b""));
                deleted += ok(sb.cli(&["prune"], b""))["raw_deleted"].as_u64().unwrap();
            }
            deleted
        });
        let stopping = Stop(&stop);
        let query = json!({"spec_version": "1.0", "source": {"kind": "events"},
            "time": {"from": format!("{day}T00:00:00Z"), "to": format!("{day}T23:00:00Z")},
            "query": {"kind": "aggregate", "select": [{"fn": "count", "as": "n"}]}})
        .to_string();
        for round in 1..=ROUNDS {
            let out = sb.ingest(&[event(&at, "hit", &format!("u{round}"), "c", 1)]);
            assert_eq!(out.code, 0, "{}", out.stderr);
            let seen = ok(sb.cli(&["query"], query.as_bytes()));
            assert_eq!(seen["rows"][0]["n"], round, "round {round}");
        }
        drop(stopping);
        assert!(
            maintenance.join().unwrap() > 0,
            "prune never deleted anything"
        );
    });
}
