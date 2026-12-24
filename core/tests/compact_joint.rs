//! The real compactor against the real reader: a compaction never changes an answer.
//!
//! The oracle is a twin store that receives the same writes and is never compacted.
#![cfg(unix)]
mod common;
use astrolab::{
    clock::FixedClock,
    compact::{
        CompactReport,
        run::{MAX_PART_BYTES, MAX_PART_ROWS, run, run_with_hook},
    },
    config::{Config, OnInvalidMoney},
    exec,
    ingest::{Ingestor, WriterId},
    limits::CancellationToken,
    plan,
    redact::{IncomingEvent, Redactor},
    spec,
    timestamp::Timestamp,
};
use common::*;
use proptest::prelude::*;
use serde_json::{Value, json};
use std::{
    fs, io,
    io::Write,
    path::Path,
    sync::atomic::{AtomicBool, AtomicU32, Ordering},
};

const WRITERS: [&str; 3] = ["a", "a-b", "b"];
/// Later than every conformance fixture, so ingest takes their timestamps.
const INGEST_NOW: &str = "2027-01-01T00:00:00Z";

fn ingest(store: &Store, writer: &str, events: &[Value]) {
    let redactor = Redactor::new(&store.config, "events", None).unwrap();
    let ingestor = Ingestor::open(
        &store.config,
        "events",
        WriterId::new(writer).unwrap(),
        redactor,
    )
    .unwrap();
    let events: Vec<IncomingEvent> = events
        .iter()
        .map(|line| {
            let mut properties = line.as_object().unwrap().clone();
            for reserved in ["writer_id", "ingest_seq"] {
                properties.remove(reserved);
            }
            let mut text = |name: &str| {
                properties
                    .remove(name)
                    .and_then(|v| v.as_str().map(str::to_owned))
            };
            IncomingEvent {
                event: text("event").unwrap(),
                ts: text("ts"),
                user_id: text("user_id"),
                session_id: text("session_id"),
                anon_id: text("anon_id"),
                properties,
            }
        })
        .collect();
    let count = events.len() as u64;
    let report = ingestor
        .ingest(events, &FixedClock::parse(INGEST_NOW).unwrap())
        .unwrap();
    assert!(report.rejected.is_empty(), "{:?}", report.rejected);
    assert_eq!(report.money_skipped, 0, "of {count}");
}

fn compact(store: &Store) -> CompactReport {
    run(&store.config, &CancellationToken::default()).unwrap()
}

/// Runs with an error injected before the `fail`-th step; `true` if the run got that far.
fn compact_failing(store: &Store, part_rows: usize, fail: usize) -> bool {
    let mut step = 0;
    let out = run_with_hook(
        &store.config,
        &CancellationToken::default(),
        part_rows,
        &mut |_| {
            step += 1;
            if step == fail {
                Err(io::Error::other("injected"))
            } else {
                Ok(())
            }
        },
    );
    let reached = step >= fail;
    assert_eq!(out.is_err(), reached, "step {fail}: {out:?}");
    reached
}

/// What prune does: removes the raw files the manifest has consumed to their last byte. The content
/// decides, not the length: a file made anew after a prune can be as long as the one removed.
fn prune(store: &Store) -> usize {
    let manifest = store.manifest();
    let mut removed = 0;
    for (dt, writer, path) in store.raw_files() {
        let mut file = fs::File::open(&path).unwrap();
        let length = file.metadata().unwrap().len();
        if manifest
            .checkpoint(&writer, &dt)
            .is_some_and(|c| c.offset == length && c.matches(&mut file).unwrap())
        {
            fs::remove_file(path).unwrap();
            removed += 1;
        }
    }
    removed
}

