//! Runtime attack refusals (`docs/security-and-limits.md`, "Attack-refused test matrix"). Each test
//! mounts the attack and asserts that it FAILS. `scripts/verify.sh` check 6b requires this target
//! to exist and to run a non-zero number of tests.
#![cfg(unix)]
use astrolab::{
    Error,
    clock::FixedClock,
    config::Config,
    error::PathRefusal,
    ingest::{Ingestor, WriterId},
    parsers::{nginx::NginxParser, parse_reader},
    paths::{Containment, SourceDir},
    redact::{HashKey, IncomingEvent, Redactor, WarningKind},
    spec::Ident,
};
use serde_json::{Map, Value, json};
use std::{
    fs,
    io::Read,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
    time::Duration,
};

// ---------------------------------------------------------------------------------- fixtures

static COUNTER: AtomicU32 = AtomicU32::new(0);

/// A unique scratch directory under cargo's per-target temp dir, removed on drop.
struct Tmp(PathBuf);
impl Tmp {
    fn new(tag: &str) -> Self {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let raw = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("refusals-{tag}-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&raw);
        fs::create_dir_all(&raw).unwrap();
        Self(fs::canonicalize(raw).unwrap())
    }
    fn path(&self) -> &Path {
        &self.0
    }
}
impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const LINE: &str =
    r#"192.0.2.10 - - [03/Dec/2026:10:00:00 +0000] "GET /a HTTP/1.1" 200 5 "-" "ua" 0.1"#;

/// `<tmp>/nginx/access.log` (regular), `<tmp>/nginx-evil/secret.log`, `<tmp>/outside/shadow`.
struct World {
    tmp: Tmp,
    base: PathBuf,
}
impl World {
    fn new(tag: &str) -> Self {
        let tmp = Tmp::new(tag);
        let base = tmp.path().join("nginx");
        for d in ["nginx", "nginx-evil", "outside"] {
            fs::create_dir_all(tmp.path().join(d)).unwrap();
        }
        fs::write(base.join("access.log"), format!("{LINE}\n")).unwrap();
        fs::write(tmp.path().join("nginx-evil/secret.log"), "SECRET-EVIL\n").unwrap();
        fs::write(tmp.path().join("outside/shadow"), "root:SECRET:0:0\n").unwrap();
        Self { tmp, base }
    }
    fn config(&self) -> Config {
        Config::from_toml(&format!(
            "[sources.nginx]\nkind = \"logs\"\nparser = \"nginx_combined_request_time\"\nbase_dir = \"{}\"\nglob = \"*.log*\"\n",
            self.base.display()
        ))
        .unwrap()
    }
    /// Every refusal test runs against both mechanisms: the kernel one and the fallback.
    fn dirs(&self) -> Vec<(&'static str, SourceDir)> {
        let kernel = SourceDir::open(&self.config(), "nginx").unwrap();
        let fallback = SourceDir::open(&self.config(), "nginx")
            .unwrap()
            .force_userspace_fallback();
        assert_eq!(fallback.containment(), Containment::Userspace);
        vec![("default", kernel), ("userspace-fallback", fallback)]
    }
    fn scrub_check(&self, error: &Error) {
        let shown = format!("{error} {}", serde_json::to_string(error).unwrap());
        let root = self.tmp.path().to_string_lossy().into_owned();
        assert!(!shown.contains(&root), "absolute path leaked: {shown}");
        assert!(!shown.contains("SECRET"), "{shown}");
        let envelope = serde_json::to_value(error).unwrap();
        assert_eq!(envelope["details"]["source"], "nginx");
        assert!(envelope["details"].get("file").is_none());
    }
}

fn reason(error: &Error) -> PathRefusal {
    match error {
        Error::PathRefused { reason, .. } => *reason,
        other => panic!("expected a path refusal, got {other:?}"),
    }
}

fn refused(result: Result<astrolab::paths::OpenedFile, Error>) -> Error {
    match result {
        Ok(_) => panic!("the attack SUCCEEDED: a file was opened"),
        Err(error) => {
            assert_eq!(error.code(), "path_refused", "{error:?}");
            error
        }
    }
}

fn mkfifo(path: &Path) {
    rustix::fs::mknodat(
        rustix::fs::CWD,
        path,
        rustix::fs::FileType::Fifo,
        rustix::fs::Mode::from_bits_truncate(0o600),
        0,
    )
    .unwrap();
}

// ------------------------------------------------------------------------- path containment

#[test]
fn control_a_legitimate_file_opens() {
    let w = World::new("control");
    for (label, dir) in w.dirs() {
        assert_eq!(
            dir.list().unwrap(),
            vec!["access.log".to_string()],
            "{label}"
        );
        let opened = dir.open_file("access.log").unwrap();
        let mut text = String::new();
        opened.into_file().read_to_string(&mut text).unwrap();
        assert!(text.starts_with("192.0.2.10"), "{label}");
    }
}

#[test]
fn traversal_names_never_reach_the_filesystem() {
    let w = World::new("traversal");
    for (label, dir) in w.dirs() {
        for name in [
            "../../etc/passwd",
            "../outside/shadow",
            "../nginx-evil/secret.log",
            "/etc/passwd",
            "./access.log",
            "sub/../access.log",
            "access.log/",
            "..",
            ".",
            "",
            "access.log\0.png",
        ] {
            let error = refused(dir.open_file(name));
            assert_eq!(reason(&error), PathRefusal::NameInvalid, "{label} {name:?}");
            w.scrub_check(&error);
        }
        // A plain name that does not match the configured glob is refused as well.
        let error = refused(dir.open_file("shadow"));
        assert_eq!(reason(&error), PathRefusal::NotMatched);
    }
}

#[test]
fn symlink_inside_the_dir_pointing_outside_is_refused() {
    let w = World::new("symlink-out");
    symlink("../outside/shadow", w.base.join("leak.log")).unwrap();
    symlink("/etc/passwd", w.base.join("abs.log")).unwrap();
    for (label, dir) in w.dirs() {
        for name in ["leak.log", "abs.log"] {
            let error = refused(dir.open_file(name));
            assert_eq!(reason(&error), PathRefusal::OutsideBase, "{label} {name}");
            w.scrub_check(&error);
        }
    }
}

#[test]
fn sibling_directory_sharing_a_string_prefix_is_not_inside() {
    // `<tmp>/nginx-evil` starts with the string `<tmp>/nginx`. A naive `starts_with` on the
    // canonical path would accept the symlink target; a component-boundary check must not.
    let w = World::new("prefix");
    let target = w.tmp.path().join("nginx-evil/secret.log");
    assert!(
        target
            .to_string_lossy()
            .starts_with(&*w.base.to_string_lossy())
    );
    symlink(&target, w.base.join("evil.log")).unwrap();
    for (label, dir) in w.dirs() {
        let error = refused(dir.open_file("evil.log"));
        assert_eq!(reason(&error), PathRefusal::OutsideBase, "{label}");
    }
}

#[test]
fn symlink_pointing_back_inside_is_refused_too() {
    // Documented behaviour: symlinks are refused outright, so the result does not depend on
    // whether the kernel offers openat2.
    let w = World::new("symlink-in");
    symlink("access.log", w.base.join("current.log")).unwrap();
    for (label, dir) in w.dirs() {
        let error = refused(dir.open_file("current.log"));
        assert_eq!(reason(&error), PathRefusal::Symlink, "{label}");
    }
}

#[test]
fn symlink_swapped_between_check_and_open_is_caught() {
    for fallback in [false, true] {
        let w = World::new("swap-symlink");
        let dir = {
            let d = SourceDir::open(&w.config(), "nginx").unwrap();
            if fallback {
                d.force_userspace_fallback()
            } else {
                d
            }
        };
        let access = w.base.join("access.log");
        let outside = w.tmp.path().join("outside/shadow");
        let mut swapped = false;
        let result = dir.open_file_with_hook("access.log", &mut || {
            // Between the identity capture and the open: replace the regular file with a symlink
            // to a secret outside the directory.
            fs::remove_file(&access).unwrap();
            symlink(&outside, &access).unwrap();
            swapped = true;
        });
        assert!(swapped, "the race window was never exercised");
        let error = refused(result);
        assert!(
            matches!(
                reason(&error),
                PathRefusal::OutsideBase | PathRefusal::Symlink
            ),
            "{:?}",
            reason(&error)
        );
        w.scrub_check(&error);
    }
}

#[test]
fn regular_file_swapped_for_another_regular_file_is_an_identity_mismatch() {
    // A pure identity swap: the entry stays a regular file inside the directory, so only the
    // (device, inode) comparison against the pre-open capture can notice. A fresh stat of the
    // pathname would see the new file and agree with itself.
    for fallback in [false, true] {
        let w = World::new("swap-regular");
        let dir = {
            let d = SourceDir::open(&w.config(), "nginx").unwrap();
            if fallback {
                d.force_userspace_fallback()
            } else {
                d
            }
        };
        let access = w.base.join("access.log");
        let other = w.base.join("other.log");
        fs::write(&other, "ATTACKER-CONTROLLED\n").unwrap();
        let result = dir.open_file_with_hook("access.log", &mut || {
            fs::rename(&other, &access).unwrap(); // replaces access.log atomically
        });
        let error = refused(result);
        assert_eq!(
            reason(&error),
            PathRefusal::IdentityChanged,
            "fallback={fallback}"
        );
    }
}

#[test]
fn entry_swapped_for_a_fifo_after_the_check_does_not_block() {
    for fallback in [false, true] {
        let w = World::new("swap-fifo");
        let base = w.base.clone();
        let config = w.config();
        let (tx, rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let dir = {
                let d = SourceDir::open(&config, "nginx").unwrap();
                if fallback {
                    d.force_userspace_fallback()
                } else {
                    d
                }
            };
            let access = base.join("access.log");
            let outcome = dir.open_file_with_hook("access.log", &mut || {
                fs::remove_file(&access).unwrap();
                mkfifo(&access);
            });
            tx.send(outcome.map(|_| ())).unwrap();
        });
        let outcome = rx
            .recv_timeout(Duration::from_secs(10))
            .expect("opening a swapped-in FIFO BLOCKED");
        worker.join().unwrap();
        let error = refused(outcome.map(|()| unreachable!()));
        assert_eq!(
            reason(&error),
            PathRefusal::NotRegularFile,
            "fallback={fallback}"
        );
    }
}

