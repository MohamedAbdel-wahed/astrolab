//! `compact` through the CLI and the daemon: its report, the lock, and the daemon's own time rule
//! for it.
use astrolab_core::{compact::manifest::Compaction, limits::CancellationToken};
use astrolab_engine::{
    EngineError,
    daemon::{Backend, Options, Server},
    log::Sink,
    protocol::Op,
    testkit::*,
};
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

fn sandbox() -> Sandbox {
    let sb = Sandbox::new(env!("CARGO_BIN_EXE_astrolab"));
    sb.default_config();
    sb
}
fn report(rows: u64, raw_files: u64, bytes: &Value) -> Value {
    json!({
        "raw_files": raw_files, "parts_written": raw_files, "rows": rows, "skipped_lines": 0,
        "bytes_read": bytes, "orphans_removed": 0, "restarted_files": 0,
    })
}
fn raw_len(sb: &Sandbox) -> u64 {
    std::fs::metadata(sb.path("storage/events/raw/dt=2026-12-01/events-web-1.ndjson"))
        .unwrap()
        .len()
}

#[test]
fn cli_compact_reports_counts_and_is_a_no_op_the_second_time() {
    let sb = sandbox();
    sb.ingest(&sample_events());
    let out = sb.cli(&["compact"], b"");
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(out.stdout_json(), report(6, 1, &json!(raw_len(&sb))));
    let out = sb.cli(&["compact", "--format", "json"], b"");
    assert_eq!(out.stdout_json(), report(0, 0, &json!(0)));
}

#[test]
fn a_held_lock_is_compaction_locked_for_the_cli_and_the_daemon() {
    let sb = sandbox();
    sb.ingest(&sample_events());
    let d = sb.spawn_daemon(&[]);
    let held = Compaction::begin(&sb.path("storage")).unwrap();
    let out = sb.cli(&["compact"], b"");
    assert_eq!(
        (out.code, out.error_code().as_str()),
        (1, "compaction_locked")
    );
    assert!(out.stdout.is_empty());
    let reply = call(&d.socket, "compact", &json!({}));
    assert_eq!(reply["error"]["code"], "compaction_locked");
    drop(held);
    let reply = call(&d.socket, "compact", &json!({}));
    assert_eq!(
        reply["result"],
        report(6, 1, &json!(raw_len(&sb))),
        "{reply}"
    );
}

// ------------------------------------------------------------ the daemon's rules for compaction

/// `compact` runs until told to finish or cancelled; every other op answers at once.
struct Slow {
    finish: Mutex<mpsc::Receiver<()>>,
    started: Mutex<mpsc::Sender<()>>,
}
impl Backend for Slow {
    fn execute(&self, op: Op, _: &[u8], token: &CancellationToken) -> Result<Value, EngineError> {
        if op != Op::Compact {
            return Ok(json!({}));
        }
        self.started.lock().unwrap().send(()).unwrap();
        let finish = self.finish.lock().unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        while !token.is_cancelled() && Instant::now() < deadline {
            if finish.recv_timeout(Duration::from_millis(10)).is_ok() {
                return Ok(json!({"done": true}));
            }
        }
        Err(EngineError::Core(astrolab_core::Error::Timeout))
    }
}

struct Running {
    sb: Sandbox,
    finish: mpsc::Sender<()>,
    started: mpsc::Receiver<()>,
    stop: astrolab_engine::daemon::ShutdownHandle,
    server: thread::JoinHandle<()>,
}
/// A daemon with one query slot and a 50 ms request timeout.
fn daemon() -> Running {
    let sb = sandbox();
    let (finish, finished) = mpsc::channel();
    let (start, started) = mpsc::channel();
    let log: Sink = Arc::new(|_: &str| {});
    let mut opts = Options::from_config(&Default::default(), log);
    opts.max_concurrent_queries = 1;
    opts.acquire_timeout = Duration::from_millis(50);
    opts.request_timeout = Duration::from_millis(50);
    opts.grace = Duration::from_millis(50);
    let backend = Arc::new(Slow {
        finish: Mutex::new(finished),
        started: Mutex::new(start),
    });
    let server = Server::bind(&sb.socket(), backend, opts).unwrap();
    let stop = server.shutdown_handle();
    Running {
        sb,
        finish,
        started,
        stop,
        server: thread::spawn(move || server.serve()),
    }
}

#[test]
fn compaction_outlives_the_query_timeout_and_holds_no_query_slot() {
    let d = daemon();
    let socket = d.sb.socket();
    let compaction = thread::spawn(move || call(&socket, "compact", &json!({})));
    d.started.recv_timeout(Duration::from_secs(5)).unwrap();
    // Far past request_timeout + grace.
    thread::sleep(Duration::from_millis(400));
    // The only query slot is free while compaction runs.
    let query = call(&d.sb.socket(), "query", &json!({}));
    assert_eq!(query["ok"], true, "{query}");
    d.finish.send(()).unwrap();
    let reply = compaction.join().unwrap();
    assert_eq!(reply["result"], json!({"done": true}), "{reply}");
    d.stop.trigger();
    d.server.join().unwrap();
}

#[test]
fn shutdown_cancels_a_running_compaction_and_still_answers() {
    let d = daemon();
    let socket = d.sb.socket();
    let compaction = thread::spawn(move || call(&socket, "compact", &json!({})));
    d.started.recv_timeout(Duration::from_secs(5)).unwrap();
    // Still running past the query timeout: the cancellation below is the shutdown's.
    thread::sleep(Duration::from_millis(400));
    assert!(!compaction.is_finished());
    let asked = Instant::now();
    d.stop.trigger();
    let reply = compaction.join().unwrap();
    assert_eq!(reply["error"]["code"], "timeout", "{reply}");
    d.server.join().unwrap();
    assert!(
        asked.elapsed() < Duration::from_secs(4),
        "{:?}",
        asked.elapsed()
    );
}