/// A store that is compacted and its twin that never is.
struct Pair {
    real: Store,
    twin: Store,
    wires: Vec<Value>,
    now: String,
}
impl Pair {
    fn new(set_up: &dyn Fn(&mut Store)) -> Self {
        let mut real = Store::new();
        let mut twin = Store::new();
        set_up(&mut real);
        set_up(&mut twin);
        Self {
            real,
            twin,
            wires: queries(),
            now: NOW.to_owned(),
        }
    }
    fn append(&self, dt: &str, writer: &str, text: &str) {
        self.real.append(dt, writer, text);
        self.twin.append(dt, writer, text);
    }
    fn ingest(&self, writer: &str, events: &[Value]) {
        ingest(&self.real, writer, events);
        ingest(&self.twin, writer, events);
    }
    fn check(&self, label: &str) {
        for wire in &self.wires {
            assert_eq!(
                self.real.query_at(wire, &self.now),
                self.twin.query_at(wire, &self.now),
                "{label}: {wire}"
            );
        }
    }
}

/// Valid events for ingest: two days, mixed types, order-dependent float sums.
fn batch(from: u32, count: u32) -> Vec<Value> {
    (from..from + count)
        .map(|i| {
            let mut line = row(1 + i % 2, i % 60, if i % 3 == 0 { "x" } else { "y" }, "u3");
            line["v"] = [
                json!(0.1),
                json!(1e16),
                json!("text"),
                json!(-1e16),
                json!(7),
            ][i as usize % 5]
                .clone();
            line
        })
        .collect()
}

/// Raw, compacted, more ingest, compacted again, consumed raw files removed, and on from there.
fn lifecycle(pair: &Pair, extra: &[Value]) {
    pair.check("raw");
    let first = compact(&pair.real);
    assert!(first.parts_written > 0, "{first:?}");
    pair.check("first run");
    pair.ingest("a", extra);
    pair.ingest("late", extra);
    pair.check("ingest after a run");
    assert!(compact(&pair.real).rows > 0);
    pair.check("second run");
    assert!(prune(&pair.real) > 0);
    pair.check("consumed raw files removed");
    pair.ingest("a", extra);
    pair.check("ingest after removal");
    compact(&pair.real);
    pair.check("run after removal");
    prune(&pair.real);
    pair.check("removed again");
}

#[test]
fn the_sample_keeps_its_answers_through_real_compactions_under_every_money_policy() {
    for policy in POLICIES {
        let pair = Pair::new(&|store| {
            money(store, policy);
            store.config.limits.max_record_bytes = 2000;
            sample(store);
            store.append("2026-01-01", "a", &format!("{}\n", "z".repeat(3000)));
            // A torn final line: stays raw until ingest ends it.
            store.append("2026-01-01", "b", "{\"ts\":\"2026-01-01T0");
        });
        lifecycle(&pair, &batch(0, 40));
        let out = pair.real.query(&pair.wires[1]);
        if policy != OnInvalidMoney::Error {
            assert!(
                out["meta"]["warnings"]
                    .to_string()
                    .contains("max_record_bytes: 1"),
                "{out}"
            );
        }
    }
}

#[test]
fn conformance_fixtures_keep_their_answers_through_real_compactions() {
    #[derive(serde::Deserialize)]
    struct Settings {
        now: Option<String>,
    }
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../spec/conformance/fixtures");
    let mut ran = 0;
    for entry in fs::read_dir(fixtures).unwrap() {
        let dir = entry.unwrap().path();
        let Ok(input) = fs::read_to_string(dir.join("input/events.ndjson")) else {
            continue;
        };
        let wire: Value =
            serde_json::from_slice(&fs::read(dir.join("spec.json")).unwrap()).unwrap();
        if wire["source"]["kind"] != "events" {
            continue;
        }
        let settings: Settings =
            toml::from_str(&fs::read_to_string(dir.join("fixture.toml")).unwrap()).unwrap();
        let events: Vec<Value> = input
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter(|v| {
                v["event"].is_string()
                    && v["ts"]
                        .as_str()
                        .is_some_and(|s| Timestamp::parse(s).is_ok())
            })
            .collect();
        for writers in [1, 2] {
            let mut pair = Pair::new(&|_| {});
            pair.wires = vec![wire.clone()];
            pair.now = settings
                .now
                .clone()
                .unwrap_or_else(|| INGEST_NOW.to_owned());
            let mut dt = "2026-01-01".to_owned();
            for (i, line) in input.lines().enumerate() {
                let ts = serde_json::from_str::<Value>(line)
                    .ok()
                    .and_then(|v| v["ts"].as_str().and_then(|s| Timestamp::parse(s).ok()));
                if let Some(ts) = ts {
                    dt = Timestamp::from_micros(ts.micros()).unwrap().to_string()[..10].to_owned();
                }
                pair.append(&dt, ["a", "w"][i % writers], &format!("{line}\n"));
            }
            lifecycle(&pair, &events);
        }
        ran += 1;
    }
    assert!(ran >= 10, "only {ran} event fixtures");
}

