//! The edges of the scan that the random queries of `scan_golden` do not reach: compacted parts
//! against the raw lines they were made from, the order of two errors, the size limit of a line,
//! what a query is charged, files that vanish, and the lines of nginx.
use astrolab::{
    clock::FixedClock,
    compact::{prune, run},
    config::{Config, OnInvalidMoney, SourceConfig},
    exec,
    limits::CancellationToken,
    plan,
    spec::{self, Ident},
};
use serde_json::{Value, json};
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

const NOW: &str = "2026-03-20T00:00:00Z";
const MB: u64 = 1024 * 1024;

struct Dir(PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
impl Dir {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "astrolab-edges-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn config(&self) -> Config {
        let mut config = Config::default();
        config.storage.root = self.0.to_str().unwrap().to_owned();
        config.limits.max_concurrent_queries = 1000;
        config.limits.timeout_ms = 600_000;
        config
    }
    /// One raw file of 1 March.
    fn raw(&self, text: &str) -> PathBuf {
        let path = self.0.join("events/raw/dt=2026-03-01/events-a.ndjson");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        path
    }
    fn events(rows: &[Value]) -> Self {
        let dir = Self::new();
        dir.raw(&lines(rows));
        dir
    }
}

fn lines(rows: &[Value]) -> String {
    rows.iter().map(|row| format!("{row}\n")).collect()
}

fn compact(config: &Config) {
    run::run(config, &CancellationToken::default()).unwrap();
}

fn wire(query: Value) -> Value {
    json!({"spec_version":"1.0","source":{"kind":"events"},
        "time":{"from":"2026-03-01T00:00:00Z","to":"2026-03-04T00:00:00Z"},"query":query})
}

fn count() -> Value {
    wire(json!({"kind":"aggregate","select":[{"fn":"count","as":"n"}]}))
}

fn build(config: &Config, wire: &Value) -> plan::Plan {
    let spec = spec::from_slice(wire.to_string().as_bytes()).unwrap();
    plan::build(&spec, config, &FixedClock::parse(NOW).unwrap()).unwrap()
}

fn shown(plan: &plan::Plan) -> Value {
    match exec::execute(plan, CancellationToken::default(), None) {
        Ok(result) => {
            let mut out = serde_json::to_value(result).unwrap();
            out["meta"].as_object_mut().unwrap().remove("duration_ms");
            out
        }
        Err(error) => json!({"error": serde_json::to_value(error).unwrap()}),
    }
}

fn answer(config: &Config, wire: &Value, workers: usize, chunk: usize) -> Value {
    let mut plan = build(config, wire);
    plan.set_scan(workers, chunk);
    shown(&plan)
}

fn money(config: &mut Config, nested: bool, policy: OnInvalidMoney) {
    match config
        .sources
        .get_mut(&Ident::new("events").unwrap())
        .unwrap()
    {
        SourceConfig::Events {
            money,
            on_invalid_money,
            ..
        } => {
            *on_invalid_money = policy;
            if nested {
                let field = money[&Ident::new("amount").unwrap()].clone();
                money.insert(Ident::new("cart.amount").unwrap(), field);
            }
        }
        _ => unreachable!(),
    }
}

/// Rows with every column of an event, a nested property, money at both depths, and a property
/// that only the views have.
fn mixed() -> Vec<Value> {
    (0..90_u64)
        .map(|i| {
            let event = ["view", "paid", "cart"][(i % 3) as usize];
            let mut row = json!({"ts": format!("2026-03-01T00:{:02}:{:02}Z", i / 60, i % 60),
                "event": event, "writer_id": "a", "ingest_seq": 1000 + i,
                "ctx": {"tag": format!("t{}", i % 4)},
                "paid_at": format!("2026-03-02T00:00:{:02}Z", i % 50),
                "amount": i, "cart": {"amount": 2 * i}});
            if i % 2 == 0 {
                row["user_id"] = json!(format!("u{}", i % 7));
            }
            if i % 5 != 0 {
                row["session_id"] = json!(format!("s{}", i % 11));
                row["anon_id"] = json!(format!("n{}", i % 13));
            }
            if event == "view" {
                row["only_view"] = json!(i);
            }
            if i % 17 == 0 {
                row["cart"] = json!({"amount": "lots"});
            }
            if i % 23 == 0 {
                row["amount"] = json!(1.5);
            }
            // Some rows are outside the window.
            if i % 29 == 0 {
                row["ts"] = json!("2026-03-09T00:00:00Z");
            }
            row
        })
        .collect()
}

