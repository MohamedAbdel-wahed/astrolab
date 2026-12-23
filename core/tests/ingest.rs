//! The ingest write path: sequence numbers across restarts and processes, privacy before disk,
//! permissions, and refusal of planted symlinks.
#![cfg(unix)]
use astrolab::{
    clock::FixedClock,
    config::Config,
    ingest::{Ingestor, WriterId},
    parsers::{MoneyPolicy, ndjson::NdjsonParser, parse_reader},
    redact::{HashKey, IncomingEvent, Redactor},
    spec::Ident,
};
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
};

static COUNTER: AtomicU32 = AtomicU32::new(0);
struct Tmp(PathBuf);
impl Tmp {
    fn new(tag: &str) -> Self {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let raw = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("ingest-{tag}-{}-{n}", std::process::id()));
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

fn config(tmp: &Path, extra: &str) -> Config {
    Config::from_toml(&format!(
        "[storage]\nroot = \"{}\"\n{extra}\n[sources.events]\nkind = \"events\"\n[sources.events.money.amount]\ncurrency = \"EGP\"\nscale = 2\n",
        tmp.join("storage").display()
    ))
    .unwrap()
}
fn clock() -> FixedClock {
    FixedClock::parse("2026-12-04T10:00:00Z").unwrap()
}
fn ev(name: &str, props: Value) -> IncomingEvent {
    IncomingEvent {
        event: name.into(),
        ts: Some("2026-12-04T09:30:17Z".into()),
        properties: props.as_object().cloned().unwrap_or_default(),
        ..IncomingEvent::default()
    }
}
fn ingestor(config: &Config, writer: &str, key: Option<HashKey>) -> Ingestor {
    let redactor = Redactor::new(config, "events", key).unwrap();
    Ingestor::open(config, "events", WriterId::new(writer).unwrap(), redactor).unwrap()
}
fn raw_file(tmp: &Path, writer: &str) -> PathBuf {
    tmp.join(format!(
        "storage/events/raw/dt=2026-12-04/events-{writer}.ndjson"
    ))
}
fn read_events(path: &Path) -> Vec<astrolab::parsers::ndjson::EventRecord> {
    let mut out = Vec::new();
    let source = Ident::new("events").unwrap();
    let parser = NdjsonParser::new(MoneyPolicy::none());
    let stats = parse_reader(
        &source,
        fs::File::open(path).unwrap(),
        &parser,
        1 << 20,
        |r| out.push(r),
    )
    .unwrap();
    assert_eq!(stats.skipped_lines, 0, "every stored line must parse back");
    out
}
fn tree_text(root: &Path) -> String {
    let mut all = String::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(p) = stack.pop() {
        for entry in fs::read_dir(&p).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else {
                all.push_str(&String::from_utf8_lossy(&fs::read(&path).unwrap()));
            }
        }
    }
    all
}

#[test]
fn ingest_seq_is_monotonic_and_survives_a_restart() {
    let tmp = Tmp::new("restart");
    let cfg = config(tmp.path(), "");
    {
        let first = ingestor(&cfg, "web-1", None);
        let report = first
            .ingest(
                vec![ev("a", json!({})), ev("b", json!({})), ev("c", json!({}))],
                &clock(),
            )
            .unwrap();
        assert_eq!(report.seq_range, Some((1, 3)));
    } // the process "dies": nothing in memory survives
    let second = ingestor(&cfg, "web-1", None);
    let report = second
        .ingest(vec![ev("d", json!({})), ev("e", json!({}))], &clock())
        .unwrap();
    assert_eq!(report.seq_range, Some((4, 5)));
    let events = read_events(&raw_file(tmp.path(), "web-1"));
    let seqs: Vec<u64> = events.iter().map(|e| e.ingest_seq.unwrap()).collect();
    assert_eq!(seqs, vec![1, 2, 3, 4, 5]);
    assert!(
        events
            .iter()
            .all(|e| e.writer_id.as_deref() == Some("web-1"))
    );
    // A different writer is an independent sequence.
    let other = ingestor(&cfg, "web-2", None);
    assert_eq!(
        other
            .ingest(vec![ev("x", json!({}))], &clock())
            .unwrap()
            .seq_range,
        Some((1, 1))
    );
}