#[test]
fn a_failure_before_any_step_leaves_the_answers_right() {
    let mut steps = 0;
    for fail in 1.. {
        let pair = Pair::new(&|store| money(store, OnInvalidMoney::Null));
        pair.ingest("a", &batch(0, 6));
        compact(&pair.real);
        pair.ingest("a", &batch(6, 7));
        pair.ingest("b", &batch(13, 5));
        // An orphan for the next run to remove.
        compact_failing(&pair.real, 2, 6);
        pair.check("first failure");
        let reached = compact_failing(&pair.real, 2, fail);
        pair.check(&format!("failed before step {fail}"));
        compact(&pair.real);
        pair.check(&format!("clean run after step {fail}"));
        if !reached {
            break;
        }
        steps = fail;
    }
    assert!(steps > 30, "only {steps} steps");
}

#[derive(Debug, Clone)]
enum Op {
    Append(Vec<(u32, usize, String)>, bool),
    Ingest(usize, Vec<Value>),
    Compact { part_rows: usize, fail: usize },
    Prune,
}

fn any_op() -> impl Strategy<Value = Op> {
    let event = (1u32..4, 0u32..60, prop::bool::ANY, 0u32..3, -5i64..50).prop_map(
        |(day, second, x, user, v)| {
            let mut line = row(day, second, if x { "x" } else { "y" }, &format!("u{user}"));
            line["v"] = json!(v as f64 / 10.0);
            line
        },
    );
    prop_oneof![
        3 => (prop::collection::vec(any_line(), 1..10), prop::bool::weighted(0.2))
            .prop_map(|(lines, torn)| Op::Append(lines, torn)),
        3 => (0usize..3, prop::collection::vec(event, 1..8))
            .prop_map(|(writer, events)| Op::Ingest(writer, events)),
        4 => (1usize..6, prop_oneof![1 => Just(0usize), 2 => 1usize..60])
            .prop_map(|(part_rows, fail)| Op::Compact { part_rows, fail }),
        1 => Just(Op::Prune),
    ]
}

/// A case the random test below met once in many runs: after a prune, a writer's new file is as long
/// as the one that was removed, and has never been compacted.
#[test]
fn a_new_file_as_long_as_the_pruned_one_is_kept() {
    let pair = Pair::new(&|_| {});
    let event = batch(0, 1);
    pair.ingest(WRITERS[0], &event);
    run(&pair.real.config, &CancellationToken::default()).unwrap();
    assert_eq!(prune(&pair.real), 1);
    pair.ingest(WRITERS[0], &event);
    assert_eq!(prune(&pair.real), 0);
    pair.check("a new file of the same length");
}