fn mixed_queries() -> Vec<Value> {
    let count = json!([{"fn":"count","as":"n"}]);
    let mut all = Vec::new();
    for field in [
        "event",
        "user_id",
        "session_id",
        "anon_id",
        "writer_id",
        "ingest_seq",
        "ts",
        "ctx.tag",
        "user_id.x",
        "amount",
        "cart.amount",
        "only_view",
    ] {
        all.push(wire(
            json!({"kind":"aggregate","select":count,"group_by":[{"field":field}]}),
        ));
        all.push(wire(
            json!({"kind":"aggregate","select":[{"fn":"count_distinct","field":field,"as":"d"}],
                "events":["paid","cart"]}),
        ));
    }
    for events in [json!(["paid"]), json!(["nothing"])] {
        // Left-out rows are the only ones with the field, and the only ones it mismatches on.
        all.push(wire(
            json!({"kind":"aggregate","select":[{"fn":"min","field":"only_view","as":"m"}],
                "events":events}),
        ));
        all.push(wire(
            json!({"kind":"aggregate","select":count,"events":events,
            "filter":{"field":"user_id","op":"gt","value":3}}),
        ));
        all.push(wire(
            json!({"kind":"aggregate","select":count,"events":events}),
        ));
    }
    let mut other_time =
        wire(json!({"kind":"aggregate","select":count,"group_by":[{"field":"ts"}]}));
    other_time["time"]["field"] = json!("paid_at");
    all.push(other_time);
    all
}

#[test]
fn compacted_parts_answer_as_the_lines_they_were_made_from() {
    for nested in [false, true] {
        for policy in [OnInvalidMoney::Null, OnInvalidMoney::SkipRecord] {
            let raw = Dir::events(&mixed());
            let packed = Dir::events(&mixed());
            let [mut plain, mut parts] = [raw.config(), packed.config()];
            money(&mut plain, nested, policy);
            money(&mut parts, nested, policy);
            compact(&parts);
            for wire in mixed_queries() {
                let expected = answer(&plain, &wire, 1, 1 << 18);
                // Integers and text in one column is an error where the column is not money.
                let mixes = !nested && wire.to_string().contains("\"field\":\"cart.amount\"");
                assert!(
                    mixes || expected.get("error").is_none(),
                    "{wire}: {expected}"
                );
                for workers in [1, 3] {
                    let got = answer(&parts, &wire, workers, 1 << 18);
                    assert_eq!(got, expected, "{workers} workers, nested {nested}: {wire}");
                }
            }
        }
    }
}

/// Rows the event list leaves out are charged by estimate when a part is read by column. The
/// batch then ends elsewhere, so another error can be met first; the exact run must settle it.
#[test]
fn the_first_error_of_a_part_is_that_of_the_raw_lines() {
    let mut rows = vec![json!({"ts":"2026-03-01T00:00:00Z","event":"paid","v":"x"})];
    let long = "y".repeat(20_000);
    rows.extend((0..400).map(|_| json!({"ts":"2026-03-01T00:00:00Z","event":"view","v":long})));
    let mut query = wire(
        json!({"kind":"aggregate","select":[{"fn":"sum","field":"v","as":"s"}],"events":["paid"]}),
    );
    query["limits"] = json!({"max_rows_scanned":100});
    let raw = Dir::events(&rows);
    let packed = Dir::events(&rows);
    compact(&packed.config());
    let expected = answer(&raw.config(), &query, 1, 1 << 18);
    assert_eq!(expected["error"]["code"], "numeric_field_required");
    for workers in [1, 2] {
        let got = answer(&packed.config(), &query, workers, 1 << 18);
        assert_eq!(got, expected, "{workers} workers");
    }
}

