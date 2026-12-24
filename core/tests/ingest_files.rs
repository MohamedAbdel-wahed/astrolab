//! The ingest write path: what a report counts, the writer id of a host, and modes under a umask
//! narrower than the documented ones.
#![cfg(unix)]
use astrolab::{
    clock::FixedClock,
    config::Config,
    ingest::{Ingestor, WriterId},
    redact::{IncomingEvent, Redactor},
};
use serde_json::json;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
};

struct Tmp(PathBuf);
impl Tmp {
    fn new(tag: &str) -> Self {
        let raw = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("ingest-files-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&raw);
        fs::create_dir_all(&raw).unwrap();
        Self(fs::canonicalize(raw).unwrap())
    }
}
impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn ingestor(tmp: &Path, max_record_bytes: u64) -> Ingestor {
    let mut config = Config::from_toml(&format!(
        "[storage]\nroot = \"{}\"\n[sources.events]\nkind = \"events\"\n",
        tmp.join("storage").display()
    ))
    .unwrap();
    config.limits.max_record_bytes = max_record_bytes;
    let redactor = Redactor::new(&config, "events", None).unwrap();
    Ingestor::open(&config, "events", WriterId::new("w").unwrap(), redactor).unwrap()
}

fn clock() -> FixedClock {
    FixedClock::parse("2026-12-04T10:00:00Z").unwrap()
}

#[test]
fn a_rejection_carries_the_line_number_of_the_input() {
    let tmp = Tmp::new("index");
    let input = format!(
        "{{\"event\":\"a\"}}\n{}\nnot json\n{{\"event\":\"a\",\"ts\":\"never\"}}\n",
        "z".repeat(5000)
    );
    let report = ingestor(&tmp.0, 2048)
        .ingest_ndjson(input.as_bytes(), &clock())
        .unwrap();
    let rejected: Vec<usize> = report.rejected.iter().map(|r| r.index).collect();
    assert_eq!(rejected, [3]);
    assert_eq!((report.accepted, report.skipped_lines), (1, 2));
}

#[test]
fn a_warning_adds_up_over_the_events_of_a_batch() {
    let tmp = Tmp::new("warnings");
    let event = || IncomingEvent {
        event: "a".into(),
        properties: json!({"bad name": 1}).as_object().unwrap().clone(),
        ..IncomingEvent::default()
    };
    let ingestor = ingestor(&tmp.0, 2048);
    let report = ingestor.ingest(vec![event(), event()], &clock()).unwrap();
    assert_eq!(report.warnings.len(), 1, "{:?}", report.warnings);
    assert!(report.warnings[0].ends_with("(2)"), "{:?}", report.warnings);
}

#[test]
fn an_event_that_fits_is_written_without_a_warning() {
    let tmp = Tmp::new("fits");
    let event = IncomingEvent {
        event: "a".into(),
        ..IncomingEvent::default()
    };
    let report = ingestor(&tmp.0, 2048)
        .ingest(vec![event], &clock())
        .unwrap();
    assert_eq!(report.warnings, Vec::<String>::new());
}

#[test]
fn the_host_writer_id_is_the_hostname_with_other_characters_replaced() {
    let Ok(hostname) = fs::read_to_string("/proc/sys/kernel/hostname") else {
        return;
    };
    let expected: String = hostname
        .trim()
        .chars()
        .map(|c| match c {
            'a'..='z' | 'A'..='Z' | '0'..='9' | '_' => c,
            _ => '-',
        })
        .take(64)
        .collect();
    assert_eq!(WriterId::for_host().as_str(), expected);
}

/// The umask belongs to the process, so this test runs itself again under `umask 077`.
#[test]
fn the_documented_modes_do_not_depend_on_the_umask() {
    const CHILD: &str = "ASTROLAB_NARROW_UMASK";
    if std::env::var_os(CHILD).is_none() {
        let output = Command::new("sh")
            .args(["-c", "umask 077 && exec \"$0\" \"$@\""])
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", "the_documented_modes_do_not_depend_on_the_umask"])
            .env(CHILD, "1")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{text}");
        assert!(text.contains("1 passed"), "{text}");
        return;
    }
    let tmp = Tmp::new("umask");
    let event = IncomingEvent {
        event: "a".into(),
        ts: Some("2026-12-04T09:30:17Z".into()),
        ..IncomingEvent::default()
    };
    ingestor(&tmp.0, 2048)
        .ingest(vec![event], &clock())
        .unwrap();
    let mode = |p: &str| {
        let path = tmp.0.join("storage").join(p);
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    };
    for dir in ["events", "events/raw/dt=2026-12-04", "events/writers"] {
        assert_eq!(mode(dir), 0o750, "{dir}");
    }
    assert_eq!(mode("events/raw/dt=2026-12-04/events-w.ndjson"), 0o640);
    assert_eq!(mode("events/writers/w.seq"), 0o640);
}