/// The bytes of a pruned file, put back, are the events already counted, and not new ones.
#[test]
fn a_pruned_file_that_is_restored_is_not_counted_twice() {
    let pair = Pair::new(&|_| {});
    pair.ingest(WRITERS[0], &batch(0, 5));
    let files: Vec<_> = pair
        .real
        .raw_files()
        .into_iter()
        .map(|(_, _, path)| (fs::read(&path).unwrap(), path))
        .collect();
    run(&pair.real.config, &CancellationToken::default()).unwrap();
    assert_eq!(prune(&pair.real), files.len());
    for (bytes, path) in &files {
        fs::write(path, bytes).unwrap();
    }
    pair.check("restored");
    run(&pair.real.config, &CancellationToken::default()).unwrap();
    pair.check("restored and compacted");
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 48, failure_persistence: None, ..ProptestConfig::default() })]
    #[test]
    fn random_writes_and_interrupted_runs_never_change_an_answer(
        ops in prop::collection::vec(any_op(), 3..14),
        policy in 0usize..3,
    ) {
        let pair = Pair::new(&|store| money(store, POLICIES[policy]));
        for (i, op) in ops.iter().enumerate() {
            match op {
                Op::Append(lines, torn) => {
                    for (day, writer, text) in lines {
                        // A file that is not there starts with a line of its own: one that repeats a
                        // pruned file is that file restored, see the test above. Ingest cannot repeat
                        // one, for `ingest_seq` is never used twice.
                        let dt = format!("2026-01-{day:02}");
                        if !pair.real.raw(&dt, WRITERS[*writer]).exists() {
                            pair.append(&dt, WRITERS[*writer], &format!("[\"op {i}\"]\n"));
                        }
                        pair.append(&format!("2026-01-{day:02}"), WRITERS[*writer], &format!("{text}\n"));
                    }
                    if *torn {
                        let (day, writer, _) = &lines[0];
                        pair.append(&format!("2026-01-{day:02}"), WRITERS[*writer], "{\"ts\":\"2026-0");
                    }
                }
                Op::Ingest(writer, events) => pair.ingest(WRITERS[*writer], events),
                Op::Compact { part_rows, fail } => {
                    let failed = *fail > 0 && compact_failing(&pair.real, *part_rows, *fail);
                    if failed {
                        pair.check(&format!("op {i}, straight after the failure"));
                    }
                    if failed || *fail == 0 {
                        run_with_hook(&pair.real.config, &CancellationToken::default(), *part_rows, &mut |_| Ok(())).unwrap();
                    }
                }
                Op::Prune => { prune(&pair.real); }
            }
            pair.check(&format!("op {i}"));
        }
    }
}

/// Rotation by rename and by `copytruncate`, to a shorter and to a longer file. The twin keeps
/// appending to its one file: the committed parts must stand in for what was rotated away.
#[test]
fn rotated_files_keep_their_committed_lines() {
    for copytruncate in [false, true] {
        for after in [2, 30] {
            let pair = Pair::new(&|store| money(store, OnInvalidMoney::Null));
            pair.ingest("a", &batch(0, 10));
            pair.append("2026-01-01", "a", "junk\n");
            compact(&pair.real);
            for (_, _, path) in pair.real.raw_files() {
                let aside = path.with_extension("ndjson.1");
                if copytruncate {
                    fs::copy(&path, aside).unwrap();
                    fs::write(&path, "").unwrap();
                } else {
                    fs::rename(&path, aside).unwrap();
                }
            }
            let label = format!("copytruncate {copytruncate}, {after} new events");
            pair.check(&label);
            pair.ingest("a", &batch(10, after));
            pair.check(&label);
            let report = compact(&pair.real);
            assert_eq!(report.restarted_files, 2, "{label}: {report:?}");
            assert_eq!(report.rows, u64::from(after), "{label}");
            pair.check(&label);
            assert_eq!(compact(&pair.real).restarted_files, 0);
            pair.ingest("a", &batch(50, 3));
            pair.check(&label);
            compact(&pair.real);
            pair.check(&label);
        }
    }
}