#[test]
fn concurrent_flushes_of_one_writer_never_repeat_a_sequence_number() {
    let tmp = Tmp::new("concurrent");
    let cfg = config(tmp.path(), "");
    std::thread::scope(|scope| {
        for t in 0..4 {
            let cfg = &cfg;
            scope.spawn(move || {
                // A fresh ingestor per thread, as separate CLI processes would have.
                let ing = ingestor(cfg, "web-1", None);
                for i in 0..25 {
                    ing.ingest(vec![ev("e", json!({"t": t, "i": i}))], &clock())
                        .unwrap();
                }
            });
        }
    });
    let mut seqs: Vec<u64> = read_events(&raw_file(tmp.path(), "web-1"))
        .iter()
        .map(|e| e.ingest_seq.unwrap())
        .collect();
    assert_eq!(seqs.len(), 100);
    // Appended in sequence order, because assignment and append share one lock...
    assert!(seqs.windows(2).all(|w| w[0] < w[1]), "{seqs:?}");
    seqs.sort_unstable();
    seqs.dedup();
    assert_eq!(seqs, (1..=100).collect::<Vec<_>>());
}

#[test]
fn a_corrupt_sequence_mark_fails_closed_and_writes_nothing() {
    let tmp = Tmp::new("corrupt");
    let cfg = config(tmp.path(), "");
    let ing = ingestor(&cfg, "web-1", None);
    ing.ingest(vec![ev("a", json!({}))], &clock()).unwrap();
    let mark = tmp.path().join("storage/events/writers/web-1.seq");
    assert_eq!(fs::read_to_string(&mark).unwrap(), "00000000000000000001\n");
    let before = fs::read(raw_file(tmp.path(), "web-1")).unwrap();
    for bad in ["garbage", "1\n", "0000000000000000000x\n", ""] {
        fs::write(&mark, bad).unwrap();
        let result = ing.ingest(vec![ev("b", json!({}))], &clock());
        if bad.is_empty() {
            // An empty file is a fresh mark (0); that is the documented "missing file" case.
            assert!(result.is_ok());
            fs::write(&mark, "00000000000000000001\n").unwrap();
            fs::write(raw_file(tmp.path(), "web-1"), &before).unwrap();
            continue;
        }
        let err = result.unwrap_err();
        assert_eq!(err.code(), "io_error", "{bad:?}");
        assert_eq!(
            fs::read(raw_file(tmp.path(), "web-1")).unwrap(),
            before,
            "{bad:?}"
        );
    }
}

#[test]
fn no_raw_pii_reaches_disk_under_any_strategy() {
    for (strategy, key) in [
        ("redact", None),
        ("truncate", None),
        ("hash", Some([7u8; 32])),
    ] {
        let tmp = Tmp::new("pii");
        let cfg = config(
            tmp.path(),
            &format!("[ingest.privacy]\nip_strategy = \"{strategy}\"\n"),
        );
        let ing = ingestor(
            &cfg,
            "w",
            key.as_ref().map(|k| HashKey::from_bytes(k).unwrap()),
        );
        let incoming = IncomingEvent {
            user_id: Some("jane.doe@example.com".into()),
            session_id: Some("sess-1".into()),
            ..ev(
                "signup",
                json!({
                    "ip": "203.0.113.77",
                    "client_ip": "2001:db8:abcd:1234:5678:9abc:def0:1234",
                    "peer": "198.51.100.23",
                    "contact": "write to bob.smith@corp.example or call +20 100 123 4567",
                    "nested": {"email": "carol@mail.example", "phone": "(415) 555-2671"},
                    "list": ["dave@x.example"],
                    "note": "plain text stays",
                }),
            )
        };
        let report = ing.ingest(vec![incoming], &clock()).unwrap();
        assert_eq!(
            (report.accepted, report.rejected.len()),
            (1, 0),
            "{strategy}"
        );
        let on_disk = tree_text(tmp.path());
        for raw in [
            "jane.doe@example.com",
            "203.0.113.77",
            "2001:db8:abcd:1234:5678:9abc:def0:1234",
            "198.51.100.23",
            "bob.smith@corp.example",
            "+20 100 123 4567",
            "carol@mail.example",
            "(415) 555-2671",
            "dave@x.example",
            "20 100 123 4567",
        ] {
            assert!(
                !on_disk.contains(raw),
                "{strategy}: raw value {raw:?} reached disk:\n{on_disk}"
            );
        }
        assert!(on_disk.contains("plain text stays"));
        assert!(
            report.warnings.iter().any(|w| w.contains("pii_redacted")),
            "{strategy}"
        );
        let stored: Value = serde_json::from_str(
            fs::read_to_string(raw_file(tmp.path(), "w"))
                .unwrap()
                .trim(),
        )
        .unwrap();
        match strategy {
            "redact" => assert!(stored.get("ip").is_none() && stored.get("client_ip").is_none()),
            "truncate" => {
                assert_eq!(stored["ip"], "203.0.113.0");
                assert_eq!(stored["client_ip"], "2001:db8:abcd::");
                assert_eq!(stored["peer"], "198.51.100.0");
                // No key: the identity that was an email becomes null, not a shared placeholder.
                assert!(stored.get("user_id").is_none());
            }
            _ => {
                assert_eq!(stored["ip"].as_str().unwrap().len(), 64); // full HMAC-SHA256, hex
                assert_ne!(stored["ip"], stored["client_ip"]);
                assert!(stored["user_id"].as_str().unwrap().starts_with("h:"));
            }
        }
    }
}

