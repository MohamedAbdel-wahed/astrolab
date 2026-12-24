//! What a funnel and a retention charge to `max_memory_mb`, by what they have to hold: at least
//! the bytes of the data they keep, and not many times that.
use astrolab::{clock::FixedClock, config::Config, exec, paths::SourceDir, plan, spec};
use serde_json::{Value, json};
use std::{fmt::Write as _, fs, path::PathBuf};

/// An events store of one raw file.
struct Store(PathBuf);
impl Store {
    fn new(tag: &str, lines: &str) -> Self {
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("analysis-memory-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let day = root.join("events/raw/dt=2026-01-01");
        fs::create_dir_all(&day).unwrap();
        fs::write(day.join("events-a.ndjson"), lines).unwrap();
        Self(root)
    }
    /// Runs `query` once and returns the rows and the most that was charged.
    fn measure(&self, query: Value) -> (Value, u64) {
        let wire = json!({"spec_version":"1.0","source":{"kind":"events"},
            "time":{"from":"2026-01-01T00:00:00Z","to":"2026-01-03T00:00:00Z"},"query":query});
        let spec = spec::from_slice(wire.to_string().as_bytes()).unwrap();
        let mut config = Config::default();
        config.storage.root = self.0.to_str().unwrap().to_owned();
        config.limits.timeout_ms = 600_000;
        let clock = FixedClock::parse("2026-01-05T00:00:00Z").unwrap();
        let mut plan = plan::build(&spec, &config, &clock).unwrap();
        // One thread, so that nothing is charged for reading ahead.
        plan.set_scan(1, 1 << 16);
        let (result, charged) = exec::execute_measured(&plan).unwrap();
        (
            serde_json::to_value(result).unwrap()["rows"].take(),
            charged,
        )
    }
}
impl Drop for Store {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn line(text: &mut String, seq: usize, event: &str, user: &str) {
    writeln!(
        text,
        r#"{{"ts":"2026-01-01T00:00:00Z","event":"{event}","user_id":"{user}","writer_id":"a","ingest_seq":{seq}}}"#
    )
    .unwrap();
}

fn funnel() -> Value {
    json!({"kind":"funnel","identity":"user_id","within_seconds":60,
           "steps":[{"event":"a"},{"event":"b"}]})
}

/// More identities than the 64 lists of events times 64, each a kilobyte long.
const IDENTITIES: usize = 4200;

fn long_identities(tag: &str, event: &str) -> Store {
    let mut text = String::new();
    for i in 0..IDENTITIES {
        line(&mut text, i, event, &format!("{i:01000}"));
    }
    Store::new(tag, &text)
}

#[test]
fn a_funnel_is_charged_for_every_event_it_holds_and_not_for_the_lists_it_outgrew() {
    // One identity, so one list holds every event, 32 bytes each.
    const EVENTS: u64 = 78_000;
    let mut text = String::new();
    for i in 0..EVENTS {
        line(&mut text, i as usize, "a", "u");
    }
    let (rows, charged) = Store::new("events", &text).measure(funnel());
    assert_eq!(rows[0]["identities"], 1);
    assert!(
        (EVENTS * 32..EVENTS * 96).contains(&charged),
        "charged {charged}"
    );
}

#[test]
fn a_funnel_is_charged_for_the_identities_it_names() {
    let (rows, charged) = long_identities("funnel", "a").measure(funnel());
    assert_eq!(rows[0]["identities"], IDENTITIES);
    let held = IDENTITIES as u64 * 1000;
    assert!((held..3 * held).contains(&charged), "charged {charged}");
}

#[test]
fn a_retention_is_charged_for_the_identities_it_names_and_keeps_as_members() {
    let query = json!({"kind":"retention","cohort_event":"signup","identity":"user_id",
                       "cohort_bucket":"day","offsets":[0]});
    let (rows, charged) = long_identities("retention", "signup").measure(query);
    assert_eq!(rows[0]["cohort_size"], IDENTITIES);
    // The name of each is held twice: once to number it, once as a member of its cohort.
    let held = IDENTITIES as u64 * 2000;
    assert!((held..3 * held).contains(&charged), "charged {charged}");
}

#[test]
fn a_funnel_is_charged_for_the_writers_it_orders_by() {
    const WRITERS: u64 = 2000;
    let mut text = String::new();
    for i in 0..WRITERS {
        writeln!(
            text,
            r#"{{"ts":"2026-01-01T00:00:00Z","event":"a","user_id":"u","writer_id":"{i:0300}","ingest_seq":{i}}}"#
        )
        .unwrap();
    }
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("analysis-memory-writers-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("events.ndjson"), text).unwrap();
    let wire = json!({"spec_version":"1.0","source":{"kind":"events"},
        "time":{"from":"2026-01-01T00:00:00Z","to":"2026-01-03T00:00:00Z"},"query":funnel()});
    let spec = spec::from_slice(wire.to_string().as_bytes()).unwrap();
    let source = SourceDir::open_dir(spec::Ident::new("events").unwrap(), &dir, "events.ndjson");
    let mut plan = plan::build_with_input(
        &spec,
        &Config::default(),
        &FixedClock::parse("2026-01-05T00:00:00Z").unwrap(),
        plan::Input::Flat(source.unwrap()),
    )
    .unwrap();
    plan.set_scan(1, 1 << 16);
    let (_, charged) = exec::execute_measured(&plan).unwrap();
    fs::remove_dir_all(&dir).unwrap();
    let held = WRITERS * 300;
    assert!((held..4 * held).contains(&charged), "charged {charged}");
}

#[test]
fn a_funnel_is_charged_no_group_for_an_event_that_starts_none() {
    // A kilobyte of dimension each, on a later step and on a first step at the window's end.
    let mut text = String::new();
    for i in 0..IDENTITIES {
        for (event, ts) in [("b", "2026-01-01T00:00:00Z"), ("a", "2026-01-03T00:00:00Z")] {
            writeln!(
                text,
                r#"{{"ts":"{ts}","event":"{event}","user_id":"u","city":"{event}{i:01000}","writer_id":"a","ingest_seq":{i}}}"#
            )
            .unwrap();
        }
    }
    let mut query = funnel();
    query["group_by"] = json!([{"field":"city"}]);
    let (rows, charged) = Store::new("groups", &text).measure(query);
    assert_eq!(rows, json!([]));
    let cities = IDENTITIES as u64 * 1000;
    assert!(charged < cities, "charged {charged}");
}
