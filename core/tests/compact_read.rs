//! Queries over compacted stores: the same answers as over the raw files they came from (R1),
//! damaged parts refused (R9), and a store nothing was ingested into read as empty.
//!
//! The compactor is written elsewhere, so stores are compacted here by a small helper built from
//! its public pieces: `RawScan`, `parquet::encode`, `part_name` and `Compaction::commit`.
use astrolab::{
    clock::FixedClock,
    compact::{
        manifest::{Compaction, Manifest, Part, RawScan},
        parquet::{encode, part_name},
    },
    config::{Config, OnInvalidMoney, SourceConfig},
    exec::{self, FirstSeenIndex},
    ingest::WriterId,
    limits::CancellationToken,
    parsers::{Line, LineParser, LineReader, MoneyPolicy, ParseStats, ndjson::NdjsonParser},
    plan,
    spec::{self, Ident},
    timestamp::Timestamp,
};
use proptest::prelude::*;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

const NOW: &str = "2026-01-10T00:00:00Z";
static NEXT: AtomicU64 = AtomicU64::new(0);

/// A temporary directory holding a storage root (which it does not create).
struct Store {
    dir: PathBuf,
    config: Config,
}
impl Drop for Store {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}
impl Store {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!(
            "astrolab-read-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        let mut config = Config::default();
        config.storage.root = dir.join("root").to_str().unwrap().to_owned();
        // Tests run in parallel and share the process-wide query slots.
        config.limits.max_concurrent_queries = 1000;
        config.limits.timeout_ms = 120_000;
        Self { dir, config }
    }
    fn root(&self) -> PathBuf {
        PathBuf::from(&self.config.storage.root)
    }
    fn raw(&self, dt: &str, writer: &str) -> PathBuf {
        self.root()
            .join(format!("events/raw/dt={dt}/events-{writer}.ndjson"))
    }
    fn append(&self, dt: &str, writer: &str, text: &str) {
        let path = self.raw(dt, writer);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut all = fs::read_to_string(&path).unwrap_or_default();
        all.push_str(text);
        fs::write(path, all).unwrap();
    }
    fn lines(&self, dt: &str, writer: &str, rows: &[Value]) {
        let text: String = rows.iter().map(|r| format!("{r}\n")).collect();
        self.append(dt, writer, &text);
    }
    fn part(&self, part: &Part) -> PathBuf {
        self.root()
            .join(format!("events/parquet/dt={}/{}", part.dt, part.name))
    }
    fn manifest(&self) -> Manifest {
        Manifest::load(&self.root()).unwrap()
    }
    fn commit(&self, manifest: &Manifest) {
        Compaction::begin(&self.root())
            .unwrap()
            .commit(manifest)
            .unwrap();
    }
    fn raw_files(&self) -> Vec<(String, String, PathBuf)> {
        let mut out = Vec::new();
        let Ok(days) = fs::read_dir(self.root().join("events/raw")) else {
            return out;
        };
        for day in days {
            let day = day.unwrap();
            let dt = day.file_name().into_string().unwrap()[3..].to_owned();
            for file in fs::read_dir(day.path()).unwrap() {
                let file = file.unwrap();
                let name = file.file_name().into_string().unwrap();
                let writer = name
                    .strip_prefix("events-")
                    .unwrap()
                    .strip_suffix(".ndjson")
                    .unwrap()
                    .to_owned();
                out.push((dt.clone(), writer, file.path()));
            }
        }
        out.sort();
        out
    }
    /// Consumes up to `lines(dt, writer)` more complete lines of each raw file, in parts of at
    /// most `per_part` lines.
    fn compact_some(&self, lines: &mut dyn FnMut(&str, &str) -> usize, per_part: usize) {
        let compaction = Compaction::begin(&self.root()).unwrap();
        let mut manifest = compaction.load().unwrap();
        let parser = NdjsonParser::new(MoneyPolicy::none());
        let source = Ident::new("events").unwrap();
        for (dt, writer, path) in self.raw_files() {
            let file = fs::File::open(path).unwrap();
            let previous = manifest.checkpoint(&writer, &dt);
            let mut scan = RawScan::open(&writer, &dt, previous, file).unwrap();
            let mut left = lines(&dt, &writer);
            while left > 0 {
                let start = scan.position();
                let window = scan.fill(1 << 26).unwrap();
                let ends: Vec<usize> = window
                    .iter()
                    .enumerate()
                    .filter(|(_, b)| **b == b'\n')
                    .map(|(i, _)| i + 1)
                    .take(per_part.min(left))
                    .collect();
                let Some(&end) = ends.last() else { break };
                left -= ends.len();
                let chunk = window[..end].to_vec();
                scan.consume(end);
                let checkpoint = scan.checkpoint().unwrap();
                let mut reader =
                    LineReader::new(chunk.as_slice(), self.config.limits.max_record_bytes);
                let (mut rows, mut skipped, mut oversize) = (Vec::new(), 0, 0);
                let mut stats = ParseStats::default();
                while let Some(line) = reader.next_line().unwrap() {
                    match line {
                        Line::TooLong => {
                            skipped += 1;
                            oversize += 1;
                        }
                        Line::Text(line) => match parser.parse_line(line, &mut stats).unwrap() {
                            Some(row) => rows.push(row),
                            None => skipped += 1,
                        },
                    }
                }
                let name = part_name(
                    dt.parse().unwrap(),
                    &WriterId::new(&writer).unwrap(),
                    start,
                    checkpoint.offset,
                    &checkpoint.sha256,
                )
                .unwrap();
                let part = Part {
                    dt: dt.clone(),
                    name,
                    writer_id: writer.clone(),
                    rows: rows.len() as u64,
                    skipped_lines: skipped,
                    oversize_lines: oversize,
                };
                fs::create_dir_all(self.part(&part).parent().unwrap()).unwrap();
                fs::write(self.part(&part), encode(&source, &rows).unwrap()).unwrap();
                manifest.parts.push(part);
                manifest.set_raw(checkpoint);
            }
        }
        compaction.commit(&manifest).unwrap();
    }
    fn compact(&self) {
        self.compact_some(&mut |_, _| usize::MAX, usize::MAX);
    }
    /// What prune does after a full compaction.
    fn remove_raw(&self) {
        fs::remove_dir_all(self.root().join("events/raw")).unwrap();
    }
    fn plan(&self, wire: &Value, now: &str) -> Result<plan::Plan, astrolab::Error> {
        let spec = spec::from_slice(&serde_json::to_vec(wire).unwrap()).unwrap();
        plan::build(&spec, &self.config, &FixedClock::parse(now).unwrap())
    }
    fn query_at(&self, wire: &Value, now: &str) -> Value {
        answer(self.plan(wire, now))
    }
    fn query(&self, wire: &Value) -> Value {
        self.query_at(wire, NOW)
    }
    fn answers(&self) -> Vec<Value> {
        queries().iter().map(|q| self.query(q)).collect()
    }
}