#[test]
fn a_threshold_counts_only_the_events_it_lists() {
    let row = |event: &str, i: u64| json!({"ts":"2026-03-01T00:00:00Z","event":event,"city":"Cairo","writer_id":"a","ingest_seq":i});
    let paid: Vec<Value> = (0..3).map(|i| row("paid", i)).collect();
    let mut all = paid.clone();
    all.extend((3..8).map(|i| row("view", i)));
    let mut query = wire(json!({"kind":"threshold","measure":{"fn":"count","as":"n"},
        "group_by":[{"field":"city"}],"window_mode":"tumbling","window_seconds":3600,
        "op":"gt","value":0}));
    let expected = answer(&Dir::events(&paid).config(), &query, 1, 1 << 18);
    assert_eq!(expected["rows"].as_array().unwrap().len(), 1, "{expected}");
    query["query"]["events"] = json!(["paid"]);
    let raw = Dir::events(&all);
    let packed = Dir::events(&all);
    compact(&packed.config());
    for dir in [raw, packed] {
        for workers in [1, 2] {
            let got = answer(&dir.config(), &query, workers, 1 << 18);
            assert_eq!(got["rows"], expected["rows"], "{workers}: {got}");
        }
    }
}

#[test]
fn an_error_met_early_is_kept_however_much_follows() {
    let mut rows = vec![json!({"ts":"2026-03-01T00:00:00Z","event":"x","v":"text"})];
    rows.extend((0..9000).map(|i| json!({"ts":"2026-03-01T00:00:00Z","event":"x","v":i})));
    let dir = Dir::events(&rows);
    let query = wire(json!({"kind":"aggregate","select":[{"fn":"sum","field":"v","as":"s"}]}));
    for workers in [1, 2] {
        let got = answer(&dir.config(), &query, workers, 1 << 20);
        assert_eq!(got["error"]["code"], "numeric_field_required", "{workers}");
    }
}

#[test]
fn a_line_of_exactly_max_record_bytes_is_read_and_one_byte_more_is_not() {
    const MAX: usize = 4000;
    let line = |len: usize| {
        let head = r#"{"ts":"2026-03-01T00:00:00Z","event":"x","p":""#;
        format!("{head}{}\"}}", "a".repeat(len - head.len() - 2))
    };
    assert_eq!(line(MAX).len(), MAX);
    for (text, rows, long) in [
        (format!("{}\n", line(MAX)), 1, 0),
        (line(MAX), 1, 0),
        (format!("{}\n{}\n", line(MAX + 1), line(100)), 1, 1),
        (format!("{}\n{}", line(100), line(MAX + 1)), 1, 1),
        (
            format!("{}\n{}\n{}\n", line(100), line(MAX), line(MAX)),
            3,
            0,
        ),
    ] {
        let dir = Dir::new();
        dir.raw(&text);
        let mut config = dir.config();
        config.limits.max_record_bytes = MAX as u64;
        for chunk in [1, MAX - 1, MAX, MAX + 1, 1 << 18] {
            for workers in [1, 2] {
                let got = answer(&config, &count(), workers, chunk);
                assert_eq!(got["rows"][0]["n"], rows, "{chunk} {workers}: {got}");
                assert_eq!(got["meta"]["skipped_lines"], long, "{chunk} {workers}");
                let warnings = if long == 0 {
                    json!([])
                } else {
                    json!(["records skipped for max_record_bytes: 1"])
                };
                assert_eq!(got["meta"]["warnings"], warnings, "{chunk} {workers}");
            }
        }
    }
}

/// The most the query was charged, on `workers` threads.
fn charged(config: &Config, wire: &Value, workers: usize) -> u64 {
    let mut plan = build(config, wire);
    plan.set_scan(workers, 1 << 18);
    exec::execute_measured(&plan).unwrap().1
}