#[test]
fn a_fifo_named_like_a_log_is_refused_not_opened() {
    for fallback in [false, true] {
        let w = World::new("fifo");
        mkfifo(&w.base.join("access.log.1"));
        let config = w.config();
        let (tx, rx) = std::sync::mpsc::channel();
        // A thread, so that a regression that blocks in open(2) fails this test on a timeout
        // instead of hanging the whole run.
        let worker = std::thread::spawn(move || {
            let dir = {
                let d = SourceDir::open(&config, "nginx").unwrap();
                if fallback {
                    d.force_userspace_fallback()
                } else {
                    d
                }
            };
            tx.send(dir.open_file("access.log.1").map(|_| ())).unwrap();
        });
        let outcome = rx
            .recv_timeout(Duration::from_secs(10))
            .expect("opening a FIFO BLOCKED");
        worker.join().unwrap();
        let error = refused(outcome.map(|()| unreachable!()));
        assert_eq!(
            reason(&error),
            PathRefusal::NotRegularFile,
            "fallback={fallback}"
        );
    }
}

#[test]
fn directories_and_unknown_sources_are_refused() {
    let w = World::new("misc");
    fs::create_dir(w.base.join("dir.log")).unwrap();
    for (label, dir) in w.dirs() {
        let error = refused(dir.open_file("dir.log"));
        assert_eq!(reason(&error), PathRefusal::NotRegularFile, "{label}");
    }
    let config = w.config();
    assert_eq!(
        SourceDir::open(&config, "nope").unwrap_err().code(),
        "source_unknown"
    );
    // A source that exists but is not a log source has no directory to resolve.
    let mut with_events = Config::default();
    with_events.sources.extend(config.sources.clone());
    assert_eq!(
        SourceDir::open(&with_events, "events").unwrap_err().code(),
        "source_unknown"
    );
    // A hostile source name is not even a valid identifier.
    assert_eq!(
        SourceDir::open(&config, "../../etc").unwrap_err().code(),
        "spec_invalid"
    );
}