/// While one thread ingests and another compacts, every answer is a prefix of each writer's events
/// and never shorter than the answer before it.
#[test]
fn queries_during_ingest_and_compaction_see_growing_prefixes() {
    const BATCHES: u32 = 60;
    const BATCH: u32 = 25;
    let store = Store::new();
    let done = AtomicBool::new(false);
    let compactions = AtomicU32::new(0);
    let wire = json!({"spec_version":"1.0","source":{"kind":"events"},
        "time":{"from":"2026-01-01T00:00:00Z","to":"2026-01-05T00:00:00Z"},
        "query":{"kind":"aggregate","group_by":[{"field":"writer_id"},{"field":"city"}],"select":[
            {"fn":"count","as":"n"},{"fn":"count_distinct","field":"v","as":"distinct"},
            {"fn":"min","field":"v","as":"low"},{"fn":"max","field":"v","as":"high"}]}});
    // Returns how many events of each (writer, day) the answer holds.
    let seen = |answer: &Value| -> std::collections::BTreeMap<String, u64> {
        assert!(answer.get("error").is_none(), "{answer}");
        answer["rows"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| !r["writer_id"].is_null())
            .map(|r| {
                let n = r["n"].as_u64().unwrap();
                assert_eq!(r["distinct"].as_u64(), Some(n), "duplicated: {answer}");
                assert_eq!(r["low"].as_u64(), Some(0), "a hole: {answer}");
                assert_eq!(r["high"].as_u64(), Some(n - 1), "a hole: {answer}");
                (format!("{}/{}", r["writer_id"], r["city"]), n)
            })
            .collect()
    };
    let (queries_run, runs) = std::thread::scope(|scope| {
        let ingesting = scope.spawn(|| {
            for i in 0..BATCHES {
                for writer in ["a", "b"] {
                    for (day, city) in [(1, "one"), (2, "two")] {
                        let events: Vec<Value> = (i * BATCH..(i + 1) * BATCH)
                            .map(|v| {
                                let mut line = row(day, v % 60, "x", "u");
                                line["city"] = json!(city);
                                line["v"] = json!(v);
                                line
                            })
                            .collect();
                        ingest(&store, writer, &events);
                    }
                }
                // Do not outrun the compactor: it must overlap the whole of the ingest.
                if i % 4 == 3 {
                    let seen = compactions.load(Ordering::SeqCst);
                    let waiting = std::time::Instant::now();
                    while compactions.load(Ordering::SeqCst) == seen {
                        assert!(waiting.elapsed().as_secs() < 60, "the compactor stopped");
                        std::thread::yield_now();
                    }
                }
            }
            done.store(true, Ordering::SeqCst);
        });
        let compacting = scope.spawn(|| {
            while !done.load(Ordering::SeqCst) {
                run_with_hook(
                    &store.config,
                    &CancellationToken::default(),
                    40,
                    &mut |_| Ok(()),
                )
                .unwrap();
                compactions.fetch_add(1, Ordering::SeqCst);
            }
        });
        let querying: Vec<_> = (0..3)
            .map(|_| {
                scope.spawn(|| {
                    let mut last = std::collections::BTreeMap::new();
                    let mut count = 0;
                    loop {
                        let finished = done.load(Ordering::SeqCst);
                        let now = seen(&store.query(&wire));
                        for (key, n) in &last {
                            assert!(
                                now.get(key) >= Some(n),
                                "{key}: {n} then {:?}",
                                now.get(key)
                            );
                        }
                        last = now;
                        count += 1;
                        if finished {
                            break;
                        }
                    }
                    assert_eq!(last.len(), 4);
                    assert!(
                        last.values().all(|&n| n == u64::from(BATCHES * BATCH)),
                        "{last:?}"
                    );
                    count
                })
            })
            .collect();
        ingesting.join().unwrap();
        let queries: u32 = querying.into_iter().map(|t| t.join().unwrap()).sum();
        compacting.join().unwrap();
        (queries, compactions.load(Ordering::SeqCst))
    });
    println!("{queries_run} queries, {runs} compactions");
    assert!(
        runs >= BATCHES / 4 && queries_run > 6,
        "{queries_run} queries, {runs} compactions"
    );
    assert!(store.manifest().parts.len() > 8);
}