/// What the threads are reserved: what they add to the charge of one thread.
fn reserved(dir: &Dir, workers: usize, record: u64, memory: u64) -> u64 {
    let mut config = dir.config();
    config.limits.max_record_bytes = record;
    config.limits.max_memory_mb = memory;
    charged(&config, &count(), workers) - charged(&config, &count(), 1)
}

fn few() -> Dir {
    Dir::events(&[json!({"ts":"2026-03-01T00:00:00Z","event":"x"})])
}

#[test]
fn threads_are_reserved_for_and_take_at_most_a_quarter_of_the_memory_limit() {
    let dir = few();
    let two = reserved(&dir, 2, MB, 1024);
    let four = reserved(&dir, 4, MB, 1024);
    // Each thread holds pieces of rows, and the reading thread lines.
    assert!(two >= 3 * 2 * MB && four > two, "{two} {four}");
    assert!(charged(&dir.config(), &count(), 1) < MB);
    let edge = 4 * four / MB;
    assert_eq!(reserved(&dir, 4, MB, edge), four);
    assert_eq!(reserved(&dir, 4, MB, edge - 1), 0);
}

#[test]
fn long_lines_add_two_of_them_to_what_the_threads_are_reserved() {
    let dir = few();
    let short = reserved(&dir, 2, 1000, 1024);
    // Runs of this length are covered by the reading thread's own reservation.
    assert_eq!(reserved(&dir, 2, 512 * 1024, 1024), short);
    for record in [512 * 1024 + 1, 31 * MB] {
        assert_eq!(reserved(&dir, 2, record, 1024), short + 2 * record);
    }
}

/// Without `set_scan` a machine with several cores uses them, where memory allows.
#[test]
fn a_query_uses_threads_of_its_own_accord() {
    if std::thread::available_parallelism().map_or(1, std::num::NonZero::get) < 2 {
        return;
    }
    let dir = few();
    let chosen = exec::execute_measured(&build(&dir.config(), &count()))
        .unwrap()
        .1;
    assert!(chosen >= charged(&dir.config(), &count(), 2), "{chosen}");
}

/// A run of raw lines of up to 512 KiB is covered by its thread's reservation; a longer one is
/// reserved before it is handed on, for itself and what is built from it.
#[test]
fn a_long_run_of_lines_is_reserved_for_and_a_short_one_is_not() {
    const SHORT: usize = 512 * 1024;
    let line = |len: usize| {
        let head = r#"{"ts":"2026-03-01T00:00:00Z","event":"x","p":""#;
        format!("{head}{}\"}}\n", "a".repeat(len - head.len() - 3))
    };
    for (len, reserved) in [(SHORT, false), (SHORT + 1, true), (900_000, true)] {
        let dir = Dir::new();
        dir.raw(&line(len));
        let held = charged(&dir.config(), &count(), 1);
        if reserved {
            assert!(held >= 2 * len as u64, "{len}: {held}");
        } else {
            assert!(held < len as u64, "{len}: {held}");
        }
    }
}

/// A part is reserved for before it is read: its file, and a record for each of its rows.
#[test]
fn a_part_is_reserved_for_by_its_rows() {
    const ROWS: u64 = 3000;
    let dir = Dir::events(&vec![
        json!({"ts":"2026-03-01T00:00:00Z","event":"x"});
        ROWS as usize
    ]);
    compact(&dir.config());
    let held = charged(&dir.config(), &count(), 1);
    assert!(held >= ROWS * 1024, "{held}");
}