#[test]
fn hashed_identity_is_stable_across_events_and_keyed() {
    let tmp = Tmp::new("stable");
    let cfg = config(tmp.path(), "[ingest.privacy]\nip_strategy = \"hash\"\n");
    let k1 = HashKey::from_bytes(&[1u8; 32]).unwrap();
    let ing = ingestor(&cfg, "w", Some(k1));
    let mk = |ip: &str| IncomingEvent {
        user_id: Some("a@b.example".into()),
        ..ev("e", json!({"ip": ip}))
    };
    ing.ingest(
        vec![mk("203.0.113.5"), mk("203.0.113.5"), mk("203.0.113.6")],
        &clock(),
    )
    .unwrap();
    let evs = read_events(&raw_file(tmp.path(), "w"));
    assert_eq!(evs[0].user_id, evs[1].user_id);
    assert_eq!(evs[0].props["ip"], evs[1].props["ip"]);
    assert_ne!(evs[0].props["ip"], evs[2].props["ip"]);
    // A different key gives different tokens: it is HMAC, not a bare hash.
    let tmp2 = Tmp::new("stable2");
    let cfg2 = config(tmp2.path(), "[ingest.privacy]\nip_strategy = \"hash\"\n");
    let ing2 = ingestor(&cfg2, "w", Some(HashKey::from_bytes(&[2u8; 32]).unwrap()));
    ing2.ingest(vec![mk("203.0.113.5")], &clock()).unwrap();
    let other = read_events(&raw_file(tmp2.path(), "w"));
    assert_ne!(evs[0].props["ip"], other[0].props["ip"]);
}

#[test]
fn allowlist_drops_are_counted_not_silent() {
    let tmp = Tmp::new("allow");
    let cfg = config(tmp.path(), "");
    let redactor = Redactor::new(&cfg, "events", None)
        .unwrap()
        .with_property_allowlist(
            Ident::new("order_paid").unwrap(),
            &[
                Ident::new("city").unwrap(),
                Ident::new("billing.country").unwrap(),
            ],
        );
    let ing = Ingestor::open(&cfg, "events", WriterId::new("w").unwrap(), redactor).unwrap();
    let report = ing
        .ingest(
            vec![ev("order_paid", json!({"city":"Cairo","card":"4111","billing":{"country":"EG","card":{"number":"4111"}}})),
                 ev("other", json!({"anything":"goes"}))],
            &clock(),
        )
        .unwrap();
    let stored = fs::read_to_string(raw_file(tmp.path(), "w")).unwrap();
    assert!(
        stored.contains("Cairo")
            && stored.contains("\"country\":\"EG\"")
            && stored.contains("goes")
    );
    assert!(!stored.contains("4111"), "{stored}");
    assert!(
        report
            .warnings
            .iter()
            .any(|w| w.contains("order_paid") && w.contains("properties_not_allowlisted (2)")),
        "{:?}",
        report.warnings
    );
}

#[test]
fn size_limits_truncate_and_warn() {
    let tmp = Tmp::new("sizes");
    let cfg = config(
        tmp.path(),
        "[ingest]\nmax_value_bytes = 32\nmax_event_bytes = 600\nmax_properties = 5\n",
    );
    let ing = ingestor(&cfg, "w", None);
    let report = ing
        .ingest(
            vec![ev(
                "e",
                json!({
                    "long": "é".repeat(500),
                    "big": vec!["x"; 100],
                    "a1": "x".repeat(32), "a2": "x".repeat(32), "a3": "x".repeat(32),
                    "a4": "x".repeat(32), "a5": "x".repeat(32),
                }),
            )],
            &clock(),
        )
        .unwrap();
    assert_eq!((report.accepted, report.rejected.len()), (1, 0));
    let line = fs::read_to_string(raw_file(tmp.path(), "w")).unwrap();
    assert!(line.trim_end().len() <= 600, "{}", line.len());
    let v: Value = serde_json::from_str(line.trim()).unwrap();
    // Truncation lands on a character boundary: the stored string is still valid UTF-8.
    if let Some(s) = v.get("long").and_then(Value::as_str) {
        assert!(s.len() <= 32 && s.chars().all(|c| c == 'é'));
    }
    assert!(
        v.get("big").is_none(),
        "a container over max_value_bytes is dropped"
    );
    let joined = report.warnings.join("|");
    assert!(
        joined.contains("values_truncated") || joined.contains("properties_over_max_dropped"),
        "{joined}"
    );
}