// ------------------------------------------------------------------------------ a full-size part

const LINE: usize = 256;

/// `rows` lines of `LINE` bytes each; `MAX_PART_ROWS` of them are `MAX_PART_BYTES`, one part.
fn lines_of(store: &Store, rows: usize, dense: bool) {
    lines_of_width(store, rows, dense, LINE);
}

fn lines_of_width(store: &Store, rows: usize, dense: bool, width: usize) {
    let path = store.raw("2026-01-01", "a");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut file = io::BufWriter::new(fs::File::create(path).unwrap());
    for i in 0..rows {
        let mut line = format!(
            "{{\"ts\":\"2026-01-01T{:02}:{:02}:{:02}Z\",\"event\":\"{}\",\"user_id\":\"u{:05}\",\
             \"writer_id\":\"a\",\"ingest_seq\":{i},\"city\":\"c{}\",\"v\":{}.5,\"amount\":{}",
            i / 3600 % 24,
            i / 60 % 60,
            i % 60,
            if i % 3 == 1 { "y" } else { "x" },
            i % 9000,
            i % 20,
            i % 100,
            i % 1000,
        );
        if dense {
            // Many small properties: the most memory per input byte of a likely event.
            for p in 0.. {
                let prop = format!(",\"p{p:02}\":{}", (i + p) % 10);
                if line.len() + prop.len() + 10 > width - 2 {
                    break;
                }
                line.push_str(&prop);
            }
        }
        line.push_str(",\"z\":\"");
        while line.len() < width - 3 {
            line.push(char::from(b'a' + ((i * 31 + line.len() * 7) % 26) as u8));
        }
        line.push_str("\"}\n");
        assert_eq!(line.len(), width);
        file.write_all(line.as_bytes()).unwrap();
    }
    file.flush().unwrap();
}

fn default_config(root: &str) -> Config {
    let mut config = Config::default();
    config.storage.root = root.to_owned();
    config
}

/// The default limits but for the time and the query slots: these tests run a debug build on a
/// shared machine, beside other tests of this process.
fn patient_config(root: &str) -> Config {
    let mut config = default_config(root);
    config.limits.timeout_ms = 600_000;
    config.limits.max_concurrent_queries = 1000;
    config
}

fn heavy_queries() -> [Value; 3] {
    let all = queries();
    [all[0].clone(), all[3].clone(), all[6].clone()]
}

/// A plan whose whole scan runs on the calling thread, where the allocation counter sees all of
/// it: the file's bytes, the columns and their text, and the rows as they are made.
fn one_thread(config: &Config, wire: &Value) -> plan::Plan {
    let spec = spec::from_slice(&serde_json::to_vec(wire).unwrap()).unwrap();
    let mut plan = plan::build(&spec, config, &FixedClock::parse(NOW).unwrap()).unwrap();
    plan.set_scan(1, 256 * 1024);
    plan
}

/// The smallest `max_memory_mb` under which the query is answered: what it reserves at its peak.
fn reserved_mb(store: &Store, wire: &Value) -> u64 {
    let mut config = patient_config(&store.config.storage.root);
    let (mut low, mut high) = (0, config.limits.max_memory_mb);
    while high - low > 1 {
        let middle = low.midpoint(high);
        config.limits.max_memory_mb = middle;
        let plan = one_thread(&config, wire);
        match exec::execute(&plan, CancellationToken::default(), None) {
            Ok(_) => high = middle,
            Err(error) => {
                assert_eq!(error.code(), "limit_exceeded", "{error}");
                low = middle;
            }
        }
    }
    high
}

/// The peak this thread allocates while answering, under the default limits but for the time.
fn allocated(store: &Store, wire: &Value) -> u64 {
    let config = patient_config(&store.config.storage.root);
    allocation_counter::measure(|| {
        let plan = one_thread(&config, wire);
        exec::execute(&plan, CancellationToken::default(), None).unwrap();
    })
    .bytes_max
}