/// A part whose text compresses well holds far more than its file says: that is charged once it
/// is read, on top of what was reserved for it before.
#[test]
fn a_part_is_charged_for_what_it_turns_out_to_hold() {
    const ROWS: u64 = 4000;
    const TEXT: u64 = ROWS * 4000;
    let dir = Dir::events(&vec![
        json!({"ts":"2026-03-01T00:00:00Z","event":"x","p":"a".repeat(4000)});
        ROWS as usize
    ]);
    compact(&dir.config());
    let mut query = count();
    query["query"]["filter"] = json!({"field":"p","op":"ne","value":""});
    let held = charged(&dir.config(), &query, 1);
    // The text and half again while it is decoded; then at most a batch of rows and the change.
    assert!(held >= TEXT + TEXT / 2, "{held}");
    assert!(held <= TEXT + TEXT / 2 + 4 * MB, "{held}");
}

#[test]
fn what_threads_hold_of_long_lines_ahead_is_charged() {
    const LEN: u64 = 700_000;
    let row = json!({"ts":"2026-03-01T00:00:00Z","event":"x","p":"a".repeat(LEN as usize)});
    let two = Dir::events(&[row.clone(), row]);
    let queue = reserved(&few(), 2, MB, 1024);
    let held = charged(&two.config(), &count(), 2) - queue;
    // Both lines are out at once, each reserved for itself: one alone comes to four times its
    // length.
    assert!(held >= 6 * LEN, "{held}");
}

#[test]
fn one_thread_holds_one_long_line_at_a_time() {
    let row = json!({"ts":"2026-03-01T00:00:00Z","event":"x","p":"a".repeat(700_000)});
    let one = Dir::events(std::slice::from_ref(&row));
    let two = Dir::events(&[row.clone(), row]);
    let [one, two] = [&one, &two].map(|dir| charged(&dir.config(), &count(), 1));
    assert!(two < one + 700_000, "{one} {two}");
}

/// The charge is an estimate, but it follows what is held: more text, more charge, and in
/// proportion.
#[test]
fn the_charge_follows_the_size_of_what_is_held() {
    let charge = |ts: &str, writer: usize, value: usize, name: usize| {
        let field = "f".repeat(name);
        let mut row = json!({"ts":ts,"event":"x","writer_id":"w".repeat(writer)});
        row[&field] = json!("v".repeat(value));
        let dir = Dir::events(&vec![row; 50]);
        let query = wire(
            json!({"kind":"aggregate","select":[{"fn":"count","as":"n"}],"group_by":[{"field":field}]}),
        );
        charged(&dir.config(), &query, 1)
    };
    let short = "2026-03-01T00:00:00Z";
    let long = "2026-03-01T00:00:00.123456+00:00";
    let base = charge(short, 1, 1, 1);
    for (what, more, extra) in [
        ("writer", charge(short, 101, 1, 1), 100),
        ("value", charge(short, 1, 2001, 1), 2000),
        ("name", charge(short, 1, 1, 61), 60),
        ("time", charge(long, 1, 1, 1), 12),
    ] {
        let grown = more.saturating_sub(base);
        // Every one of the 50 rows holds the extra text at least once, and not many times over.
        assert!(
            grown >= 50 * extra && grown <= 50 * extra * 16,
            "{what}: {base} {more}"
        );
    }
}

/// Threads ahead of the query's are charged too. A query that only for that reason runs out of
/// memory is run again on one thread.
#[test]
fn what_is_ahead_of_the_query_does_not_fail_it() {
    // Short lines, and lines long enough that each one ahead is reserved for by itself.
    for (count, len) in [(190, 500_000), (35, 3_000_000)] {
        fails_only_because_of_what_is_ahead(count, len);
    }
}

fn fails_only_because_of_what_is_ahead(count: usize, len: usize) {
    let rows: Vec<Value> = (0..count)
        .map(|i| {
            json!({"ts":"2026-03-01T00:00:00Z","event":"x","v":format!("{}{i}", "0".repeat(len))})
        })
        .collect();
    let dir = Dir::events(&rows);
    let query =
        wire(json!({"kind":"aggregate","select":[{"fn":"count_distinct","field":"v","as":"d"}]}));
    let mut config = dir.config();
    if len > MB as usize {
        config.limits.max_record_bytes = 4 * MB;
    }
    config.limits.max_memory_mb = charged(&config, &query, 1).div_ceil(MB);
    for workers in [2, 4] {
        let mut plan = build(&config, &query);
        plan.set_scan(workers, 1 << 18);
        assert_eq!(
            exec::execute_measured(&plan).unwrap_err().code(),
            "limit_exceeded",
            "the limit must be one the threads do not fit under"
        );
        assert_eq!(shown(&plan)["rows"][0]["d"], count, "{workers} workers");
    }
}