struct Index;
impl FirstSeenIndex for Index {
    fn first_seen(&self, _: &Ident, _: &Ident, _: &Value) -> Option<Timestamp> {
        Timestamp::parse("2026-01-01T00:00:00Z").ok()
    }
}

/// The whole answer but its duration, or the whole error.
fn answer(plan: Result<plan::Plan, astrolab::Error>) -> Value {
    let result = plan.and_then(|p| exec::execute(&p, CancellationToken::default(), Some(&Index)));
    match result {
        Ok(result) => {
            let mut out = serde_json::to_value(result).unwrap();
            out["meta"].as_object_mut().unwrap().remove("duration_ms");
            out
        }
        Err(error) => json!({"error": serde_json::to_value(error).unwrap()}),
    }
}

fn wire(query: Value) -> Value {
    json!({"spec_version":"1.0","source":{"kind":"events"},
        "time":{"from":"2026-01-01T00:00:00Z","to":"2026-01-05T00:00:00Z"},"query":query})
}

/// Every analysis that runs today, with and without filters, groups and money.
fn queries() -> Vec<Value> {
    let select = json!([
        {"fn":"count","as":"n"},
        {"fn":"sum","field":"v","as":"total","filter":{"field":"v","op":"gt","value":0}},
        {"fn":"avg","field":"v","as":"mean","filter":{"field":"v","op":"gt","value":0}},
        {"fn":"sum","field":"amount","as":"revenue"},
        {"fn":"count_distinct","field":"user_id","as":"users"},
        {"fn":"quantile","field":"v","as":"p50","q":0.5,"filter":{"field":"v","op":"gt","value":0}}
    ]);
    let grouped = |select: &Value| {
        wire(json!({"kind":"aggregate","select":select,
            "group_by":[{"field":"city"},{"field":"ts"}],
            "order_by":[{"key":"n","dir":"desc"}],"limit":50}))
    };
    let mut daily = wire(json!({"kind":"aggregate","select":select}));
    daily["time"]["bucket"] = json!("day");
    let steps = json!([{"event":"x"},{"event":"y"},{"event":"x"}]);
    let threshold = |mode: &str| {
        wire(
            json!({"kind":"threshold","measure":{"fn":"sum","field":"amount","as":"s"},
            "window_seconds":3600,"window_mode":mode,"op":"gt","value":0,
            "group_by":[{"field":"city"}]}),
        )
    };
    let mut narrow = wire(
        json!({"kind":"aggregate","select":[{"fn":"count","as":"n"}],
        "filter":{"field":"v","op":"lt","value":3}}),
    );
    narrow["time"] = json!({"from":"2026-01-02T00:00:00Z","to":"2026-01-03T00:00:00Z"});
    vec![
        daily,
        grouped(&json!([{"fn":"count","as":"n"}])),
        narrow,
        wire(
            json!({"kind":"funnel","identity":"user_id","within_seconds":90000,"steps":steps,
            "group_by":[{"field":"city"}]}),
        ),
        wire(
            json!({"kind":"retention","identity":"user_id","cohort_event":"x",
            "return_event":"y","cohort_bucket":"day","offsets":[0,1]}),
        ),
        threshold("tumbling"),
        threshold("sliding"),
    ]
}

