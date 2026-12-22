//! The benchmark data generator (`core/examples/generate.rs`), checked against the real ingest
//! path and parsers.
#![cfg(unix)]
#[allow(dead_code)] // `main` is only used by the example binary.
#[path = "../examples/generate.rs"]
mod generate;

use astrolab::{
    clock::FixedClock,
    config::Config,
    ingest::{Ingestor, WriterId},
    parsers::{MoneyPolicy, ndjson::NdjsonParser, nginx::NginxParser, parse_reader},
    redact::{IncomingEvent, Redactor},
    spec::Ident,
    timestamp::Timestamp,
};
use serde_json::Value;
use std::{collections::BTreeSet, fs, io, path::PathBuf};

const END: &str = "2026-12-01T00:00:00Z";

struct Tmp(PathBuf);
impl Tmp {
    fn new(tag: &str) -> Self {
        let raw = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("generator-{tag}-{}", std::process::id()));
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

fn run(args: &str) -> Result<String, generate::Failure> {
    let args: Vec<String> = args.split_whitespace().map(str::to_owned).collect();
    generate::run(&args)
}

/// Runs the command line, returning the file written and the stdout report.
fn gen_file(tmp: &Tmp, name: &str, args: &str) -> (Vec<u8>, String) {
    let out = tmp.0.join(name);
    let report = run(&format!("{args} --out {}", out.display())).unwrap();
    (fs::read(out).unwrap(), report)
}

fn field(report: &str, key: &str) -> u64 {
    report
        .split_whitespace()
        .find_map(|part| part.strip_prefix(key)?.strip_prefix('='))
        .unwrap_or_else(|| panic!("no {key} in {report:?}"))
        .parse()
        .unwrap()
}

#[test]
fn same_seed_gives_identical_bytes_and_another_seed_does_not() {
    let tmp = Tmp::new("determinism");
    for (kind, size) in [
        ("events", "--count 3000 --days 3"),
        ("nginx", "--bytes 300000"),
    ] {
        let args = |seed| format!("{kind} {size} --seed {seed} --end {END}");
        let (first, report) = gen_file(&tmp, "a", &args(7));
        let (again, report_again) = gen_file(&tmp, "b", &args(7));
        let (other, _) = gen_file(&tmp, "c", &args(8));
        assert!(!first.is_empty());
        assert!(
            first == again,
            "{kind}: same seed must give identical bytes"
        );
        assert_eq!(report, report_again);
        assert!(first != other, "{kind}: the seed must matter");
        assert_eq!(field(&report, "bytes"), first.len() as u64);
    }
}

#[test]
fn events_are_byte_for_byte_what_ingest_writes() {
    let tmp = Tmp::new("ingest");
    let (data, report) = gen_file(
        &tmp,
        "events.ndjson",
        &format!("events --count 20000 --days 3 --seed 1 --end {END}"),
    );
    assert_eq!(field(&report, "events"), 20000);

    // The real reader takes every line.
    let source = Ident::new("events").unwrap();
    let parser = NdjsonParser::new(MoneyPolicy::none());
    let mut records = Vec::new();
    let stats = parse_reader(&source, data.as_slice(), &parser, 1 << 20, |r| {
        records.push(r)
    })
    .unwrap();
    assert_eq!((stats.rows_scanned, stats.skipped_lines), (20000, 0));

    // Inside [end - days, end), in time order, spread over the whole span.
    let end = Timestamp::parse(END).unwrap().micros();
    let start = end - 3 * 86_400_000_000;
    assert!(
        records
            .iter()
            .all(|r| (start..end).contains(&r.ts.micros()))
    );
    assert!(
        records
            .windows(2)
            .all(|w| w[0].ts.micros() <= w[1].ts.micros())
    );
    assert!(records[0].ts.micros() < start + 3_600_000_000);
    assert!(records[19999].ts.micros() > end - 3_600_000_000);

    // The real write path, given the same events, produces the same bytes.
    let config = Config::from_toml(&format!(
        "[storage]\nroot = \"{}\"\n[sources.events]\nkind = \"events\"\n[sources.events.money.amount]\ncurrency = \"EGP\"\nscale = 2\n",
        tmp.0.join("storage").display()
    ))
    .unwrap();
    let allow = ["amount", "city", "user_id"].map(|n| Ident::new(n).unwrap());
    let redactor = Redactor::new(&config, "events", None)
        .unwrap()
        .with_property_allowlist(Ident::new("order_paid").unwrap(), &allow);
    let ingestor =
        Ingestor::open(&config, "events", WriterId::new("gen").unwrap(), redactor).unwrap();
    let incoming = data
        .split(|&b| b == b'\n')
        .filter(|l| !l.is_empty())
        .map(|line| {
            let Value::Object(mut map) = serde_json::from_slice(line).unwrap() else {
                panic!("not an object");
            };
            map.remove("writer_id");
            map.remove("ingest_seq");
            let mut take = |k: &str| map.remove(k).map(|v| v.as_str().unwrap().to_owned());
            let (event, ts, user_id) = (take("event").unwrap(), take("ts"), take("user_id"));
            IncomingEvent {
                event,
                ts,
                user_id,
                properties: map,
                ..IncomingEvent::default()
            }
        })
        .collect();
    let written = ingestor
        .ingest(incoming, &FixedClock::parse(END).unwrap())
        .unwrap();
    assert_eq!(written.accepted, 20000);
    assert!(written.rejected.is_empty());
    assert!(written.warnings.is_empty(), "{:?}", written.warnings);
    let mut stored = Vec::new();
    for day in ["2026-11-28", "2026-11-29", "2026-11-30"] {
        let path = tmp
            .0
            .join(format!("storage/events/raw/dt={day}/events-gen.ndjson"));
        stored.extend(fs::read(path).unwrap());
    }
    assert!(
        stored == data,
        "generator output differs from ingest output"
    );
}

#[test]
fn events_form_a_funnel_with_integer_money() {
    let tmp = Tmp::new("funnel");
    let (data, _) = gen_file(
        &tmp,
        "events.ndjson",
        &format!("events --count 50000 --days 7 --seed 3 --end {END}"),
    );
    let (mut viewed, mut added, mut paid) = (0u64, 0u64, 0u64);
    let (mut viewers, mut adders) = (BTreeSet::new(), BTreeSet::new());
    for line in data.split(|&b| b == b'\n').filter(|l| !l.is_empty()) {
        let v: Value = serde_json::from_slice(line).unwrap();
        let user = v["user_id"].as_str().unwrap().to_owned();
        assert!(v["city"].is_string());
        match v["event"].as_str().unwrap() {
            "product_viewed" => {
                viewed += 1;
                viewers.insert(user);
            }
            "added_to_cart" => {
                added += 1;
                assert!(viewers.contains(&user), "cart before any view");
                adders.insert(user);
            }
            "order_paid" => {
                paid += 1;
                assert!(adders.contains(&user), "payment before any cart");
                assert!(v["amount"].as_u64().unwrap() > 0);
            }
            other => panic!("unexpected event {other}"),
        }
    }
    assert!(paid > 500, "{paid}");
    assert!(added > paid * 3 / 2, "{added} {paid}");
    assert!(viewed > added * 3, "{viewed} {added}");
}

/// (total lines, parsed, skipped) with the real parser and default endpoint rules.
fn parse_nginx(data: &[u8], endpoints: &mut Vec<(String, f64)>) -> (u64, u64, u64) {
    let source = Ident::new("nginx").unwrap();
    let config = Config::default();
    let parser = NginxParser::from_source(config.sources.get(&source).unwrap()).unwrap();
    let end = Timestamp::parse(END).unwrap().micros();
    let mut last = end - 7 * 86_400_000_000;
    let stats = parse_reader(&source, data, &parser, 1 << 20, |r| {
        let at = r.time_local.micros();
        assert!(at >= last && at < end, "time order and span");
        last = at;
        assert!(r.status.is_some() && r.body_bytes_sent.is_some());
        endpoints.push((r.endpoint, r.request_time.unwrap()));
    })
    .unwrap();
    let lines = data.iter().filter(|&&b| b == b'\n').count() as u64;
    (lines, stats.rows_scanned, stats.skipped_lines)
}

#[test]
fn nginx_malformed_count_is_exactly_what_is_reported() {
    let end = Timestamp::parse(END).unwrap().micros();
    let mut data = Vec::new();
    let done = generate::nginx(&mut data, 1_000_000, 5, end, 50).unwrap();
    let (lines, parsed, skipped) = parse_nginx(&data, &mut Vec::new());
    assert!(done.malformed > 50, "{}", done.malformed);
    assert_eq!(skipped, done.malformed);
    assert_eq!(lines, done.lines);
    assert_eq!(parsed + skipped, lines);
    assert_eq!(done.bytes, data.len() as u64);
    assert!(data.len() >= 1_000_000 && data.len() < 1_001_000);
}

#[test]
fn nginx_command_line_uses_the_documented_malformed_rate_and_skew() {
    let tmp = Tmp::new("nginx");
    let (data, report) = gen_file(
        &tmp,
        "access.log",
        &format!("nginx --bytes 25000000 --seed 2 --end {END}"),
    );
    let mut seen = Vec::new();
    let (lines, _, skipped) = parse_nginx(&data, &mut seen);
    assert!(lines > 100_000, "{lines}");
    assert_eq!(skipped, field(&report, "malformed"));
    assert_eq!(lines, field(&report, "lines"));
    // One per block of 100000 lines.
    assert!((1..=lines / 100_000 + 1).contains(&skipped), "{skipped}");

    let mut by_endpoint = std::collections::BTreeMap::<&str, Vec<f64>>::new();
    for (endpoint, seconds) in &seen {
        by_endpoint.entry(endpoint).or_default().push(*seconds);
    }
    assert!(by_endpoint.contains_key("/users/:id"));
    assert!(by_endpoint.contains_key("/orders/:id/items/:item_id"));
    let mut counts: Vec<usize> = by_endpoint.values().map(Vec::len).collect();
    counts.sort_unstable();
    assert!(counts[counts.len() - 1] > counts[0] * 10, "{counts:?}");
    let mut p95: Vec<f64> = by_endpoint
        .values_mut()
        .map(|v| {
            v.sort_by(f64::total_cmp);
            v[v.len() * 95 / 100]
        })
        .collect();
    p95.sort_by(f64::total_cmp);
    assert!(p95[p95.len() - 1] > p95[0] * 10.0, "{p95:?}");
}

#[test]
fn memory_does_not_grow_with_output_size() {
    let end = Timestamp::parse(END).unwrap().micros();
    let events = |n| {
        allocation_counter::measure(|| {
            generate::events(&mut io::sink(), n, 3, 1, end).unwrap();
        })
        .bytes_max
    };
    let nginx = |n| {
        allocation_counter::measure(|| {
            generate::nginx(&mut io::sink(), n, 1, end, 100_000).unwrap();
        })
        .bytes_max
    };
    let (small, large) = (events(20_000), events(200_000));
    assert!(large <= small + 4096, "events: {small} -> {large}");
    let (small, large) = (nginx(1_000_000), nginx(10_000_000));
    assert!(large <= small + 4096, "nginx: {small} -> {large}");
}

#[test]
fn bad_arguments_fail_with_a_stable_code_and_no_paths() {
    for args in [
        "",
        "parquet",
        "events --count 10",
        "events --count x --days 1 --seed 1 --end 2026-12-01T00:00:00Z --out f",
        "events --count 10 --days 0 --seed 1 --end 2026-12-01T00:00:00Z --out f",
        "events --count 10 --days 1 --seed 1 --end yesterday --out f",
        "nginx --bytes 10 --seed 1 --end 2026-12-01T00:00:00Z --out f --days 1",
    ] {
        assert_eq!(run(args).unwrap_err().code(), "usage", "{args:?}");
    }
    let tmp = Tmp::new("io");
    let missing = tmp.0.join("no/such/dir/file");
    let error = run(&format!(
        "nginx --bytes 10 --seed 1 --end {END} --out {}",
        missing.display()
    ))
    .unwrap_err();
    assert_eq!(error.code(), "io_error");
    assert!(!error.to_string().contains('/'), "{error}");
}
