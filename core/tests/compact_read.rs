//! Queries over compacted stores: the same answers as over the raw files they came from (R1),
//! damaged parts refused (R9), and a store nothing was ingested into read as empty.
//!
//! The compactor is written elsewhere, so stores are compacted here by a small helper built from
//! its public pieces: `RawScan`, `parquet::encode`, `part_name` and `Compaction::commit`.
mod common;
use astrolab::{
    clock::FixedClock,
    compact::{
        manifest::{Compaction, Part, RawScan},
        parquet::{encode, part_name},
    },
    config::{OnInvalidMoney, SourceConfig},
    ingest::WriterId,
    parsers::{Line, LineParser, LineReader, MoneyPolicy, ParseStats, ndjson::NdjsonParser},
    plan,
    spec::{self, Ident},
    timestamp::Timestamp,
};
use common::*;
use proptest::prelude::*;
use serde_json::{Value, json};
use std::{fs, path::Path};

impl Store {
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
}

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

/// Parts are read without a record per event where a funnel or a retention looks only at who did
/// what and when; raw files never are. Both must agree on every odd event, and on every limit.
#[test]
fn a_funnel_and_a_retention_answer_the_same_from_parts_without_records() {
    let build = |policy| {
        let mut store = Store::new();
        money(&mut store, policy);
        for (n, (day, writer)) in [(1, "a"), (1, "b"), (2, "a"), (4, "b"), (5, "a")]
            .into_iter()
            .enumerate()
        {
            for i in 0..24_u32 {
                let event = ["x", "y", "other", "x", "z", "y"][(i as usize + n) % 6];
                // Every five share a second, so that writers and sequences decide the order.
                let mut line = row(day, i / 5, event, &format!("u{}", (i * 7 + n as u32) % 5));
                line["session_id"] = json!(format!("s{}", i % 3));
                if i % 4 == 0 {
                    line["anon_id"] = json!("é\"\n");
                }
                if i % 3 != 0 {
                    line["ingest_seq"] = json!(100 - i);
                }
                match i % 11 {
                    4 => line["user_id"] = Value::Null,
                    7 => drop(line.as_object_mut().unwrap().remove("user_id")),
                    9 => line["user_id"] = json!(""),
                    10 => line["amount"] = json!("no"),
                    _ => {}
                }
                store.lines(&format!("2026-01-{day:02}"), writer, &[line]);
            }
        }
        store
    };
    let mut wires = Vec::new();
    for identity in ["user_id", "session_id", "anon_id", "city", "nothing"] {
        for steps in [["x", "y"], ["x", "x"], ["y", "never"]] {
            let steps = steps.map(|event| json!({"event": event}));
            for within in [1, 86_400] {
                wires.push(wire(json!({"kind":"funnel","identity":identity,
                    "within_seconds":within,"steps":steps})));
            }
        }
        for back in ["x", "z", "never"] {
            wires.push(wire(
                json!({"kind":"retention","identity":identity,"cohort_event":"x",
                "return_event":back,"cohort_bucket":"day","offsets":[0,1,3]}),
            ));
        }
        wires.push(wire(
            json!({"kind":"retention","identity":identity,"cohort_event":"y",
            "cohort_bucket":"week","offsets":[0]}),
        ));
    }
    // Windows that begin and end inside a part, in a zone where the day is another one.
    for q in wires.clone() {
        let mut q = q;
        q["time"] = json!({"from":"2026-01-01T00:00:02Z","to":"2026-01-04T00:00:03Z",
            "timezone":"America/New_York"});
        wires.push(q);
    }
    for limit in ["max_distinct_states", "max_rows_scanned"] {
        for value in [1, 3, 30, 100] {
            for q in [0, 6] {
                let mut q = wires[q].clone();
                q["limits"] = json!({limit: value});
                wires.push(q);
            }
        }
    }
    let store = build(OnInvalidMoney::Null);
    let out: Vec<Value> = wires.iter().map(|q| store.query(q)).collect();
    let (failed, answered): (Vec<&Value>, _) = out.iter().partition(|a| a.get("error").is_some());
    assert!(failed.len() >= 4, "{failed:?}");
    let some = |a: &&&Value| a["meta"]["skipped_null_identity"].as_u64() > Some(0);
    assert!(answered.iter().filter(some).count() > 10);
    assert!(
        out[0]["rows"][1]["identities"].as_u64() > Some(0),
        "{}",
        out[0]
    );
    assert_same(&|| build(OnInvalidMoney::Null), &wires, NOW);
    // The other policies only change which events there are, so some of the queries are enough.
    let some: Vec<Value> = wires.into_iter().step_by(5).collect();
    for policy in [OnInvalidMoney::Error, OnInvalidMoney::SkipRecord] {
        assert_same(&|| build(policy), &some, NOW);
    }
}

/// In one second, only the writer and then the number of an event say which came first.
#[test]
fn a_funnel_from_parts_orders_events_of_one_second_by_writer_and_number() {
    let funnel = wire(
        json!({"kind":"funnel","identity":"user_id","within_seconds":60,
        "steps":[{"event":"x"},{"event":"y"}]}),
    );
    // Without numbers the position counts, also where a part ends between the two events.
    let positions = || {
        let store = Store::new();
        for (user, events) in [
            ("p", "xy"),
            ("q", "yx"),
            ("r", "xy"),
            ("s", "yx"),
            ("t", "xy"),
        ] {
            for event in events.chars() {
                store.lines("2026-01-01", "a", &[row(1, 0, &event.to_string(), user)]);
            }
            store.lines("2026-01-01", "a", &[row(1, 0, "z", user)]);
        }
        store
    };
    // Two writers in one file, whose numbers and places say the opposite.
    let writers = || {
        let store = Store::new();
        for (user, first, second) in [("p", "x", "y"), ("q", "y", "x"), ("r", "x", "y")] {
            for (writer, event, seq) in [("b", second, 1), ("a", first, 5)] {
                let mut line = row(1, 0, event, user);
                line["writer_id"] = json!(writer);
                line["ingest_seq"] = json!(seq);
                store.lines("2026-01-01", "a", &[line]);
            }
        }
        store
    };
    for (build, all, paid) in [(&positions as &dyn Fn() -> Store, 5, 3), (&writers, 3, 2)] {
        let rows = &build().query(&funnel)["rows"];
        assert_eq!(rows[0]["identities"], all, "{rows}");
        assert_eq!(rows[1]["identities"], paid, "{rows}");
        assert_same(build, std::slice::from_ref(&funnel), NOW);
    }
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