#[test]
fn kernel_containment_is_actually_in_force_on_linux() {
    // Guards against the kernel path silently never being used (a probe or flag bug would make
    // every open fall back and nothing else here would notice).
    let w = World::new("kernel");
    let dir = SourceDir::open(&w.config(), "nginx").unwrap();
    let opened = dir.open_file("access.log").unwrap();
    assert_eq!(opened.containment(), dir.containment());
    let seccomp_filtered = fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find_map(|l| l.strip_prefix("Seccomp:").map(|v| v.trim() != "0"))
        })
        .unwrap_or(false);
    eprintln!(
        "containment mechanism here: {} (seccomp filter: {seccomp_filtered})",
        dir.containment()
    );
    if cfg!(target_os = "linux") && !seccomp_filtered {
        assert_eq!(
            dir.containment(),
            Containment::KernelBeneath,
            "openat2(RESOLVE_BENEATH|RESOLVE_NO_SYMLINKS) is not in use on an unfiltered Linux host"
        );
    }
}

// ------------------------------------------------------------------------------- the readers

fn nginx() -> NginxParser {
    NginxParser::new(Vec::new(), astrolab::config::EndpointFallback::Other).unwrap()
}

#[test]
fn a_record_over_max_record_bytes_is_skipped_not_buffered() {
    let w = World::new("oversize");
    // 4 MiB with no newline in the middle of the file, then a good line.
    let mut data = format!("{LINE}\n").into_bytes();
    data.extend(std::iter::repeat_n(b'x', 4 * 1024 * 1024));
    data.extend_from_slice(format!("\n{LINE}\n").as_bytes());
    fs::write(w.base.join("access.log"), &data).unwrap();
    let dir = SourceDir::open(&w.config(), "nginx").unwrap();
    let file = dir.open_file("access.log").unwrap().into_file();
    let source = Ident::new("nginx").unwrap();
    let mut rows = 0u64;
    let stats = parse_reader(&source, file, &nginx(), 1024, |_| rows += 1).unwrap();
    assert_eq!(
        (
            stats.rows_scanned,
            stats.skipped_lines,
            stats.oversize_lines
        ),
        (2, 1, 1)
    );
    assert_eq!(rows, 2);
}

