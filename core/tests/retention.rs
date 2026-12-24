//! Retention over the configured store: the first-seen index, the raw tails and compaction.
#![cfg(unix)]
use astrolab::{
    clock::FixedClock,
    compact::{
        manifest::Manifest,
        run::{self, BATCH_BYTES, MAX_PART_ROWS, Step},
    },
    config::{Config, OnInvalidMoney, SourceConfig},
    error::Error,
    exec,
    limits::CancellationToken,
    plan, spec,
    spec::Ident,
};
use proptest::prelude::*;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    io::Write,
    path::PathBuf,
    sync::atomic::{AtomicU32, Ordering},
};

static NEXT: AtomicU32 = AtomicU32::new(0);
/// All days are in January 2026; queries run long after, so nothing is censored.
const NOW: &str = "2026-03-01T00:00:00Z";

struct Store {
    dir: PathBuf,
    config: Config,
    seq: u64,
}
impl Store {
    fn new() -> Self {
        let n = NEXT.fetch_add(1, Ordering::SeqCst);
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("retention-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let dir = fs::canonicalize(dir).unwrap();
        let config = Config::from_toml(&format!(
            "[storage]\nroot = \"{}\"\n[sources.events]\nkind = \"events\"\n\
             [sources.events.money.amount]\ncurrency = \"EGP\"\nscale = 2\n",
            dir.display()
        ))
        .unwrap();
        Self {
            dir,
            config,
            seq: 0,
        }
    }
    /// Appends events to `writer`'s raw files, each in the day of its `ts`.
    fn write(&mut self, writer: &str, events: &[Value]) {
        let mut days = BTreeMap::<String, String>::new();
        for event in events {
            let mut event = event.clone();
            self.seq += 1;
            event["writer_id"] = json!(writer);
            event["ingest_seq"] = json!(self.seq);
            let dt = event["ts"].as_str().unwrap()[..10].to_owned();
            let text = days.entry(dt).or_default();
            text.push_str(&event.to_string());
            text.push('\n');
        }
        for (dt, text) in days {
            let dir = self.dir.join(format!("events/raw/dt={dt}"));
            fs::create_dir_all(&dir).unwrap();
            fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(dir.join(format!("events-{writer}.ndjson")))
                .unwrap()
                .write_all(text.as_bytes())
                .unwrap();
        }
    }
    fn compact(&self) {
        self.compact_bounded(MAX_PART_ROWS, BATCH_BYTES);
    }
    fn compact_bounded(&self, part_rows: usize, batch_bytes: u64) {
        run::run_with_bounds(
            &self.config,
            &CancellationToken::default(),
            part_rows,
            batch_bytes,
            &mut |_| Ok(()),
        )
        .unwrap();
    }
    fn result(&self, query: &Value) -> Result<Value, Error> {
        let spec = spec::from_slice(&serde_json::to_vec(query).unwrap()).unwrap();
        let clock = FixedClock::parse(NOW).unwrap();
        let plan = plan::build(&spec, &self.config, &clock)?;
        let result = exec::execute(&plan, CancellationToken::default(), None)?;
        Ok(serde_json::to_value(result).unwrap())
    }
    fn rows(&self, query: &Value) -> Value {
        self.result(query).unwrap()["rows"].clone()
    }
    fn index_files(&self) -> BTreeSet<String> {
        match fs::read_dir(self.dir.join("indexes")) {
            Ok(dir) => dir
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect(),
            Err(_) => BTreeSet::new(),
        }
    }
    fn listed_index(&self) -> String {
        Manifest::load(&self.dir).unwrap().first_seen.unwrap().name
    }
}
impl Drop for Store {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn ts(day: u32, hour: u32) -> String {
    format!("2026-01-{day:02}T{hour:02}:00:00Z")
}
fn event(day: u32, hour: u32, name: &str, user: &str) -> Value {
    json!({"ts": ts(day, hour), "event": name, "user_id": user})
}
/// Daily cohorts of `signup` from the 3rd up to the 7th, returns counted on days 0 and 1.
fn query(identity: &str) -> Value {
    json!({
        "spec_version": "1.0",
        "source": {"kind": "events"},
        "time": {"from": ts(3, 0), "to": ts(7, 0)},
        "query": {"kind": "retention", "cohort_event": "signup", "return_event": "return",
                  "identity": identity, "cohort_bucket": "day", "offsets": [0, 1]},
    })
}
fn row(day: u32, offset: u64, size: u64, returned: u64) -> Value {
    json!({"cohort": ts(day, 0), "offset": offset, "cohort_size": size, "returned": returned,
           "rate": returned as f64 / size as f64, "censored": false})
}
/// The cohort of the 3rd holds `size` identities, `returned` of them back the next day.
fn cohort(size: u64, returned: u64) -> Value {
    json!([row(3, 0, size, 0), row(3, 1, size, returned)])
}

/// `new` and `two` sign up on the 3rd; `old` signed up on the 1st and does so again.
fn fixture() -> Store {
    let mut store = Store::new();
    store.write("a", &[event(1, 9, "signup", "old")]);
    store.write(
        "a",
        &[
            event(3, 10, "signup", "new"),
            event(3, 11, "signup", "old"),
            event(4, 8, "return", "new"),
        ],
    );
    store.write("b", &[event(3, 12, "signup", "two")]);
    store
}

#[test]
fn retention_needs_no_compaction() {
    assert_eq!(fixture().rows(&query("user_id")), cohort(2, 1));
}

/// `time.to` ends the cohorts, not the days they are followed for.
#[test]
fn returns_after_the_window_are_read_to_the_end_of_the_last_offset_day() {
    let mut store = Store::new();
    store.write(
        "a",
        &[
            event(6, 9, "signup", "u"),
            // 23:30 on the 8th in Cairo, the last day asked about.
            json!({"ts": "2026-01-08T21:30:00Z", "event": "return", "user_id": "u"}),
        ],
    );
    let mut query = query("user_id");
    query["query"]["offsets"] = json!([2]);
    query["time"]["timezone"] = json!("Africa/Cairo");
    let result = store.result(&query).unwrap();
    assert_eq!(result["rows"][0]["returned"], 1, "{result}");
    assert_eq!(
        result["meta"]["effective_window"]["to"],
        "2026-01-09T22:00:00Z"
    );
}

/// One group per cohort and offset: the fixture's one cohort and two offsets make two.
#[test]
fn a_retention_is_refused_past_the_group_limit_and_allowed_at_it() {
    let store = fixture();
    let mut query = query("user_id");
    query["limits"] = json!({"max_group_cardinality": 2});
    assert_eq!(store.rows(&query), cohort(2, 1));
    query["limits"] = json!({"max_group_cardinality": 1});
    let error = store.result(&query).unwrap_err();
    assert_eq!(error.code(), "limit_exceeded", "{error:?}");
}

#[test]
fn an_empty_store_has_no_cohorts() {
    assert_eq!(Store::new().rows(&query("user_id")), json!([]));
}

#[test]
fn compaction_tails_and_late_events_leave_the_answer_right() {
    let mut store = fixture();
    let query = query("user_id");
    let raw = store.result(&query).unwrap();
    store.compact();
    let compacted = store.result(&query).unwrap();
    for key in [
        "rows_scanned",
        "skipped_lines",
        "partitions_scanned",
        "warnings",
    ] {
        assert_eq!(compacted["meta"][key], raw["meta"][key], "{key}");
    }
    assert_eq!(compacted["rows"], cohort(2, 1));

    // A tail: a new member, on another writer.
    store.write(
        "c",
        &[
            event(3, 13, "signup", "three"),
            event(4, 9, "return", "two"),
        ],
    );
    assert_eq!(store.rows(&query), cohort(3, 2));
    // Late, and earlier than what the index holds: `new` was seen on the 2nd.
    store.write("b", &[event(2, 23, "signup", "new")]);
    assert_eq!(store.rows(&query), cohort(2, 1));
    store.compact();
    assert_eq!(store.rows(&query), cohort(2, 1));
    // Days after the window hold nothing that could matter.
    store.write("a", &[event(20, 0, "signup", "three")]);
    assert_eq!(store.rows(&query), cohort(2, 1));
}

#[test]
fn a_cohort_event_the_filter_or_the_money_policy_drops_still_counts_as_the_first() {
    for policy in [OnInvalidMoney::Error, OnInvalidMoney::SkipRecord] {
        let mut store = Store::new();
        let mut filtered = event(1, 9, "signup", "filtered");
        filtered["plan"] = json!("free");
        let mut broke = event(1, 9, "signup", "broke");
        broke["amount"] = json!("not money");
        store.write("a", &[filtered, broke]);
        let later: Vec<Value> = ["filtered", "broke", "new"]
            .map(|user| {
                let mut e = event(3, 10, "signup", user);
                e["plan"] = json!("paid");
                e
            })
            .into();
        store.write("a", &later);
        match store
            .config
            .sources
            .get_mut(&Ident::new("events").unwrap())
            .unwrap()
        {
            SourceConfig::Events {
                on_invalid_money, ..
            } => *on_invalid_money = policy,
            _ => unreachable!(),
        }
        let mut filtering = query("user_id");
        filtering["query"]["filter"] = json!({"field": "plan", "op": "eq", "value": "paid"});
        // The filter keeps the scanned window away from the invalid amount.
        assert_eq!(store.rows(&filtering), cohort(1, 0), "{policy:?}");
        store.compact();
        assert_eq!(store.rows(&filtering), cohort(1, 0), "{policy:?}");
    }
}

#[test]
fn every_identity_field_and_a_property_have_first_occurrences() {
    for identity in ["user_id", "session_id", "anon_id", "account"] {
        let mut store = Store::new();
        let named = |day, hour, name: &str, id: &str| {
            let mut e = json!({"ts": ts(day, hour), "event": name});
            e[identity] = json!(id);
            e
        };
        store.write("a", &[named(1, 9, "signup", "old")]);
        store.compact();
        store.write(
            "a",
            &[
                named(3, 10, "signup", "old"),
                named(3, 10, "signup", "new"),
                named(4, 10, "return", "new"),
            ],
        );
        assert_eq!(store.rows(&query(identity)), cohort(1, 1), "{identity}");
        store.compact();
        assert_eq!(store.rows(&query(identity)), cohort(1, 1), "{identity}");
    }
}

#[test]
fn a_damaged_or_missing_index_is_an_error() {
    let store = fixture();
    store.compact();
    let query = query("user_id");
    assert_eq!(store.rows(&query), cohort(2, 1), "control");
    let path = store.dir.join("indexes").join(store.listed_index());
    let good = fs::read(&path).unwrap();
    let mut bad = good.clone();
    bad[good.len() / 3] ^= 1;
    fs::write(&path, &bad).unwrap();
    assert_eq!(store.result(&query).unwrap_err().code(), "io_error");
    fs::remove_file(&path).unwrap();
    assert_eq!(store.result(&query).unwrap_err().code(), "io_error");
}

/// Identities in two days' files of two writers, some of them seen before the window.
fn crash_fixture() -> Store {
    let mut store = Store::new();
    store.write(
        "a",
        &[event(1, 9, "signup", "old"), event(2, 9, "signup", "older")],
    );
    store.compact();
    for (writer, users) in [("a", ["old", "u1", "u2"]), ("b", ["older", "u3", "u4"])] {
        let events: Vec<Value> = users.map(|u| event(3, 10, "signup", u)).into();
        store.write(writer, &events);
        store.write(writer, &[event(4, 10, "return", users[1])]);
    }
    store
}

#[test]
fn a_failure_at_every_step_leaves_the_index_and_the_parts_consistent() {
    let query = query("user_id");
    let expected = cohort(4, 2);
    assert_eq!(crash_fixture().rows(&query), expected, "control");
    for batch_bytes in [1, BATCH_BYTES] {
        let mut seen = Vec::new();
        for fail_at in 0.. {
            let store = crash_fixture();
            let mut calls = 0;
            let outcome = run::run_with_bounds(
                &store.config,
                &CancellationToken::default(),
                2,
                batch_bytes,
                &mut |step| {
                    if calls == fail_at {
                        seen.push(step);
                        return Err(io::Error::other("injected"));
                    }
                    calls += 1;
                    Ok(())
                },
            );
            assert_eq!(store.rows(&query), expected, "after call {fail_at}");
            store.compact_bounded(2, batch_bytes);
            assert_eq!(store.rows(&query), expected, "rerun after call {fail_at}");
            assert_eq!(
                store.index_files(),
                BTreeSet::from([store.listed_index()]),
                "call {fail_at}"
            );
            if outcome.is_ok() {
                break;
            }
        }
        use astrolab::compact::first_seen::Step as Index;
        for step in [
            Step::Index(Index::CreateTemp),
            Step::Index(Index::Rename),
            Step::Committed,
            Step::RemoveIndex,
        ] {
            assert!(seen.contains(&step), "{step:?} was never failed");
        }
    }
}

#[test]
fn a_run_with_nothing_new_rewrites_nothing() {
    let store = fixture();
    store.compact();
    let manifest = store.dir.join("checkpoints/compact.json");
    let index = store.dir.join("indexes").join(store.listed_index());
    let modified = |p: &PathBuf| fs::metadata(p).unwrap().modified().unwrap();
    let before = (modified(&manifest), modified(&index));
    store.compact();
    assert_eq!((modified(&manifest), modified(&index)), before);
}

#[derive(Debug, Clone)]
struct Sample {
    user: u8,
    day: u32,
    hour: u32,
    signup: bool,
    paid: bool,
    writer: u8,
}
fn sample() -> impl Strategy<Value = Sample> {
    (
        0u8..5,
        1u32..9,
        0u32..24,
        any::<bool>(),
        prop::bool::weighted(0.8),
        0u8..3,
    )
        .prop_map(|(user, day, hour, signup, paid, writer)| Sample {
            user,
            day,
            hour,
            signup,
            paid,
            writer,
        })
}
/// Retention by looking at every event.
fn model(samples: &[Sample]) -> Value {
    let mut cohorts = BTreeMap::<u32, BTreeSet<u8>>::new();
    for user in 0..5u8 {
        let signups = || samples.iter().filter(|s| s.user == user && s.signup);
        let Some(first) = signups().map(|s| (s.day, s.hour)).min() else {
            continue;
        };
        let matched = signups().any(|s| (s.day, s.hour) == first && s.paid);
        if matched && (3..7).contains(&first.0) {
            cohorts.entry(first.0).or_default().insert(user);
        }
    }
    let mut rows = Vec::new();
    for (day, members) in cohorts {
        for offset in [0, 1] {
            let returned = members
                .iter()
                .filter(|&&user| {
                    samples
                        .iter()
                        .any(|s| s.user == user && !s.signup && s.paid && s.day == day + offset)
                })
                .count();
            rows.push(row(
                day,
                u64::from(offset),
                members.len() as u64,
                returned as u64,
            ));
        }
    }
    Value::Array(rows)
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 64, failure_persistence: None, ..ProptestConfig::default() })]
    #[test]
    fn retention_equals_a_model_that_scans_everything(
        samples in prop::collection::vec(sample(), 1..40),
        cut in 0usize..40,
        part_rows in 1usize..5,
        batch_bytes in prop_oneof![Just(1u64), Just(BATCH_BYTES)],
    ) {
        let mut store = Store::new();
        let mut query = query("user_id");
        query["query"]["filter"] = json!({"field": "plan", "op": "eq", "value": "paid"});
        let cut = cut.min(samples.len());
        for (half, written) in [&samples[..cut], &samples[cut..]].into_iter().enumerate() {
            for s in written {
                let name = if s.signup { "signup" } else { "return" };
                let mut e = event(s.day, s.hour, name, &format!("u{}", s.user));
                e["plan"] = json!(if s.paid { "paid" } else { "free" });
                store.write(&format!("w{}", s.writer), &[e]);
            }
            let so_far = if half == 0 { &samples[..cut] } else { &samples[..] };
            prop_assert_eq!(store.rows(&query), model(so_far), "raw tail");
            store.compact_bounded(part_rows, batch_bytes);
            prop_assert_eq!(store.rows(&query), model(so_far), "compacted");
        }
    }
}

#[test]
fn default_limits_answer_for_two_hundred_thousand_identities() {
    const USERS: u64 = 200_000;
    let mut store = Store::new();
    let events: Vec<Value> = (0..USERS)
        .map(|n| event(3, 10, "signup", &format!("user-{n:07}")))
        .collect();
    store.write("a", &events);
    store.write("a", &[event(4, 10, "return", "user-0000007")]);
    // The default 5 s timeout is a bound on release builds; an unoptimised one is several times
    // slower. Every other limit is the default here too.
    if cfg!(debug_assertions) {
        store.config.limits.timeout_ms = 120_000;
    }
    let query = query("user_id");
    assert_eq!(store.rows(&query), cohort(USERS, 1), "raw");
    store.compact();
    assert_eq!(store.rows(&query), cohort(USERS, 1), "compacted");
}
