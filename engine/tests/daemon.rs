//! Daemon behaviour: the real binary for protocol and socket security, and the library `Server`
//! with injected backends for the semaphore, watchdog, panic and response-cap paths, which need a
//! request that is deterministically slow or that panics.
use astrolab_core::limits::CancellationToken;
use astrolab_engine::{
    EngineError,
    daemon::{Backend, Options, Server, bind_private},
    log::Sink,
    protocol::Op,
    testkit::*,
};
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    os::unix::{fs::MetadataExt, net::UnixStream},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_astrolab")
}

// ------------------------------------------------------------------------------ real daemon

#[test]
fn refused_filename_is_logged_in_full_but_absent_from_the_reply() {
    let sb = Sandbox::new(bin());
    sb.default_config();
    let filename = format!("access.log.{}_{}\n\u{1b}[31m", "x".repeat(80), SENTINEL);
    std::os::unix::fs::symlink(sb.path("outside"), sb.path("logs").join(&filename)).unwrap();
    let d = sb.spawn_daemon(&[]);
    let spec = json!({
        "spec_version": "1.0", "source": {"kind": "logs", "name": "nginx"},
        "time": {"from": "2026-12-01T00:00:00Z", "to": "2026-12-02T00:00:00Z"},
        "query": {"kind": "aggregate", "select": [{"fn": "count", "as": "n"}]},
    });
    let reply = call(&d.socket, "query", &spec);
    assert_eq!(reply["error"]["code"], "path_refused");
    assert_eq!(
        reply["error"]["details"],
        json!({"source": "nginx", "reason": "symlink"})
    );
    assert!(!reply.to_string().contains(SENTINEL));
    let log = d.log_text();
    let entry = log
        .lines()
        .find_map(|line| {
            let value: Value = serde_json::from_str(line.strip_prefix("astrolab: ")?).ok()?;
            (value["code"] == "path_refused").then_some(value)
        })
        .expect("operator log must contain the refusal");
    assert_eq!(entry["file"], filename);
    assert_eq!(entry["source"], "nginx");
    assert_eq!(entry["reason"], "symlink");
    assert!(!log.contains('\u{1b}'));
}

#[test]
fn ping_version_ingest_and_query_over_the_socket() {
    let sb = Sandbox::new(bin());
    sb.default_config();
    let d = sb.spawn_daemon(&[]);
    let pong = call(&d.socket, "ping", &json!({}));
    assert_eq!(pong["ok"], true);
    assert_eq!(pong["id"], "t1");
    assert_eq!(pong["protocol_version"], 1);
    assert_eq!(pong["result"]["pong"], true);
    let version = call(&d.socket, "version", &json!({}));
    assert_eq!(version["result"]["version"], "0.1.0");

    let ingest = call(&d.socket, "ingest", &json!({"events": sample_events()}));
    assert_eq!(ingest["ok"], true, "{ingest}");
    assert_eq!(ingest["result"]["accepted"], 6);

    let q = call(&d.socket, "query", &count_by_city());
    assert_eq!(q["ok"], true, "{q}");
    assert_eq!(q["result"]["rows"].as_array().unwrap().len(), 2);
    assert_eq!(q["result"]["rows"][1]["revenue"], "8075");
    // The envelope never carries both a result and an error.
    assert!(q.get("error").is_none());

    // Several requests may share one connection.
    let mut s = connect(&d.socket);
    for _ in 0..3 {
        s.write_all(&frame(&envelope("ping", &json!({})))).unwrap();
        assert_eq!(read_reply(&mut s).unwrap()["ok"], true);
    }
}

#[test]
fn export_over_the_socket_and_query_refuses_a_file_output() {
    let sb = Sandbox::new(bin());
    sb.default_config();
    sb.ingest(&sample_events());
    let d = sb.spawn_daemon(&[]);
    let mut spec = count_by_city();
    let q = call(&d.socket, "export", &spec);
    assert_eq!(q["error"]["code"], "invalid_request");
    spec["output"] = json!({"format": "csv", "filename": "d.csv"});
    let q = call(&d.socket, "query", &spec);
    assert_eq!(q["error"]["code"], "invalid_request");
    assert!(
        !sb.path("storage/exports/d.csv").exists(),
        "a query must have no side effects"
    );
    let e = call(&d.socket, "export", &spec);
    assert_eq!(e["ok"], true, "{e}");
    assert_eq!(e["result"]["export"]["filename"], "d.csv");
    assert!(sb.path("storage/exports/d.csv").is_file());
}