#[test]
fn invalid_utf8_mid_file_skips_one_line_and_the_report_completes() {
    let w = World::new("utf8");
    let mut data = format!("{LINE}\n").into_bytes();
    data.extend_from_slice(b"192.0.2.99 - - [03/Dec/2026:10:00:00 +0000] \"GET /\xff\xfe HTTP/1.1\" 200 5 \"-\" \"ua\" 0.1\n");
    data.extend_from_slice(format!("{LINE}\n").as_bytes());
    fs::write(w.base.join("access.log"), &data).unwrap();
    let dir = SourceDir::open(&w.config(), "nginx").unwrap();
    let file = dir.open_file("access.log").unwrap().into_file();
    let source = Ident::new("nginx").unwrap();
    let stats = parse_reader(&source, file, &nginx(), 1 << 20, |_| {}).unwrap();
    assert_eq!((stats.rows_scanned, stats.skipped_lines), (2, 1));
    assert_eq!(stats.lines_read(), 3);
}

// ----------------------------------------------------------------------- ingest and redaction

fn events_config(tmp: &Path, extra: &str) -> Config {
    Config::from_toml(&format!(
        "[storage]\nroot = \"{}\"\n{extra}\n[sources.events]\nkind = \"events\"\n[sources.events.money.amount]\ncurrency = \"EGP\"\nscale = 2\n",
        tmp.join("storage").display()
    ))
    .unwrap()
}