fn row(day: u32, second: u32, event: &str, user: &str) -> Value {
    json!({"ts":format!("2026-01-{day:02}T00:00:{second:02}Z"),"event":event,"user_id":user,
        "city":"Cairo","v":0.1,"amount":10})
}

/// Two days, three writers (whose file order differs from their id order), mixed types, float sums
/// that depend on order, money that is wrong, malformed and blank lines.
fn sample(store: &Store) {
    for (day, writer, shift) in [
        (1, "a", 0),
        (1, "a-b", 1),
        (1, "b", 2),
        (2, "a", 3),
        (3, "b", 4),
    ] {
        let dt = format!("2026-01-{day:02}");
        for i in 0..12 {
            let mut line = row(day, i + shift, if i % 3 == 0 { "x" } else { "y" }, "u1");
            line["v"] = json!([0.1, 1e16, 0.3, -1e16, 7.0][(i as usize + shift as usize) % 5]);
            match i {
                2 => line["v"] = json!("two"),
                3 => line["amount"] = json!("3"),
                4 => line["v"] = Value::Null,
                5 => {
                    line.as_object_mut().unwrap().remove("city");
                }
                6 => line["ts"] = json!(format!("2026-01-{day:02}T02:00:00+02:00")),
                _ => {}
            }
            store.lines(&dt, writer, &[line]);
        }
        store.append(
            &dt,
            writer,
            "not json\n\n{\"ts\":\"2026-01-01T00:00:00Z\"}\n",
        );
        store.lines(&dt, writer, &[row(day, 40, "x", "u2")]);
    }
}

fn money(store: &mut Store, policy: OnInvalidMoney) {
    let name = Ident::new("events").unwrap();
    match store.config.sources.get_mut(&name).unwrap() {
        SourceConfig::Events {
            money,
            on_invalid_money,
            ..
        } => {
            assert!(money.contains_key(&Ident::new("amount").unwrap()));
            *on_invalid_money = policy;
        }
        _ => unreachable!(),
    }
}

const POLICIES: [OnInvalidMoney; 3] = [
    OnInvalidMoney::Error,
    OnInvalidMoney::SkipRecord,
    OnInvalidMoney::Null,
];