#[test]
fn maintenance_ops_report_not_implemented_over_the_socket() {
    let sb = Sandbox::new(bin());
    sb.default_config();
    let d = sb.spawn_daemon(&[]);
    for op in ["compact", "aggregate", "prune"] {
        let r = call(&d.socket, op, &json!({}));
        assert_eq!(r["ok"], false);
        assert_eq!(r["error"]["code"], "not_implemented");
    }
}

// ------------------------------------------------------------------------- protocol attacks

#[test]
fn attack_unknown_protocol_version_is_refused_listing_versions_then_closed() {
    let sb = Sandbox::new(bin());
    sb.default_config();
    let d = sb.spawn_daemon(&[]);
    for version in [
        json!(2),
        json!(0),
        json!("1"),
        json!(1.5),
        json!(null),
        json!(true),
        json!(-1),
    ] {
        let mut s = connect(&d.socket);
        let body = json!({"protocol_version": version, "id": "x", "op": "ping", "payload": {}});
        s.write_all(&frame(body.to_string().as_bytes())).unwrap();
        let r = read_reply(&mut s).expect("a refusal");
        assert_eq!(r["ok"], false, "{version}");
        assert_eq!(r["error"]["code"], "protocol_version_unsupported");
        assert_eq!(r["error"]["details"]["supported_versions"], json!([1]));
        assert_eq!(r["id"], "x");
        assert!(is_closed(&mut s), "connection must close after {version}");
    }
    // A missing protocol_version is a malformed envelope, also closed.
    let mut s = connect(&d.socket);
    s.write_all(&frame(br#"{"id":"x","op":"ping"}"#)).unwrap();
    assert_eq!(
        read_reply(&mut s).unwrap()["error"]["code"],
        "invalid_request"
    );
    assert!(is_closed(&mut s));
}

#[test]
fn attack_oversized_declared_frame_closes_without_the_body_being_read() {
    let sb = Sandbox::new(bin());
    sb.default_config();
    let d = sb.spawn_daemon(&[]);
    for declared in [262_145u32, 1_048_576, 0x7fff_ffff, u32::MAX] {
        let mut s = connect(&d.socket);
        // Only the header is sent. A server that tried to read the body would block until its
        // I/O timeout (10 s); this one must close at once.
        s.write_all(&declared.to_be_bytes()).unwrap();
        let started = Instant::now();
        assert!(is_closed(&mut s), "declared {declared}");
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "declared {declared} was not closed promptly"
        );
    }
    // Exactly the cap is accepted as a length (and then fails as invalid JSON, not as oversize).
    let mut s = connect(&d.socket);
    let body = vec![b' '; 262_144];
    s.write_all(&frame(&body)).unwrap();
    assert_eq!(
        read_reply(&mut s).unwrap()["error"]["code"],
        "invalid_request"
    );
    // And the daemon is still healthy afterwards.
    assert_eq!(call(&d.socket, "ping", &json!({}))["ok"], true);
}

#[test]
fn attack_unknown_op_is_an_error_never_a_default() {
    let sb = Sandbox::new(bin());
    sb.default_config();
    let d = sb.spawn_daemon(&[]);
    for op in ["", "QUERY", "shell", "query ", "drop", "exec", "../ping"] {
        let r = call(&d.socket, op, &json!({}));
        assert_eq!(r["ok"], false, "{op:?}");
        assert_eq!(r["error"]["code"], "unknown_op", "{op:?}");
        assert!(r.get("result").is_none());
    }
    // A missing op, an op of the wrong type, and an unknown envelope field are shape errors.
    for body in [
        r#"{"protocol_version":1,"id":"a"}"#,
        r#"{"protocol_version":1,"id":"a","op":7}"#,
        r#"{"protocol_version":1,"id":"a","op":"ping","extra":1}"#,
        r#"{"protocol_version":1,"id":"a","op":"ping","op":"query"}"#,
        r#"{"protocol_version":1,"id":5,"op":"ping"}"#,
        r#"[1,2,3]"#,
    ] {
        let r = raw(&d.socket, &frame(body.as_bytes())).expect(body);
        assert_eq!(r["error"]["code"], "invalid_request", "{body}");
    }
}

#[test]
fn malformed_frames_get_typed_errors_and_do_not_hurt_the_daemon() {
    let sb = Sandbox::new(bin());
    sb.default_config();
    let d = sb.spawn_daemon(&[]);
    assert_eq!(
        raw(&d.socket, &frame(b"")).unwrap()["error"]["details"]["reason"],
        "empty_frame"
    );
    assert_eq!(
        raw(&d.socket, &frame(&[0xff, 0xfe, 0x00])).unwrap()["error"]["details"]["reason"],
        "not_utf8"
    );
    assert_eq!(
        raw(&d.socket, &frame(b"{oops")).unwrap()["error"]["details"]["reason"],
        "not_json"
    );
    let long_id = "x".repeat(129);
    let body = json!({"protocol_version":1,"id":long_id,"op":"ping"}).to_string();
    assert_eq!(
        raw(&d.socket, &frame(body.as_bytes())).unwrap()["error"]["details"]["reason"],
        "id_invalid"
    );
    // Truncated frames: the peer simply goes away. The daemon must not hang or die.
    {
        let mut s = connect(&d.socket);
        s.write_all(&100u32.to_be_bytes()).unwrap();
        s.write_all(b"{\"protocol").unwrap();
    }
    {
        let mut s = connect(&d.socket);
        s.write_all(&[0, 0]).unwrap();
    }
    assert_eq!(call(&d.socket, "ping", &json!({}))["ok"], true);
    // A payload that is not the shape the op needs.
    let r = call(&d.socket, "ingest", &json!({"events": "nope"}));
    assert_eq!(r["error"]["details"]["reason"], "payload_shape");
    let r = call(&d.socket, "ingest", &json!([1, 2]));
    assert_eq!(r["error"]["details"]["reason"], "payload_shape");
}

#[test]
fn attack_a_spec_payload_with_a_duplicate_key_is_refused_by_the_wire_profile() {
    let sb = Sandbox::new(bin());
    sb.default_config();
    let d = sb.spawn_daemon(&[]);
    // Built by hand: a JSON library would collapse the duplicate.
    let spec = r#"{"spec_version":"1.0","spec_version":"1.0","source":{"kind":"events"},"time":{"from":"2026-12-01T00:00:00Z","to":"2026-12-02T00:00:00Z"},"query":{"kind":"aggregate","select":[{"fn":"count","as":"n"}]}}"#;
    let body = format!(r#"{{"protocol_version":1,"id":"d","op":"query","payload":{spec}}}"#);
    let r = raw(&d.socket, &frame(body.as_bytes())).unwrap();
    assert_eq!(r["error"]["code"], "spec_invalid");
    assert_eq!(r["error"]["details"]["reason"], "json_duplicate_key");
}

// ---------------------------------------------------------------------------- socket security

#[test]
fn the_socket_is_mode_0600_owned_by_this_user_even_under_a_permissive_umask() {
    let sb = Sandbox::new(bin());
    sb.default_config();
    // Children inherit the umask. 0 would make a naive bind create a 0777 socket.
    let previous = rustix::process::umask(rustix::fs::Mode::empty());
    let d = sb.spawn_daemon(&[]);
    rustix::process::umask(previous);
    let md = fs::symlink_metadata(&d.socket).unwrap();
    assert_eq!(md.mode() & 0o777, 0o600);
    assert_eq!(md.uid(), rustix::process::getuid().as_raw());
}

#[test]
fn bind_private_restores_the_process_umask_and_never_widens_the_mode() {
    let sb = Sandbox::new(bin());
    let path = sb.path("b.sock");
    let before = rustix::process::umask(rustix::fs::Mode::from_bits_truncate(0o022));
    let (_listener, _) = bind_private(&path).unwrap();
    let after = rustix::process::umask(before);
    assert_eq!(after.bits(), 0o022, "the scoped umask must be restored");
    assert_eq!(fs::symlink_metadata(&path).unwrap().mode() & 0o777, 0o600);
}

#[test]
fn a_stale_socket_is_replaced_only_after_a_refused_connect() {
    let sb = Sandbox::new(bin());
    sb.default_config();
    // A dead listener leaves its socket file behind: connect() is refused.
    drop(std::os::unix::net::UnixListener::bind(sb.socket()).unwrap());
    assert!(sb.socket().exists());
    let d = sb.spawn_daemon(&[]);
    assert_eq!(call(&d.socket, "ping", &json!({}))["ok"], true);
}

#[test]
fn a_live_daemon_is_never_displaced() {
    let sb = Sandbox::new(bin());
    sb.default_config();
    let first = sb.spawn_daemon(&[]);
    let second = sb.cli(&["daemon"], b"");
    assert_eq!(second.code, 1);
    assert_eq!(second.error_code(), "startup_failed");
    assert_eq!(
        second.stderr_json()["error"]["details"]["reason"],
        "socket_in_use"
    );
    // The first one still answers: its socket was not unlinked.
    assert_eq!(call(&first.socket, "ping", &json!({}))["ok"], true);
}

#[test]
fn a_path_that_is_not_a_socket_is_never_deleted() {
    let sb = Sandbox::new(bin());
    sb.default_config();
    fs::write(sb.socket(), "precious").unwrap();
    let out = sb.cli(&["daemon"], b"");
    assert_eq!(
        out.stderr_json()["error"]["details"]["reason"],
        "socket_path_not_socket"
    );
    assert_eq!(fs::read_to_string(sb.socket()).unwrap(), "precious");
}

#[test]
fn an_overlong_socket_path_is_refused_with_a_clear_error() {
    let sb = Sandbox::new(bin());
    let long = format!("{}/{}", sb.dir.display(), "s".repeat(120));
    let cfg = sb
        .config_text(&format!("socket = \"{long}\""), "")
        .replace(&format!("socket = \"{}/s.sock\"\n", sb.dir.display()), "");
    fs::write(sb.path("astrolab.toml"), cfg).unwrap();
    let out = sb.cli(&["daemon"], b"");
    assert_eq!(
        out.stderr_json()["error"]["details"]["reason"],
        "socket_path_too_long"
    );
}

#[test]
fn sigterm_stops_the_daemon_and_unlinks_its_socket() {
    let sb = Sandbox::new(bin());
    sb.default_config();
    let mut d = sb.spawn_daemon(&[]);
    let pid = d.child.id();
    let pid = rustix::process::Pid::from_raw(i32::try_from(pid).unwrap()).unwrap();
    rustix::process::kill_process(pid, rustix::process::Signal::TERM).unwrap();
    let exit = d.child.wait().unwrap();
    assert!(exit.success(), "{exit:?} {}", d.log_text());
    assert!(
        !sb.socket().exists(),
        "the socket must be unlinked on a clean stop"
    );
}

// ------------------------------------------------------------ injected-backend server tests

struct Probe {
    live: AtomicUsize,
    peak: AtomicUsize,
    sleep: Duration,
}
impl Backend for Probe {
    fn execute(
        &self,
        op: Op,
        _payload: &[u8],
        _t: &CancellationToken,
    ) -> Result<Value, EngineError> {
        if !op.is_query_like() {
            return Ok(json!({"pong": true}));
        }
        let now = self.live.fetch_add(1, Ordering::SeqCst) + 1;
        self.peak.fetch_max(now, Ordering::SeqCst);
        std::thread::sleep(self.sleep);
        self.live.fetch_sub(1, Ordering::SeqCst);
        Ok(json!({"rows": [], "meta": {}}))
    }
}

fn options(log: Sink) -> Options {
    Options {
        max_concurrent_queries: 4,
        acquire_timeout: Duration::from_millis(50),
        request_timeout: Duration::from_secs(5),
        grace: Duration::from_millis(200),
        max_response_bytes: 1 << 20,
        max_connections: 256,
        io_timeout: Duration::from_secs(10),
        log,
    }
}
fn capture() -> (Sink, Arc<Mutex<Vec<String>>>) {
    let lines = Arc::new(Mutex::new(Vec::new()));
    let sink = lines.clone();
    (
        Arc::new(move |l: &str| sink.lock().unwrap().push(l.to_owned())),
        lines,
    )
}

fn serve(
    sb: &Sandbox,
    backend: Arc<dyn Backend>,
    opts: Options,
) -> (
    std::path::PathBuf,
    astrolab_engine::daemon::ShutdownHandle,
    std::thread::JoinHandle<()>,
) {
    let path = sb.path("t.sock");
    let server = Server::bind(&path, backend, opts).unwrap();
    let handle = server.shutdown_handle();
    let join = std::thread::spawn(move || server.serve());
    (path, handle, join)
}

#[test]
fn attack_64_concurrent_queries_against_4_slots_yield_too_busy_without_exceeding_4() {
    let sb = Sandbox::new(bin());
    let probe = Arc::new(Probe {
        live: AtomicUsize::new(0),
        peak: AtomicUsize::new(0),
        sleep: Duration::from_millis(400),
    });
    let (sink, _) = capture();
    let (path, stop, join) = serve(&sb, probe.clone(), options(sink));
    let barrier = Arc::new(std::sync::Barrier::new(64));
    let threads: Vec<_> = (0..64)
        .map(|_| {
            let (path, barrier) = (path.clone(), barrier.clone());
            std::thread::spawn(move || {
                let mut s = UnixStream::connect(&path).unwrap();
                barrier.wait();
                s.write_all(&frame(&envelope("query", &json!({})))).unwrap();
                read_reply(&mut s).unwrap()
            })
        })
        .collect();
    let replies: Vec<Value> = threads.into_iter().map(|t| t.join().unwrap()).collect();
    let ok = replies.iter().filter(|r| r["ok"] == true).count();
    let busy = replies
        .iter()
        .filter(|r| r["error"]["code"] == "too_busy")
        .count();
    assert_eq!(ok + busy, 64, "every reply is a result or too_busy");
    assert!(
        (1..=8).contains(&ok),
        "ok={ok}: slots are 4, a few late arrivals at most"
    );
    assert!(busy >= 56, "busy={busy}");
    assert!(
        probe.peak.load(Ordering::SeqCst) <= 4,
        "peak concurrency {}",
        probe.peak.load(Ordering::SeqCst)
    );
    stop.trigger();
    join.join().unwrap();
}

#[test]
fn ping_and_ingest_are_not_gated_by_the_query_semaphore() {
    let sb = Sandbox::new(bin());
    let probe = Arc::new(Probe {
        live: AtomicUsize::new(0),
        peak: AtomicUsize::new(0),
        sleep: Duration::from_millis(600),
    });
    let (sink, _) = capture();
    let mut opts = options(sink);
    opts.max_concurrent_queries = 1;
    let (path, stop, join) = serve(&sb, probe, opts);
    let busy = {
        let path = path.clone();
        std::thread::spawn(move || call(&path, "query", &json!({})))
    };
    std::thread::sleep(Duration::from_millis(100));
    let started = Instant::now();
    assert_eq!(call(&path, "ping", &json!({}))["ok"], true);
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "ping waited for the query slot"
    );
    assert_eq!(
        call(&path, "query", &json!({}))["error"]["code"],
        "too_busy"
    );
    assert_eq!(busy.join().unwrap()["ok"], true);
    stop.trigger();
    join.join().unwrap();
}

struct Panics;
impl Backend for Panics {
    fn execute(&self, _: Op, _: &[u8], _: &CancellationToken) -> Result<Value, EngineError> {
        panic!("boom_marker_77 /etc/shadow postgres://u:pw@h/db");
    }
}

#[test]
fn a_panic_becomes_internal_error_with_no_payload_and_the_message_goes_to_the_log() {
    let sb = Sandbox::new(bin());
    let (sink, lines) = capture();
    let (path, stop, join) = serve(&sb, Arc::new(Panics), options(sink));
    for op in ["query", "ingest", "ping"] {
        let reply = call(&path, op, &json!({}));
        assert_eq!(reply["ok"], false);
        assert_eq!(reply["error"]["code"], "internal_error");
        assert_eq!(reply["error"]["message"], "internal error");
        assert_eq!(reply["error"]["details"], json!({}));
        let text = reply.to_string();
        for forbidden in ["boom_marker_77", "/etc/shadow", "postgres://", "pw@"] {
            assert!(!text.contains(forbidden), "{text}");
        }
    }
    let log = lines.lock().unwrap().join("\n");
    assert!(
        log.contains("boom_marker_77"),
        "the operator log must carry the panic message: {log}"
    );
    // The slot was released by the panicking worker: queries still run afterwards.
    assert_eq!(
        call(&path, "query", &json!({}))["error"]["code"],
        "internal_error"
    );
    stop.trigger();
    join.join().unwrap();
}

struct Runaway;
impl Backend for Runaway {
    fn execute(&self, _: Op, _: &[u8], token: &CancellationToken) -> Result<Value, EngineError> {
        // Ignores cancellation for 2 s: the watchdog must answer the caller regardless.
        let until = Instant::now() + Duration::from_secs(2);
        while Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
            let _ = token.is_cancelled();
        }
        Ok(json!({"rows": []}))
    }
}
struct Cooperative;
impl Backend for Cooperative {
    fn execute(&self, _: Op, _: &[u8], token: &CancellationToken) -> Result<Value, EngineError> {
        while !token.is_cancelled() {
            std::thread::sleep(Duration::from_millis(5));
        }
        Err(EngineError::Core(astrolab_core::Error::Timeout))
    }
}