#[test]
fn a_file_that_vanishes_after_planning_is_an_error_unless_it_was_pruned() {
    let dir = few();
    let config = dir.config();
    compact(&config);
    let path = dir.0.join("events/raw/dt=2026-03-01/events-a.ndjson");
    for workers in [1, 2] {
        let text = fs::read(&path).unwrap();
        let mut plan = build(&config, &count());
        plan.set_scan(workers, 1 << 18);
        fs::remove_file(&path).unwrap();
        assert_eq!(shown(&plan)["error"]["code"], "io_error", "{workers}");
        fs::write(&path, text).unwrap();
    }
    // Pruned, and then listed again for as long as it takes to plan.
    let mut keep = config.clone();
    keep.storage.retention_days_raw = 1;
    let clock = FixedClock::parse(NOW).unwrap();
    let report = prune::run(&keep, &clock, &CancellationToken::default(), false).unwrap();
    assert_eq!(report.raw_deleted, 1);
    fs::write(&path, "").unwrap();
    let mut plan = build(&config, &count());
    plan.set_scan(1, 1 << 18);
    fs::remove_file(&path).unwrap();
    assert_eq!(shown(&plan)["rows"][0]["n"], 1);
}

fn nginx(lines: &str) -> (Dir, Config) {
    let dir = Dir::new();
    fs::write(dir.0.join("access.log"), lines).unwrap();
    let mut config = dir.config();
    match config
        .sources
        .get_mut(&Ident::new("nginx").unwrap())
        .unwrap()
    {
        SourceConfig::Logs { base_dir, .. } => *base_dir = dir.0.to_str().unwrap().to_owned(),
        _ => unreachable!(),
    }
    (dir, config)
}

#[test]
fn nginx_lines_are_counted_skipped_and_windowed() {
    let line = |day: u32, user: &str, path: &str| {
        format!(
            "10.0.0.1 - {user} [{day:02}/Mar/2026:10:00:00 +0000] \"GET {path} HTTP/1.1\" 200 5 \"-\" \"-\" 0.1\n"
        )
    };
    let text = [
        line(1, "2026-03-02T00:00:00Z", "/users/1"),
        "garbage\n".to_owned(),
        line(9, "2026-03-02T00:00:00Z", "/users/2"),
        line(2, "2026-03-09T00:00:00Z", "/health"),
        "garbage\n".to_owned(),
    ]
    .concat();
    let (_dir, config) = nginx(&text);
    let mut query = wire(
        json!({"kind":"aggregate","select":[{"fn":"count","as":"n"}],"group_by":[{"field":"endpoint"}]}),
    );
    query["source"] = json!({"kind":"logs","name":"nginx"});
    for (field, endpoints) in [
        // By the line's own time the third is outside.
        (
            None,
            json!([{"endpoint":"(other)","n":1},{"endpoint":"/users/:id","n":1}]),
        ),
        // By the user's, the fourth.
        (
            Some("remote_user"),
            json!([{"endpoint":"/users/:id","n":2}]),
        ),
    ] {
        if let Some(field) = field {
            query["time"]["field"] = json!(field);
        }
        for workers in [1, 2] {
            let got = answer(&config, &query, workers, 64);
            assert_eq!(got["rows"], endpoints, "{field:?} {workers}: {got}");
            assert_eq!(got["meta"]["rows_scanned"], 3, "{field:?}");
            assert_eq!(got["meta"]["skipped_lines"], 2, "{field:?}");
        }
    }
}