/// The peak resident set, over all threads, of a process that answers one query.
fn resident_kb(root: &str, query: usize) -> u64 {
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["measure_child", "--exact", "--ignored", "--nocapture"])
        .env("ASTROLAB_MEASURE_ROOT", root)
        .env("ASTROLAB_MEASURE_QUERY", query.to_string())
        .output()
        .unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(out.status.success(), "{text}");
    text.split("peak_kb=")
        .nth(1)
        .and_then(|t| t.split_whitespace().next())
        .unwrap_or_else(|| panic!("{text}"))
        .parse()
        .unwrap()
}

#[test]
#[ignore = "a helper process of the full-size test"]
fn measure_child() {
    let Ok(root) = std::env::var("ASTROLAB_MEASURE_ROOT") else {
        return;
    };
    let query: usize = std::env::var("ASTROLAB_MEASURE_QUERY")
        .unwrap()
        .parse()
        .unwrap();
    let config = patient_config(&root);
    let spec = spec::from_slice(&serde_json::to_vec(&heavy_queries()[query]).unwrap()).unwrap();
    let plan = plan::build(&spec, &config, &FixedClock::parse(NOW).unwrap()).unwrap();
    exec::execute(&plan, CancellationToken::default(), None).unwrap();
    let status = fs::read_to_string("/proc/self/status").unwrap_or_default();
    let peak = status
        .lines()
        .find_map(|l| l.strip_prefix("VmHWM:"))
        .and_then(|l| l.split_whitespace().next())
        .unwrap_or("0");
    println!("peak_kb={peak}");
}

/// The answers of the three heavy queries, each of which must succeed.
fn heavy_answers(root: &str) -> Vec<Value> {
    let config = patient_config(root);
    heavy_queries()
        .iter()
        .map(|wire| {
            let spec = spec::from_slice(&serde_json::to_vec(wire).unwrap()).unwrap();
            let out = answer(plan::build(
                &spec,
                &config,
                &FixedClock::parse(NOW).unwrap(),
            ));
            assert!(out.get("error").is_none(), "{out}");
            out
        })
        .collect()
}

fn compact_into_one_part(store: &Store, rows: usize) {
    let report = compact(store);
    assert_eq!(
        (report.parts_written, report.rows, report.bytes_read),
        (1, rows as u64, (rows * LINE) as u64)
    );
}

#[test]
fn a_full_size_part_is_answered_under_the_default_limits() {
    assert_eq!((MAX_PART_ROWS * LINE) as u64, MAX_PART_BYTES);
    for dense in [false, true] {
        let store = Store::new();
        lines_of(&store, MAX_PART_ROWS, dense);
        let root = &store.config.storage.root;
        let raw = heavy_answers(root);
        compact_into_one_part(&store, MAX_PART_ROWS);
        assert_eq!(heavy_answers(root), raw, "dense {dense}");
    }
}

/// A query that reads the one part and keeps no row: `filter` is never true.
fn keeps_no_row(filter: Value) -> Value {
    let mut wire = queries()[2].clone();
    wire["query"]["filter"] = filter;
    wire["time"] = json!({"from":"2026-01-01T00:00:00Z","to":"2026-01-02T00:00:00Z"});
    wire
}

/// Reads one column and one property.
fn narrow_query() -> Value {
    keeps_no_row(json!({"field":"v","op":"lt","value":-1}))
}