/// Compares the store's answers before and after each way of compacting it.
fn assert_same(build: &dyn Fn() -> Store, wires: &[Value], now: &str) {
    let answers = |s: &Store| wires.iter().map(|q| s.query_at(q, now)).collect::<Vec<_>>();
    let check = |label: &str, change: &dyn Fn(&Store)| {
        let store = build();
        let raw = answers(&store);
        change(&store);
        assert!(
            !store.manifest().parts.is_empty(),
            "{label}: nothing compacted"
        );
        for (before, after) in raw.iter().zip(answers(&store)) {
            assert_eq!(*before, after, "{label}");
        }
    };
    check("everything", &|s| s.compact());
    check("a raw tail", &|s| s.compact_some(&mut |_, _| 3, usize::MAX));
    check("several parts and a tail", &|s| {
        s.compact_some(&mut |_, _| 3, 1);
        s.compact_some(&mut |_, _| 4, 3);
    });
    check("several parts", &|s| {
        s.compact_some(&mut |_, _| usize::MAX, 2)
    });
    check("some files only", &|s| {
        let mut seen = 0;
        s.compact_some(
            &mut |_, _| {
                seen += 1;
                if seen % 2 == 1 { usize::MAX } else { 0 }
            },
            usize::MAX,
        );
    });
    check("raw files removed", &|s| {
        s.compact_some(&mut |_, _| usize::MAX, 5);
        s.remove_raw();
    });
}

#[test]
fn answers_are_the_same_after_compaction_under_every_money_policy() {
    for policy in POLICIES {
        let build = || {
            let mut store = Store::new();
            money(&mut store, policy);
            sample(&store);
            store
        };
        assert_same(&build, &queries(), NOW);
    }
}

#[test]
fn the_sample_answers_exercise_what_they_claim_to() {
    let mut store = Store::new();
    sample(&store);
    money(&mut store, OnInvalidMoney::Error);
    assert_eq!(
        store.query(&queries()[0])["error"]["code"],
        "money_must_be_minor_units"
    );
    for (policy, warning) in [
        (
            OnInvalidMoney::SkipRecord,
            "records skipped for invalid money: 5",
        ),
        (OnInvalidMoney::Null, "invalid money values nulled: 5"),
    ] {
        money(&mut store, policy);
        for out in store.answers() {
            assert!(out.get("error").is_none(), "{out}");
        }
        let meta = &store.query(&queries()[0])["meta"];
        assert!(meta["warnings"].to_string().contains(warning), "{meta}");
        assert_eq!(meta["partitions_scanned"], 3);
    }
}

#[test]
fn oversize_lines_keep_their_count_and_warning() {
    let build = || {
        let mut store = Store::new();
        store.config.limits.max_record_bytes = 200;
        for i in 0..8 {
            store.lines("2026-01-01", "a", &[row(1, i, "x", "u")]);
            store.append("2026-01-01", "a", &format!("{}\n", "z".repeat(300)));
        }
        store
    };
    let out = build().query(&queries()[1]);
    assert!(
        out["meta"]["warnings"]
            .to_string()
            .contains("records skipped for max_record_bytes: 8"),
        "{out}"
    );
    assert_same(&build, &queries(), NOW);
}

/// Records without `ingest_seq` are ordered by their position in the scan; equal timestamps make
/// the funnel depend on it.
#[test]
fn records_without_a_sequence_keep_their_numbers() {
    let build = || {
        let mut store = Store::new();
        money(&mut store, OnInvalidMoney::SkipRecord);
        for (user, events) in [("p", "xyx"), ("q", "xxy"), ("r", "yxx"), ("s", "xyx")] {
            for event in events.chars() {
                let mut line = row(1, 0, &event.to_string(), user);
                line["city"] = json!(user);
                store.lines("2026-01-01", "a", &[line]);
                store.append("2026-01-01", "a", "junk\n");
                let mut bad = row(1, 0, "x", user);
                bad["amount"] = json!("no");
                store.lines("2026-01-01", "a", &[bad]);
            }
        }
        store
    };
    let funnel = build().query(&queries()[3]);
    assert_eq!(funnel["rows"].as_array().unwrap().len(), 12, "{funnel}");
    assert_same(&build, &queries(), NOW);
}