#[test]
fn missing_ts_comes_from_the_injected_clock() {
    let tmp = Tmp::new("clock");
    let cfg = config(tmp.path(), "");
    let ing = ingestor(&cfg, "w", None);
    let mut e = ev("e", json!({}));
    e.ts = None;
    ing.ingest(vec![e], &clock()).unwrap();
    let evs = read_events(&raw_file(tmp.path(), "w"));
    assert_eq!(evs[0].ts.to_string(), "2026-12-04T10:00:00Z");
}

#[test]
fn files_and_directories_get_the_documented_modes() {
    let tmp = Tmp::new("modes");
    let cfg = config(tmp.path(), "");
    let ing = ingestor(&cfg, "w", None);
    ing.ingest(vec![ev("e", json!({}))], &clock()).unwrap();
    let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
    let root = tmp.path().join("storage");
    for dir in [
        "events",
        "events/raw",
        "events/raw/dt=2026-12-04",
        "events/writers",
    ] {
        assert_eq!(mode(&root.join(dir)), 0o750, "{dir}");
    }
    assert_eq!(mode(&raw_file(tmp.path(), "w")), 0o640);
    assert_eq!(mode(&root.join("events/writers/w.seq")), 0o640);
}

#[test]
fn a_torn_final_line_does_not_swallow_the_next_event() {
    let tmp = Tmp::new("torn");
    let cfg = config(tmp.path(), "");
    let ing = ingestor(&cfg, "w", None);
    ing.ingest(vec![ev("a", json!({}))], &clock()).unwrap();
    let path = raw_file(tmp.path(), "w");
    let mut text = fs::read(&path).unwrap();
    text.extend_from_slice(br#"{"ts":"2026-12-04T09:30:17Z","event":"torn","#); // power cut mid-write
    fs::write(&path, &text).unwrap();
    ing.ingest(vec![ev("b", json!({}))], &clock()).unwrap();
    let source = Ident::new("events").unwrap();
    let mut names = Vec::new();
    let stats = parse_reader(
        &source,
        fs::File::open(&path).unwrap(),
        &NdjsonParser::new(MoneyPolicy::none()),
        1 << 20,
        |r| names.push(r.event),
    )
    .unwrap();
    assert_eq!(names, vec!["a", "b"]);
    assert_eq!(
        stats.skipped_lines, 1,
        "the torn fragment is skipped and counted"
    );
}

#[test]
fn a_symlink_planted_at_the_data_file_is_not_followed() {
    let tmp = Tmp::new("plant");
    let cfg = config(tmp.path(), "");
    let ing = ingestor(&cfg, "w", None);
    ing.ingest(vec![ev("a", json!({}))], &clock()).unwrap();
    let victim = tmp.path().join("victim.txt");
    fs::write(&victim, "UNTOUCHED\n").unwrap();
    let path = raw_file(tmp.path(), "w");
    fs::remove_file(&path).unwrap();
    symlink(&victim, &path).unwrap();
    let err = ing.ingest(vec![ev("b", json!({}))], &clock()).unwrap_err();
    assert_eq!(err.code(), "io_error");
    assert_eq!(fs::read_to_string(&victim).unwrap(), "UNTOUCHED\n");
}

#[test]
fn ndjson_stdin_path_counts_garbage_and_oversize_without_buffering() {
    let tmp = Tmp::new("stdin");
    let mut cfg = config(tmp.path(), "");
    cfg.limits.max_record_bytes = 2048;
    let ing = ingestor(&cfg, "w", None);
    let mut input = Vec::new();
    input.extend_from_slice(br#"{"event":"ok","ts":"2026-12-04T09:30:17Z"}"#);
    input.extend_from_slice(b"\nnot json\n[1,2]\n\xff\xfe\n");
    input.extend_from_slice(&vec![b'z'; 3_000_000]);
    input.extend_from_slice(b"\n{\"event\":\"also_ok\",\"ts\":\"2026-12-04T09:30:18Z\"}\n");
    let report = ing.ingest_ndjson(input.as_slice(), &clock()).unwrap();
    assert_eq!(report.accepted, 2);
    assert_eq!(report.skipped_lines, 4);
    assert!(report.rejected.is_empty());
}

#[test]
fn an_email_straddling_the_truncation_point_is_not_left_half_exposed() {
    // Redaction runs before truncation. Truncating first would cut this to
    // "aaaaaaaaaaaaaaaaaaaaaaaa.smith@exa" and store a recognisable local part.
    let tmp = Tmp::new("straddle");
    let cfg = config(tmp.path(), "[ingest]\nmax_value_bytes = 40\n");
    let ing = ingestor(&cfg, "w", None);
    let value = format!("{} j.smith@example.com tail", "a".repeat(25));
    ing.ingest(vec![ev("e", json!({ "note": value }))], &clock())
        .unwrap();
    let on_disk = tree_text(tmp.path());
    assert!(!on_disk.contains("smith"), "{on_disk}");
    assert!(!on_disk.contains("@exa"), "{on_disk}");
}

/// The whole stored line, byte for byte: what each strategy leaves of private data, and where
/// `max_event_bytes` starts to cut.
#[test]
fn the_stored_line_is_exactly_what_the_privacy_and_size_settings_leave() {
    let key = [3u8; 32];
    let mac = |text: &str| HashKey::from_bytes(&key).unwrap().hex(text.as_bytes(), 16);
    let ip_mac = HashKey::from_bytes(&key).unwrap().hex(b"203.0.113.77", 32);
    let incoming = || IncomingEvent {
        user_id: Some("jane@example.com".into()),
        session_id: Some("s-1".into()),
        ..ev(
            "signup",
            json!({"ip": "203.0.113.77",
                   "nested": {"to": "jane@example.com", "tel": "+20 100 123 4567"}}),
        )
    };
    let line = |strategy: &str, keyed: bool| {
        let tmp = Tmp::new("line");
        let cfg = config(
            tmp.path(),
            &format!("[ingest.privacy]\nip_strategy = \"{strategy}\"\n"),
        );
        let key = keyed.then(|| HashKey::from_bytes(&key).unwrap());
        ingestor(&cfg, "w", key)
            .ingest(vec![incoming()], &clock())
            .unwrap();
        fs::read_to_string(raw_file(tmp.path(), "w")).unwrap()
    };
    let stored = |mut extra: Value| {
        let base = json!({"ts": "2026-12-04T09:30:17Z", "event": "signup", "session_id": "s-1",
                          "writer_id": "w", "ingest_seq": 1});
        extra
            .as_object_mut()
            .unwrap()
            .extend(base.as_object().unwrap().clone());
        format!("{extra}\n")
    };
    let hidden = json!({"to": "[email]", "tel": "[phone]"});
    assert_eq!(line("redact", false), stored(json!({"nested": hidden})));
    assert_eq!(
        line("truncate", false),
        stored(json!({"ip": "203.0.113.0", "nested": hidden}))
    );
    assert_eq!(
        line("hash", true),
        stored(json!({
            "ip": ip_mac,
            "user_id": format!("h:{}", mac("jane@example.com")),
            "nested": {"to": format!("[email:{}]", mac("jane@example.com")),
                       "tel": format!("[phone:{}]", mac("+201001234567"))},
        }))
    );

    // Around the limit: a property is there in full or not at all, and no line is too long.
    let mut kept = Vec::new();
    for max in 512..=560 {
        let tmp = Tmp::new("limit");
        let cfg = config(tmp.path(), &format!("[ingest]\nmax_event_bytes = {max}\n"));
        let props = json!({"a": "x".repeat(200), "b": "y".repeat(100)});
        ingestor(&cfg, "w", None)
            .ingest(vec![ev("e", props)], &clock())
            .unwrap();
        let text = fs::read_to_string(raw_file(tmp.path(), "w")).unwrap();
        assert!(text.trim_end().len() <= max, "{max}: {}", text.len());
        let stored: Value = serde_json::from_str(text.trim_end()).unwrap();
        assert_eq!(stored["a"], "x".repeat(200));
        kept.push((max, stored.get("b").is_some()));
    }
    // 104, 1 for `e`, 209 for `a`, 109 for `b` and 128 reserved: `b` needs 551.
    let expected: Vec<_> = (512..=560).map(|max| (max, max >= 551)).collect();
    assert_eq!(kept, expected);
}