/// Reads every column and every property the lines of [`lines_of`] have.
fn wide_query(dense: bool) -> Value {
    let mut fields: Vec<String> = [
        "event",
        "user_id",
        "session_id",
        "anon_id",
        "writer_id",
        "ingest_seq",
        "city",
        "amount",
        "z",
    ]
    .map(str::to_owned)
    .into();
    if dense {
        fields.extend((0..16).map(|p| format!("p{p:02}")));
    }
    let mut children: Vec<Value> = fields
        .iter()
        .map(|f| match f.as_str() {
            "ingest_seq" | "amount" => json!({"field":f,"op":"gte","value":0}),
            p if p.starts_with('p') => json!({"field":f,"op":"gte","value":0}),
            _ => json!({"field":f,"op":"ne","value":"q"}),
        })
        .collect();
    children.push(json!({"field":"v","op":"lt","value":-1}));
    // A filter takes no more than sixteen children.
    let groups: Vec<Value> = children.chunks(8).map(|g| json!({ "all": g })).collect();
    keeps_no_row(json!({ "all": groups }))
}

/// (reserved, allocated) MiB of reading the store's one part.
fn part_memory_mb(store: &Store, wire: &Value) -> (u64, u64) {
    (
        reserved_mb(store, wire),
        allocated(store, wire).div_ceil(1 << 20),
    )
}

#[test]
fn a_part_reserves_at_least_what_reading_it_allocates() {
    const ROWS: usize = 16_384;
    let mut short = Vec::new();
    for dense in [false, true] {
        let store = Store::new();
        lines_of(&store, ROWS, dense);
        compact_into_one_part(&store, ROWS);
        for (name, wire) in [("narrow", narrow_query()), ("wide", wide_query(dense))] {
            let (reserved, peak) = part_memory_mb(&store, &wire);
            println!("dense {dense} {name}: reserves {reserved} MiB, allocates {peak} MiB");
            if reserved < peak {
                short.push((dense, name, reserved, peak));
            }
        }
    }
    // Mostly text: few rows for the bytes, so what is held is mostly the text.
    let store = Store::new();
    lines_of_width(&store, MAX_PART_ROWS / 4, false, 4 * LINE);
    assert_eq!(compact(&store).parts_written, 1);
    for (name, wire) in [("narrow", narrow_query()), ("wide", wide_query(false))] {
        let (reserved, peak) = part_memory_mb(&store, &wire);
        println!("long {name}: reserves {reserved} MiB, allocates {peak} MiB");
        if reserved < peak {
            short.push((false, name, reserved, peak));
        }
    }
    assert!(
        short.is_empty(),
        "(dense, query, reserved, allocated) {short:?}"
    );
}

/// The table of reserved, allocated and resident memory for a full-size part. Takes minutes:
/// `cargo test -p laravel-astrolab-core --test compact_joint -- --ignored --nocapture memory_table`.
#[test]
#[ignore = "a measurement that takes minutes; run by name"]
fn memory_table_of_a_full_size_part() {
    for dense in [false, true] {
        let store = Store::new();
        lines_of(&store, MAX_PART_ROWS, dense);
        let root = store.config.storage.root.clone();
        let measure = || -> Vec<(u64, u64, u64)> {
            heavy_queries()
                .iter()
                .enumerate()
                .map(|(i, wire)| {
                    (
                        reserved_mb(&store, wire),
                        allocated(&store, wire) >> 20,
                        resident_kb(&root, i) >> 10,
                    )
                })
                .collect()
        };
        let before = measure();
        compact_into_one_part(&store, MAX_PART_ROWS);
        let after = measure();
        for (name, wire) in [("narrow", narrow_query()), ("wide", wide_query(dense))] {
            let (reserved, peak) = part_memory_mb(&store, &wire);
            println!("dense {dense} {name}: a part reserves {reserved} MiB, allocates {peak} MiB");
            assert!(reserved >= peak, "dense {dense} {name}");
        }
        for ((name, raw), compacted) in ["aggregate", "funnel", "threshold"]
            .iter()
            .zip(before)
            .zip(after)
        {
            println!(
                "dense {dense} {name}: (reserved, allocated, resident) MiB raw {raw:?} compacted {compacted:?}"
            );
            assert!(compacted.0 >= compacted.1, "dense {dense} {name}");
        }
    }
}