#[test]
fn conformance_fixtures_answer_the_same_compacted() {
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
        let now = settings
            .now
            .unwrap_or_else(|| "2027-01-01T00:00:00Z".into());
        // The raw layout `Ingestor` writes: by UTC day, here over two writers.
        for writers in [1, 2] {
            let build = || {
                let store = Store::new();
                let mut dt = "2026-01-01".to_owned();
                for (i, line) in input.lines().enumerate() {
                    let ts = serde_json::from_str::<Value>(line)
                        .ok()
                        .and_then(|v| v["ts"].as_str().and_then(|s| Timestamp::parse(s).ok()));
                    if let Some(ts) = ts {
                        dt = Timestamp::from_micros(ts.micros()).unwrap().to_string()[..10]
                            .to_owned();
                    }
                    store.append(&dt, &format!("w{}", i % writers), &format!("{line}\n"));
                }
                store
            };
            let expected: Value =
                serde_json::from_slice(&fs::read(dir.join("expected.json")).unwrap()).unwrap();
            let out = build().query_at(&wire, &now);
            assert_eq!(
                out["rows"].as_array().map(Vec::len),
                expected["rows"].as_array().map(Vec::len),
                "{dir:?}: {out}"
            );
            assert_same(&build, std::slice::from_ref(&wire), &now);
        }
        ran += 1;
    }
    assert!(ran >= 10, "only {ran} event fixtures");
}

fn any_line() -> impl Strategy<Value = (u32, usize, String)> {
    let number = prop_oneof![
        Just(json!(0.1)),
        Just(json!(0.2)),
        Just(json!(1e16)),
        Just(json!(-1e16)),
        (-5i64..50).prop_map(Value::from),
    ];
    let v = prop_oneof![
        6 => number.prop_map(Some),
        1 => Just(Some(json!("text"))),
        1 => Just(Some(json!(true))),
        1 => Just(Some(Value::Null)),
        1 => Just(None),
    ];
    let amount = prop_oneof![
        12 => (0i64..100).prop_map(|n| Some(json!(n))),
        1 => Just(Some(json!("5"))),
        1 => Just(Some(json!(1.5))),
        1 => Just(Some(Value::Null)),
        1 => Just(None),
    ];
    let zone = prop_oneof![Just("Z"), Just("+00:00"), Just("+02:00"), Just("-03:30")];
    let event = (
        (0u32..3, zone, 0u32..4, prop::bool::ANY),
        prop::option::of(0u32..3),
        prop::option::of(0u64..20),
        (v, amount),
    );
    let record = event.prop_map(|((second, zone, hour, x), user, seq, (v, amount))| {
        let mut line = serde_json::Map::new();
        line.insert("event".into(), json!(if x { "x" } else { "y" }));
        line.insert("city".into(), json!(["Cairo", "Giza"][second as usize % 2]));
        if let Some(user) = user {
            line.insert("user_id".into(), json!(format!("u{user}")));
        }
        if let Some(seq) = seq {
            line.insert("ingest_seq".into(), json!(seq));
        }
        for (name, value) in [("v", v), ("amount", amount)] {
            if let Some(value) = value {
                line.insert(name.into(), value);
            }
        }
        (hour, second, zone, line)
    });
    let line = prop_oneof![
        10 => record.prop_map(Some),
        1 => Just(None),
    ];
    (1u32..4, 0usize..3, line, 0usize..3).prop_map(|(day, writer, line, junk)| {
        let text = match line {
            Some((hour, second, zone, mut line)) => {
                // Hours 12..16 keep every offset inside the same UTC day.
                let ts = format!("2026-01-{day:02}T{}:00:{second:02}{zone}", 12 + hour);
                line.insert("ts".into(), json!(ts));
                Value::Object(line).to_string()
            }
            None => ["", "{", "[1]"][junk].to_owned(),
        };
        (day, writer, text)
    })
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 48, failure_persistence: None, ..ProptestConfig::default() })]
    #[test]
    fn random_events_answer_the_same_at_any_split(
        lines in prop::collection::vec(any_line(), 1..60),
        first in prop::collection::vec(0usize..12, 9),
        second in prop::collection::vec(0usize..12, 9),
        per_part in 1usize..6,
        policy in 0usize..3,
        prune in prop::bool::ANY,
    ) {
        let mut store = Store::new();
        money(&mut store, POLICIES[policy]);
        for (day, writer, text) in &lines {
            store.append(&format!("2026-01-{day:02}"), ["a", "a-b", "b"][*writer], &format!("{text}\n"));
        }
        let raw = store.answers();
        for counts in [&first, &second] {
            let mut next = counts.iter().copied();
            store.compact_some(&mut |_, _| next.next().unwrap_or(0), per_part);
            prop_assert_eq!(&raw, &store.answers());
        }
        store.compact_some(&mut |_, _| usize::MAX, per_part);
        if prune {
            store.remove_raw();
        }
        prop_assert_eq!(&raw, &store.answers());
    }
}