fn event(name: &str, props: Value) -> IncomingEvent {
    IncomingEvent {
        event: name.into(),
        ts: Some("2026-12-04T09:30:17Z".into()),
        properties: props.as_object().cloned().unwrap_or_default(),
        ..IncomingEvent::default()
    }
}

fn clock() -> FixedClock {
    FixedClock::parse("2026-12-04T10:00:00Z").unwrap()
}

#[test]
fn track_with_ten_thousand_properties_truncates_and_warns_without_error() {
    let tmp = Tmp::new("ten-thousand");
    let config = events_config(tmp.path(), "");
    let redactor = Redactor::new(&config, "events", None).unwrap();
    let mut props = Map::new();
    for i in 0..10_000 {
        props.insert(format!("p{i:05}"), json!(i));
    }
    let incoming = IncomingEvent {
        properties: props,
        ..event("page_view", json!({}))
    };
    let prepared = redactor
        .prepare(incoming.clone(), &clock())
        .unwrap()
        .unwrap();
    assert_eq!(prepared.properties.len(), 64);
    assert_eq!(
        prepared.warnings.get(&WarningKind::TooManyProperties),
        Some(&9_936)
    );

    // Through the real write path: no error, one event on disk, within max_event_bytes.
    let ingestor =
        Ingestor::open(&config, "events", WriterId::new("w1").unwrap(), redactor).unwrap();
    let report = ingestor.ingest(vec![incoming], &clock()).unwrap();
    assert_eq!((report.accepted, report.rejected.len()), (1, 0));
    assert!(
        report
            .warnings
            .iter()
            .any(|w| w.contains("properties_over_max_dropped (9936)")),
        "{:?}",
        report.warnings
    );
    let file = tmp
        .path()
        .join("storage/events/raw/dt=2026-12-04/events-w1.ndjson");
    let stored = fs::read_to_string(file).unwrap();
    assert_eq!(stored.lines().count(), 1);
    assert!(stored.trim_end().len() <= 8192);
}

#[test]
fn a_property_named_like_a_reserved_column_is_rejected() {
    let tmp = Tmp::new("reserved");
    let config = events_config(tmp.path(), "");
    let redactor = Redactor::new(&config, "events", None).unwrap();
    for name in [
        "ts",
        "event",
        "user_id",
        "session_id",
        "anon_id",
        "ingest_seq",
        "writer_id",
    ] {
        let err = redactor
            .prepare(event("e", json!({ name: "shadow" })), &clock())
            .unwrap_err();
        assert_eq!(err.code(), "spec_invalid", "{name}");
        assert_eq!(
            serde_json::to_value(&err).unwrap()["details"]["reason"],
            "reserved_column_collision"
        );
    }
    // Hidden in a 10 000-property bag, it is still found before anything is truncated.
    let mut props = Map::new();
    for i in 0..10_000 {
        props.insert(format!("p{i:05}"), json!(i));
    }
    props.insert("event".into(), json!("shadow"));
    let incoming = IncomingEvent {
        properties: props,
        ..event("e", json!({}))
    };
    assert!(redactor.prepare(incoming, &clock()).is_err());
    // And a caller-supplied ingest_seq at the top level is refused by the shape check.
    let ingestor =
        Ingestor::open(&config, "events", WriterId::new("w1").unwrap(), redactor).unwrap();
    let report = ingestor
        .ingest_ndjson(
            br#"{"event":"e","ingest_seq":99}
{"event":"e","properties":{"user_id":"x"}}
{"event":"ok"}
"#
            .as_slice(),
            &clock(),
        )
        .unwrap();
    assert_eq!((report.accepted, report.rejected.len()), (1, 2));
    let stored = fs::read_to_string(
        tmp.path()
            .join("storage/events/raw")
            .read_dir()
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path()
            .join("events-w1.ndjson"),
    )
    .unwrap();
    assert!(
        !stored.contains("\"shadow\"") && !stored.contains("\"ingest_seq\":99"),
        "{stored}"
    );
}