#[test]
fn lines_of_a_json_log_outside_the_window_are_still_scanned() {
    let dir = Dir::new();
    let line = |day: u32| {
        format!(
            "{{\"ts\":\"2026-03-{day:02}T00:00:00Z\",\"level\":\"INFO\",\"channel\":\"a\",\"message\":\"m\",\"context\":{{}}}}\n"
        )
    };
    fs::write(
        dir.0.join("app.ndjson"),
        [line(9), line(1), line(9), line(2), line(9)].concat(),
    )
    .unwrap();
    let mut config = dir.config();
    match config
        .sources
        .get_mut(&Ident::new("app_log_json").unwrap())
        .unwrap()
    {
        SourceConfig::Logs {
            base_dir,
            field_map,
            ..
        } => {
            *base_dir = dir.0.to_str().unwrap().to_owned();
            *field_map = None;
        }
        _ => unreachable!(),
    }
    let mut query = count();
    query["source"] = json!({"kind":"logs","name":"app_log_json"});
    for workers in [1, 2] {
        let got = answer(&config, &query, workers, 1 << 18);
        assert_eq!(got["rows"][0]["n"], 2, "{got}");
        assert_eq!(got["meta"]["rows_scanned"], 5, "{got}");
    }
}

/// Parts whose rows do not fit beside what the threads hold are read again one row at a time, and
/// that run counts what the money policy dropped as the first would have.
#[test]
fn a_part_read_again_whole_counts_the_records_it_dropped() {
    let mut rows: Vec<Value> = (0..80)
        .map(|i| {
            json!({"ts":"2026-03-01T00:00:00Z","event":"x","v":format!("{}{i}", "0".repeat(500_000))})
        })
        .collect();
    rows.push(json!({"ts":"2026-03-01T00:00:00Z","event":"x","amount":"lots"}));
    let dir = Dir::events(&rows);
    let mut config = dir.config();
    money(&mut config, false, OnInvalidMoney::SkipRecord);
    compact(&config);
    let query =
        wire(json!({"kind":"aggregate","select":[{"fn":"count_distinct","field":"v","as":"d"}]}));
    let needed = charged(&config, &query, 1).div_ceil(MB);
    let mut answered = 0;
    for memory in (needed..needed * 6).step_by(needed as usize / 4) {
        config.limits.max_memory_mb = memory;
        let got = answer(&config, &query, 2, 1 << 18);
        if got.get("error").is_none() {
            answered += 1;
            assert_eq!(got["meta"]["skipped_lines"], 1, "{memory}: {got}");
            assert_eq!(got["rows"][0]["d"], 80, "{memory}");
        }
    }
    assert!(answered > 0);
}

#[test]
fn the_charge_of_a_compacted_part_covers_its_file_and_text() {
    let rows: Vec<Value> = (0..2000)
        .map(|i| {
            let blob: String = (0..40_u64)
                .map(|j| format!("{:016x}", (i * 40 + j).wrapping_mul(0x9e37_79b9_7f4a_7c15)))
                .collect();
            json!({"ts":"2026-03-01T00:00:00Z","event":"x","blob":blob})
        })
        .collect();
    let dir = Dir::events(&rows);
    let config = dir.config();
    compact(&config);
    let parts = dir.0.join("events/parquet/dt=2026-03-01");
    let file: u64 = fs::read_dir(parts)
        .unwrap()
        .map(|e| e.unwrap().metadata().unwrap().len())
        .sum();
    let text: u64 = rows
        .iter()
        .map(|r| r["blob"].as_str().unwrap().len() as u64)
        .sum();
    let query = wire(
        json!({"kind":"aggregate","select":[{"fn":"count","as":"n"}],
        "filter":{"field":"blob","op":"ne","value":""}}),
    );
    for workers in [1, 2] {
        let held = charged(&config, &query, workers) - reserved(&dir, workers, MB, 1024);
        // The file, its text and half again, and a batch of rows.
        assert!(
            held >= file + text + text / 2,
            "{workers}: {held} {file} {text}"
        );
        assert!(held <= 8 * (file + text), "{workers}: {held} {file} {text}");
    }
}