fn count() -> Value {
    wire(json!({"kind":"aggregate","select":[{"fn":"count","as":"n"}]}))
}

fn two_lines(store: &Store, day: u32) {
    let dt = format!("2026-01-{day:02}");
    store.lines(&dt, "a", &[row(day, 1, "x", "u"), row(day, 2, "y", "u")]);
}

#[test]
fn a_rotated_or_shortened_raw_file_is_read_from_its_start_after_the_old_parts() {
    let store = Store::new();
    two_lines(&store, 1);
    store.lines("2026-01-01", "a", &[row(1, 3, "x", "u")]);
    store.compact();
    // Shorter than what was consumed.
    fs::write(
        store.raw("2026-01-01", "a"),
        format!("{}\n", row(1, 9, "x", "v")),
    )
    .unwrap();
    assert_eq!(store.query(&count())["rows"], json!([{"n":4}]));
    // Longer, with other bytes.
    fs::write(store.raw("2026-01-01", "a"), "").unwrap();
    for i in 10..15 {
        store.lines("2026-01-01", "a", &[row(1, i, "x", "w")]);
    }
    let out = store.query(&count());
    assert_eq!(out["rows"], json!([{"n":8}]), "{out}");
    assert_eq!(out["meta"]["rows_scanned"], 8);
}

#[test]
fn an_unterminated_last_line_stays_in_the_tail() {
    let store = Store::new();
    two_lines(&store, 1);
    store.append("2026-01-01", "a", &row(1, 3, "x", "u").to_string());
    let raw = store.query(&count());
    store.compact();
    assert_eq!(store.query(&count()), raw);
    assert_eq!(raw["rows"], json!([{"n":3}]));
}

#[test]
fn another_time_field_reads_every_day_including_pruned_ones() {
    let mut wire = count();
    wire["time"]["field"] = json!("paid_at");
    let build = || {
        let store = Store::new();
        for day in [1, 8] {
            let mut line = row(day, 1, "x", "u");
            line["paid_at"] = json!("2026-01-02T00:00:00Z");
            store.lines(&format!("2026-01-{day:02}"), "a", &[line]);
        }
        store
    };
    assert_eq!(build().query(&wire)["rows"], json!([{"n":2}]));
    assert_same(&build, &[wire.clone()], NOW);
}

#[test]
fn the_partition_ceiling_counts_days_that_survive_only_as_parts() {
    let mut store = Store::new();
    two_lines(&store, 1);
    two_lines(&store, 2);
    let mut wire = count();
    wire["time"]["field"] = json!("paid_at");
    store.config.limits.max_partitions_scanned = 1;
    let raw = store.query(&wire);
    assert_eq!(raw["error"]["code"], "limit_exceeded", "{raw}");
    store.compact();
    store.remove_raw();
    assert_eq!(store.query(&wire), raw);
}

/// A compacted day, its one part and its manifest entry.
fn one_part() -> (Store, Part) {
    let store = Store::new();
    two_lines(&store, 1);
    store.compact();
    let part = store.manifest().parts[0].clone();
    (store, part)
}

fn assert_refused(store: &Store, code: &str, detail: (&str, &str)) {
    let out = store.query(&count());
    assert_eq!(out["error"]["code"], code, "{out}");
    assert_eq!(out["error"]["details"][detail.0], detail.1, "{out}");
    assert!(
        !out.to_string().contains(store.dir.to_str().unwrap()),
        "{out}"
    );
    assert!(!out.to_string().contains("Cairo"), "{out}");
}

#[test]
fn a_missing_part_is_an_error() {
    let (store, part) = one_part();
    fs::remove_file(store.part(&part)).unwrap();
    assert_refused(&store, "io_error", ("kind", "not_found"));
    fs::remove_dir_all(store.root().join("events/parquet")).unwrap();
    assert_refused(&store, "io_error", ("kind", "not_found"));
}

#[test]
fn a_damaged_or_truncated_part_is_an_error() {
    let (store, part) = one_part();
    let good = fs::read(store.part(&part)).unwrap();
    let mut flipped = good.clone();
    flipped[good.len() / 2] ^= 1;
    for bytes in [&flipped[..], &good[..good.len() - 1], &[]] {
        fs::write(store.part(&part), bytes).unwrap();
        assert_refused(&store, "io_error", ("kind", "invalid_data"));
    }
}