#[test]
fn the_watchdog_cancels_cooperative_work_and_abandons_a_runaway_without_leaking_its_slot() {
    let sb = Sandbox::new(bin());
    let (sink, _) = capture();
    let mut opts = options(sink.clone());
    opts.request_timeout = Duration::from_millis(150);
    opts.grace = Duration::from_millis(100);
    opts.max_concurrent_queries = 1;
    let (path, stop, join) = serve(&sb, Arc::new(Cooperative), opts.clone());
    let started = Instant::now();
    assert_eq!(call(&path, "query", &json!({}))["error"]["code"], "timeout");
    assert!(started.elapsed() < Duration::from_secs(2));
    stop.trigger();
    join.join().unwrap();

    let sb2 = Sandbox::new(bin());
    let (path, stop, join) = serve(&sb2, Arc::new(Runaway), opts);
    let started = Instant::now();
    let r = call(&path, "query", &json!({}));
    assert_eq!(r["error"]["code"], "timeout");
    assert!(
        started.elapsed() < Duration::from_millis(1500),
        "caller waited for the runaway"
    );
    // The runaway still holds the only slot, so a second query is refused, not stacked on top.
    assert_eq!(
        call(&path, "query", &json!({}))["error"]["code"],
        "too_busy"
    );
    stop.trigger();
    join.join().unwrap();
}

struct Huge;
impl Backend for Huge {
    fn execute(&self, _: Op, _: &[u8], _: &CancellationToken) -> Result<Value, EngineError> {
        Ok(json!({"rows": ["x".repeat(4096)]}))
    }
}

#[test]
fn a_reply_over_max_response_bytes_is_result_too_large_never_truncated() {
    let sb = Sandbox::new(bin());
    let (sink, _) = capture();
    let mut opts = options(sink);
    opts.max_response_bytes = 1024;
    let (path, stop, join) = serve(&sb, Arc::new(Huge), opts);
    let r = call(&path, "query", &json!({}));
    assert_eq!(r["error"]["code"], "result_too_large");
    assert_eq!(r["error"]["details"]["value"], 1024);
    assert!(r.get("result").is_none());
    stop.trigger();
    join.join().unwrap();
}

#[test]
fn zero_query_slots_is_refused_at_startup() {
    let sb = Sandbox::new(bin());
    let (sink, _) = capture();
    let mut opts = options(sink);
    opts.max_concurrent_queries = 0;
    let err = Server::bind(&sb.path("z.sock"), Arc::new(Panics), opts)
        .err()
        .unwrap();
    assert_eq!(err.code(), "startup_failed");
}