#[test]
fn a_float_in_a_money_field_is_refused() {
    let tmp = Tmp::new("money");
    let config = events_config(tmp.path(), "");
    let redactor = Redactor::new(&config, "events", None).unwrap();
    for bad in [
        json!(450.5),
        json!("450"),
        json!(450.0),
        json!(true),
        json!([450]),
    ] {
        let err = redactor
            .prepare(event("order_paid", json!({ "amount": bad })), &clock())
            .unwrap_err();
        assert_eq!(err.code(), "money_must_be_minor_units", "{bad}");
        assert_eq!(
            serde_json::to_value(&err).unwrap()["details"]["field"],
            "amount"
        );
    }
    // The exact integer passes and is written verbatim, including above 2^53.
    let ingestor =
        Ingestor::open(&config, "events", WriterId::new("w1").unwrap(), redactor).unwrap();
    let report = ingestor
        .ingest(
            vec![
                event("order_paid", json!({"amount": 9_007_199_254_740_993_i64})),
                event("order_paid", json!({"amount": 450.5})),
            ],
            &clock(),
        )
        .unwrap();
    assert_eq!((report.accepted, report.rejected.len()), (1, 1));
    let stored = fs::read_to_string(
        tmp.path()
            .join("storage/events/raw/dt=2026-12-04/events-w1.ndjson"),
    )
    .unwrap();
    assert!(stored.contains("\"amount\":9007199254740993"), "{stored}");
    assert!(!stored.contains("450.5"));
}

#[test]
fn on_invalid_money_skip_record_and_null_are_honoured() {
    for (policy, accepted, skipped, nulled) in
        [("skip_record", 0u64, 1u64, false), ("null", 1, 0, true)]
    {
        let tmp = Tmp::new("money-policy");
        let config = Config::from_toml(&format!(
            "[storage]\nroot = \"{}\"\n[sources.events]\nkind = \"events\"\non_invalid_money = \"{policy}\"\n[sources.events.money.amount]\ncurrency = \"EGP\"\nscale = 2\n",
            tmp.path().join("storage").display()
        ))
        .unwrap();
        let redactor = Redactor::new(&config, "events", None).unwrap();
        let ingestor =
            Ingestor::open(&config, "events", WriterId::new("w1").unwrap(), redactor).unwrap();
        let report = ingestor
            .ingest(
                vec![event(
                    "order_paid",
                    json!({"amount": "450", "city": "Cairo"}),
                )],
                &clock(),
            )
            .unwrap();
        assert_eq!(
            (report.accepted, report.money_skipped),
            (accepted, skipped),
            "{policy}"
        );
        if nulled {
            let stored = fs::read_to_string(
                tmp.path()
                    .join("storage/events/raw/dt=2026-12-04/events-w1.ndjson"),
            )
            .unwrap();
            assert!(stored.contains("\"amount\":null"), "{stored}");
            assert!(report.warnings.iter().any(|w| w.contains("money_nulled")));
        }
    }
}

#[test]
fn an_hmac_key_shorter_than_32_bytes_is_refused_and_never_replaced_by_an_unkeyed_hash() {
    assert!(HashKey::from_bytes(&[1u8; 31]).is_err());
    assert!(HashKey::from_bytes(b"").is_err());
    assert!(HashKey::from_bytes(&[1u8; 32]).is_ok());
    assert!(HashKey::from_env_with("ASTROLAB_HASH_KEY", |_| Some("tooshort".into())).is_err());
    // `ip_strategy = hash` with no key is an error, not a bare hash.
    let tmp = Tmp::new("hmac");
    let config = events_config(tmp.path(), "[ingest.privacy]\nip_strategy = \"hash\"\n");
    assert_eq!(
        Redactor::new(&config, "events", None).unwrap_err().code(),
        "spec_invalid"
    );
    // The unset-and-hash path of `from_config` is the same error (variable name is unique here).
    let mut cfg = config.clone();
    cfg.ingest.privacy.hash_key_env = "ASTROLAB_TEST_KEY_THAT_IS_NOT_SET_9f3a".into();
    assert!(Redactor::from_config(&cfg, "events").is_err());
}