#[test]
fn a_part_with_another_row_count_than_listed_is_an_error() {
    let (store, _) = one_part();
    for rows in [1, 3, u64::MAX] {
        let mut manifest = store.manifest();
        manifest.parts[0].rows = rows;
        store.commit(&manifest);
        assert_refused(&store, "io_error", ("kind", "invalid_data"));
    }
}

#[cfg(unix)]
#[test]
fn a_symlinked_part_is_refused() {
    let (store, part) = one_part();
    let elsewhere = store.dir.join("elsewhere.parquet");
    fs::rename(store.part(&part), &elsewhere).unwrap();
    std::os::unix::fs::symlink(elsewhere, store.part(&part)).unwrap();
    assert_refused(&store, "path_refused", ("reason", "outside_base"));
}

#[test]
fn a_corrupt_manifest_is_an_error() {
    let (store, _) = one_part();
    fs::write(store.root().join("checkpoints/compact.json"), "{").unwrap();
    assert_refused(&store, "manifest_corrupt", ("reason", "corrupt"));
}

/// The reservation is made from the part's size and row count, before anything is decoded: with no
/// room for it, even a damaged part is reported as over the limit.
#[test]
fn memory_is_reserved_before_a_part_is_decoded() {
    let mut store = Store::new();
    let rows: Vec<Value> = (0..4000).map(|i| row(1, i % 60, "x", "u")).collect();
    store.lines("2026-01-01", "a", &rows);
    store.compact();
    assert_eq!(store.query(&count())["rows"], json!([{"n":4000}]));
    let part = store.manifest().parts[0].clone();
    fs::write(store.part(&part), "damaged").unwrap();
    store.config.limits.max_memory_mb = 1;
    let out = store.query(&count());
    assert_eq!(out["error"]["details"]["limit"], "max_memory_mb", "{out}");
}

#[test]
fn a_part_outside_the_window_is_never_read() {
    let store = Store::new();
    two_lines(&store, 1);
    two_lines(&store, 7);
    store.compact();
    for part in store.manifest().parts {
        if part.dt == "2026-01-07" {
            fs::write(store.part(&part), "damaged").unwrap();
        }
    }
    let out = store.query(&count());
    assert_eq!(out["rows"], json!([{"n":2}]), "{out}");
    let mut late = count();
    late["time"]["to"] = json!("2026-01-09T00:00:00Z");
    assert_eq!(store.query(&late)["error"]["code"], "io_error");
}

#[test]
fn a_compaction_committed_after_planning_does_not_change_the_answer() {
    let mut store = Store::new();
    sample(&store);
    money(&mut store, OnInvalidMoney::Null);
    store.compact_some(&mut |_, _| 4, 2);
    for wire in queries() {
        let before = store.query(&wire);
        let planned = store.plan(&wire, NOW);
        store.compact_some(&mut |_, _| 3, 2);
        assert_eq!(answer(planned), before);
    }
}

#[test]
fn a_compaction_committed_between_listing_and_loading_does_not_change_the_answer() {
    let store = Store::new();
    two_lines(&store, 1);
    let before = store.query(&count());
    let spec = spec::from_slice(&serde_json::to_vec(&count()).unwrap()).unwrap();
    let clock = FixedClock::parse(NOW).unwrap();
    let planned = plan::build_with_hook(&spec, &store.config, &clock, &mut || store.compact());
    assert_eq!(answer(planned), before);
}

/// A raw file removed (after its compaction) once planned is an error, never a shorter answer.
#[test]
fn a_raw_file_removed_after_planning_is_not_silently_dropped() {
    let store = Store::new();
    two_lines(&store, 1);
    let planned = store.plan(&count(), NOW);
    store.compact();
    fs::remove_file(store.raw("2026-01-01", "a")).unwrap();
    assert_eq!(answer(planned)["error"]["details"]["kind"], "not_found");
}

/// What a store answers that has raw files, none in any query's window.
fn no_matching_day() -> Vec<Value> {
    let store = Store::new();
    two_lines(&store, 20);
    let mut out = store.answers();
    for answer in &out {
        assert!(answer.get("error").is_none(), "{answer}");
        assert_eq!(answer["meta"]["partitions_scanned"], 0);
    }
    out.push(store.query(&count()));
    out
}

fn assert_empty(store: &Store) {
    let mut out = store.answers();
    out.push(store.query(&count()));
    assert_eq!(out, no_matching_day());
}

#[test]
fn a_missing_root_is_an_empty_store() {
    let store = Store::new();
    assert_empty(&store);
    assert!(!store.root().exists(), "a query creates nothing");
}

#[test]
fn a_root_without_events_or_without_raw_is_an_empty_store() {
    let store = Store::new();
    fs::create_dir(store.root()).unwrap();
    assert_empty(&store);
    fs::create_dir(store.root().join("events")).unwrap();
    assert_empty(&store);
    let mut wire = count();
    wire["time"]["field"] = json!("paid_at");
    assert_eq!(store.query(&wire)["meta"]["partitions_scanned"], 0);
}

#[test]
fn retention_on_an_empty_store_still_needs_its_index() {
    let store = Store::new();
    let spec = spec::from_slice(&serde_json::to_vec(&queries()[4]).unwrap()).unwrap();
    let plan = plan::build(&spec, &store.config, &FixedClock::parse(NOW).unwrap()).unwrap();
    let error = exec::execute(&plan, CancellationToken::default(), None).unwrap_err();
    assert_eq!(error.code(), "first_seen_unavailable");
}

#[test]
fn pruned_raw_directory_reads_the_parts() {
    let store = Store::new();
    two_lines(&store, 1);
    store.compact();
    store.remove_raw();
    assert_eq!(store.query(&count())["rows"], json!([{"n":2}]));
    fs::remove_dir_all(store.root().join("events")).unwrap();
    assert_eq!(
        store.query(&count())["error"]["details"]["kind"],
        "not_found"
    );
}

fn code(store: &Store) -> String {
    let out = store.query(&count());
    out["error"]["code"]
        .as_str()
        .unwrap_or_else(|| panic!("{out}"))
        .to_owned()
}

#[test]
fn anything_but_absence_stays_an_error() {
    // The root, events/ or raw/ is a file.
    for path in ["", "events", "events/raw"] {
        let store = Store::new();
        let path = match path {
            "" => store.root(),
            below => store.root().join(below),
        };
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "").unwrap();
        assert!(["io_error", "path_refused"].contains(&code(&store).as_str()));
    }
    // A root below a file.
    let mut store = Store::new();
    fs::write(store.root(), "").unwrap();
    store.config.storage.root = store.root().join("below").to_str().unwrap().to_owned();
    assert_eq!(code(&store), "io_error");
    store.config.storage.root = String::new();
    assert_eq!(code(&store), "io_error");
}

#[cfg(unix)]
#[test]
fn symlinks_and_refused_permissions_stay_errors() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    for path in ["events", "events/raw"] {
        let store = Store::new();
        let link = store.root().join(path);
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        symlink(store.dir.join("nowhere"), link).unwrap();
        assert_eq!(code(&store), "path_refused", "{path}");
    }
    let store = Store::new();
    symlink(store.dir.join("nowhere"), store.root()).unwrap();
    assert_eq!(code(&store), "io_error", "a dangling root link");

    let store = Store::new();
    let events = store.root().join("events");
    fs::create_dir_all(events.join("raw")).unwrap();
    let mode = |m| fs::set_permissions(&events, fs::Permissions::from_mode(m)).unwrap();
    mode(0o000);
    // Root ignores permissions.
    let refused = fs::read_dir(&events).is_err();
    let out = store.query(&count());
    mode(0o700);
    if refused {
        assert_eq!(
            out["error"]["details"]["kind"], "permission_denied",
            "{out}"
        );
    }
}

#[test]
fn a_log_source_with_a_missing_directory_stays_an_error() {
    let mut store = Store::new();
    let name = Ident::new("app_log").unwrap();
    match store.config.sources.get_mut(&name).unwrap() {
        SourceConfig::Logs { base_dir, .. } => {
            *base_dir = store.dir.join("nowhere").to_str().unwrap().to_owned();
        }
        _ => unreachable!(),
    }
    let mut wire = count();
    wire["source"] = json!({"kind":"logs","name":"app_log"});
    assert_eq!(store.query(&wire)["error"]["details"]["kind"], "not_found");
}
