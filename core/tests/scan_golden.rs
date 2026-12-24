//! The oracle for the scan: several thousand seeded random queries over random event stores (raw,
//! compacted, partly compacted) and nginx logs, with each answer's digest pinned in
//! `data/scan_golden.txt`. The digests were written by the serial, one-row-at-a-time scan, so any
//! change to an answer, a `meta` count, a warning or an error shows up here.
//!
//! `ASTROLAB_BLESS=1 cargo test --test scan_golden -- --nocapture` prints a new digest file.
//! `ASTROLAB_CASE=<n>` prints case `n` whole.
use astrolab::{
    clock::FixedClock,
    compact::run,
    config::{Config, OnInvalidMoney, SourceConfig},
    exec,
    limits::CancellationToken,
    plan,
    spec::{self, Ident},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

const NOW: &str = "2026-03-20T00:00:00Z";
const CASES_PER_STORE: usize = 150;

/// xorshift64*: the corpus must be the same in every build.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }
    fn pick<'a, T>(&mut self, of: &'a [T]) -> &'a T {
        &of[self.below(of.len() as u64) as usize]
    }
}

struct Dir(PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn temp(name: &str) -> Dir {
    // The tests run side by side.
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let path = std::env::temp_dir().join(format!(
        "astrolab-golden-{}-{}-{name}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir(&path).unwrap();
    Dir(path)
}

/// How much of each kind of trouble a data set holds.
#[derive(Clone, Copy)]
struct Flavour {
    /// Percent of values with the wrong type.
    odd: u64,
    /// Percent of money values that are not exact integers.
    bad_money: u64,
    /// Length of the now-and-then very long text.
    long: usize,
}

fn value(r: &mut Rng, odd: u64, usual: Value) -> Option<Value> {
    if r.chance(8) {
        return None;
    }
    if r.chance(6) {
        return Some(Value::Null);
    }
    if r.chance(odd) {
        let text = r.pick(&["7", "two", ""]).to_string();
        return Some(match r.below(5) {
            0 => json!(text),
            1 => json!(true),
            2 => json!({"a": 1}),
            3 => json!([1, "a"]),
            _ => json!(2.5),
        });
    }
    Some(usual)
}

fn stamp(r: &mut Rng, day: u64) -> String {
    let (h, m, s) = (r.below(24), r.below(60), r.below(60));
    let fraction = if r.chance(20) {
        format!(".{:03}", r.below(1000))
    } else {
        String::new()
    };
    let zone = *r.pick(&["Z", "Z", "Z", "+00:00", "+02:00", "-03:30"]);
    format!("2026-03-{day:02}T{h:02}:{m:02}:{s:02}{fraction}{zone}")
}

fn event_line(r: &mut Rng, day: u64, seq: u64, writer: &str, f: Flavour) -> String {
    if r.chance(2) {
        return r
            .pick(&[
                "not json",
                "",
                "{\"ts\":\"2026-03-01T00:00:00Z\"}",
                "[1]",
                "{\"ts\":\"yesterday\",\"event\":\"a\"}",
            ])
            .to_string();
    }
    let mut line = serde_json::Map::new();
    line.insert("ts".into(), json!(stamp(r, day)));
    line.insert(
        "event".into(),
        json!(r.pick(&["view", "cart", "paid", "signup"])),
    );
    if r.chance(85) {
        line.insert("user_id".into(), json!(format!("u{}", r.below(40))));
    }
    if r.chance(50) {
        line.insert("session_id".into(), json!(format!("s{}", r.below(60))));
    }
    if r.chance(95) {
        line.insert("writer_id".into(), json!(writer));
        line.insert("ingest_seq".into(), json!(seq));
    }
    let city = json!(r.pick(&["Cairo", "Giza", "Alexandria", "Aswan", ""]));
    let v = if r.chance(50) {
        json!(r.below(200) as i64 - 100)
    } else {
        json!(*r.pick(&[0.1, 0.2, 0.3, 1e16, -1e16, 7.25, 3.0]))
    };
    let amount = if r.chance(f.bad_money) {
        r.pick(&[json!("450"), json!(4.5), json!(true)]).clone()
    } else {
        json!(r.below(100_000) as i64)
    };
    let ok = json!(r.chance(50));
    let later = (day + r.below(3)).clamp(1, 28);
    let paid_at = json!(stamp(r, later));
    for (name, value) in [
        ("city", value(r, f.odd, city)),
        ("v", value(r, f.odd, v)),
        ("amount", value(r, 0, amount)),
        ("ok", value(r, f.odd, ok)),
        ("paid_at", value(r, f.odd, paid_at)),
    ] {
        if let Some(value) = value {
            line.insert(name.into(), value);
        }
    }
    let tag = format!("t{}", r.below(5));
    line.insert("ctx".into(), json!({"tag": tag, "n": r.below(4)}));
    if f.long > 0 && r.chance(30) {
        let letter = r.pick(&["a", "b", "c"]);
        line.insert("blob".into(), json!(letter.repeat(f.long)));
    }
    Value::Object(line).to_string()
}

fn nginx_line(r: &mut Rng, day: u64, f: Flavour) -> String {
    if r.chance(2) {
        return r
            .pick(&["garbage", "", "1.2.3.4 - - [bad] \"GET / HTTP/1.1\" 200"])
            .to_string();
    }
    let path = match r.below(6) {
        0 => format!("/users/{}", r.below(50)),
        1 => format!("/orders/{}/items/{}", r.below(9), r.below(9)),
        2 => "/".to_owned(),
        3 => format!("/search?q={}", r.below(9)),
        4 => "/health".to_owned(),
        _ => format!("/users/{}?x=1", r.below(5)),
    };
    let status = *r.pick(&["200", "200", "200", "201", "404", "500", "-"]);
    let bytes = if r.chance(5) {
        "-".to_owned()
    } else {
        r.below(5000).to_string()
    };
    let took = if r.chance(f.odd) {
        "-".to_owned()
    } else {
        format!("{}.{:03}", r.below(3), r.below(1000))
    };
    let agent = if f.long > 0 && r.chance(30) {
        "x".repeat(f.long)
    } else {
        r.pick(&["curl/8", "Mozilla/5.0 (X11)", "-"]).to_string()
    };
    format!(
        "10.0.{}.{} - {} [{day:02}/Mar/2026:{:02}:{:02}:{:02} {}] \"{} {path} HTTP/1.1\" {status} {bytes} \"-\" \"{agent}\" {took}",
        r.below(3),
        r.below(30),
        r.pick(&["-", "-", "alice", "bob"]),
        r.below(24),
        r.below(60),
        r.below(60),
        r.pick(&["+0000", "+0000", "+0200", "-0330"]),
        r.pick(&["GET", "GET", "POST", "DELETE"]),
    )
}

/// One data set to query.
struct Data {
    dir: Dir,
    config: Config,
    nginx: bool,
}

fn base(dir: &Dir) -> Config {
    let mut config = Config::default();
    config.storage.root = dir.0.join("root").to_str().unwrap().to_owned();
    config.limits.max_concurrent_queries = 1000;
    config.limits.timeout_ms = 600_000;
    config
}

/// Days 1 to 4, three writers; `compacted` compacts everything, then appends a raw tail.
fn events(name: &str, seed: u64, lines: u64, f: Flavour, compacted: bool) -> Data {
    let dir = temp(name);
    let config = base(&dir);
    let mut r = Rng(seed);
    let write = |r: &mut Rng, lines: u64, seq: &mut u64| {
        for day in 1..=4 {
            for writer in ["a", "a-b", "b"] {
                let path = dir.0.join(format!(
                    "root/events/raw/dt=2026-03-{day:02}/events-{writer}.ndjson"
                ));
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                let mut text = fs::read_to_string(&path).unwrap_or_default();
                for _ in 0..lines {
                    *seq += 1;
                    text.push_str(&event_line(r, day, *seq, writer, f));
                    text.push('\n');
                }
                fs::write(path, text).unwrap();
            }
        }
    };
    let mut seq = 0;
    write(&mut r, lines, &mut seq);
    if compacted {
        run::run_with_hook(&config, &CancellationToken::default(), 100, &mut |_| Ok(())).unwrap();
        write(&mut r, lines / 5, &mut seq);
    }
    Data {
        dir,
        config,
        nginx: false,
    }
}

fn nginx(name: &str, seed: u64, lines: u64, f: Flavour) -> Data {
    let dir = temp(name);
    let mut config = base(&dir);
    let mut r = Rng(seed);
    for (file, day) in [("access.log.1", 2), ("access.log", 3)] {
        let text: String = (0..lines)
            .map(|_| nginx_line(&mut r, day, f) + "\n")
            .collect();
        fs::write(dir.0.join(file), text).unwrap();
    }
    match config
        .sources
        .get_mut(&Ident::new("nginx").unwrap())
        .unwrap()
    {
        SourceConfig::Logs { base_dir, .. } => *base_dir = dir.0.to_str().unwrap().to_owned(),
        _ => unreachable!(),
    }
    Data {
        dir,
        config,
        nginx: true,
    }
}

fn scalar(r: &mut Rng, field: &str) -> Value {
    if r.chance(10) {
        return r
            .pick(&[json!("Cairo"), json!(3), json!(true), json!(0.1)])
            .clone();
    }
    match field {
        "city" => json!(r.pick(&["Cairo", "Giza", "A"])),
        "event" => json!(r.pick(&["paid", "view"])),
        "v" | "amount" => r
            .pick(&[json!(0), json!(50), json!(0.2), json!(-3)])
            .clone(),
        "ok" => json!(r.chance(50)),
        "ctx.tag" => json!(r.pick(&["t1", "t3"])),
        "ctx.n" => json!(r.below(4)),
        "user_id" => json!(format!("u{}", r.below(10))),
        "status" => json!(*r.pick(&[200, 404, 500])),
        "body_bytes_sent" => json!(r.below(4000)),
        "request_time" => json!(*r.pick(&[0.5, 1.0, 2.25])),
        "endpoint" => json!(r.pick(&["/users/:id", "(other)"])),
        "method" => json!(r.pick(&["GET", "POST"])),
        "path" => json!(r.pick(&["/", "/health", "/users/1"])),
        "remote_user" => json!("alice"),
        "ts" => json!("2026-03-02T12:00:00Z"),
        "time_local" => json!("2026-03-02T12:00:00+00:00"),
        _ => json!("x"),
    }
}

fn fields(nginx: bool) -> &'static [&'static str] {
    if nginx {
        &[
            "endpoint",
            "status",
            "request_time",
            "body_bytes_sent",
            "method",
            "path",
            "remote_user",
            "remote_addr",
            "time_local",
            "nothing",
        ]
    } else {
        &[
            "city",
            "v",
            "amount",
            "ok",
            "ctx.tag",
            "ctx.n",
            "user_id",
            "event",
            "ts",
            "paid_at",
            "session_id",
            "blob",
            "nothing",
        ]
    }
}

fn filter(r: &mut Rng, nginx: bool, depth: u32) -> Value {
    if depth < 2 && r.chance(30) {
        let children: Vec<Value> = (0..1 + r.below(3))
            .map(|_| filter(r, nginx, depth + 1))
            .collect();
        return match r.below(3) {
            0 => json!({"all": children}),
            1 => json!({"any": children}),
            _ => json!({"not": children[0]}),
        };
    }
    let field = *r.pick(fields(nginx));
    let op = *r.pick(&[
        "eq",
        "ne",
        "lt",
        "lte",
        "gt",
        "gte",
        "contains",
        "starts_with",
        "ends_with",
        "in",
        "not_in",
        "between",
        "is_null",
        "is_not_null",
    ]);
    match op {
        "is_null" | "is_not_null" => json!({"field": field, "op": op}),
        "in" | "not_in" => {
            let values = [scalar(r, field), scalar(r, field)];
            json!({"field": field, "op": op, "values": values})
        }
        "between" => {
            let (low, high) = (scalar(r, field), scalar(r, field));
            json!({"field": field, "op": op, "low": low, "high": high})
        }
        "contains" | "starts_with" | "ends_with" => {
            json!({"field": field, "op": op, "value": r.pick(&["a", "/u", "C", "0"])})
        }
        _ => {
            let value = scalar(r, field);
            json!({"field": field, "op": op, "value": value})
        }
    }
}

fn measure(r: &mut Rng, nginx: bool, alias: &str, only_counts: bool) -> Value {
    let numeric: &[&str] = if nginx {
        &["request_time", "body_bytes_sent", "status"]
    } else {
        &["v", "v", "amount", "ctx.n"]
    };
    let function = if only_counts {
        *r.pick(&["count", "sum"])
    } else {
        *r.pick(&[
            "count",
            "sum",
            "avg",
            "min",
            "max",
            "quantile",
            "count_distinct",
        ])
    };
    let mut m = json!({"fn": function, "as": alias});
    if function != "count" {
        let field = if function == "count_distinct" || r.chance(3) {
            *r.pick(fields(nginx))
        } else {
            *r.pick(numeric)
        };
        m["field"] = json!(field);
    }
    if function == "quantile" {
        m["q"] = json!(*r.pick(&[0.5, 0.95, 0.99, 0.0, 1.0]));
    }
    if r.chance(20) {
        m["filter"] = filter(r, nginx, 1);
    }
    m
}

fn dimensions(r: &mut Rng, nginx: bool) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    for _ in 0..r.below(3) {
        let field = *r.pick(fields(nginx));
        if out.iter().all(|d| d["field"] != json!(field)) {
            out.push(json!({"field": field}));
        }
    }
    out
}

fn case(r: &mut Rng, nginx: bool) -> Value {
    let from_day = 1 + r.below(3);
    let to_day = from_day + 1 + r.below(3);
    let zone = *r.pick(&[
        "UTC",
        "UTC",
        "Africa/Cairo",
        "America/New_York",
        "Asia/Kolkata",
    ]);
    let mut time = json!({
        "from": format!("2026-03-{from_day:02}T00:00:00Z"),
        "to": format!("2026-03-{to_day:02}T{:02}:00:00Z", r.below(24)),
        "timezone": zone,
    });
    let source = if nginx {
        json!({"kind": "logs", "name": "nginx"})
    } else {
        json!({"kind": "events"})
    };
    if !nginx && r.chance(8) {
        time["field"] = json!("paid_at");
    }
    let kind = r.below(10);
    let mut query;
    if kind < 5 {
        if r.chance(45) {
            time["bucket"] = json!(*r.pick(&["hour", "day", "week", "month", "fifteen_minutes"]));
        }
        let select: Vec<Value> = (0..1 + r.below(4))
            .map(|i| measure(r, nginx, &format!("m{i}"), false))
            .collect();
        query = json!({"kind": "aggregate", "select": select});
        let by = dimensions(r, nginx);
        if !by.is_empty() {
            query["group_by"] = json!(by);
        }
        if r.chance(20) {
            query["order_by"] = json!([{"key": "m0", "dir": *r.pick(&["asc", "desc"])}]);
            query["limit"] = json!(1 + r.below(30));
        }
        if !nginx && r.chance(30) {
            query["events"] = json!(["paid", "view"]);
        }
    } else if kind < 7 {
        let mode = *r.pick(&["tumbling", "sliding"]);
        let mut m = measure(r, nginx, "n", mode == "sliding");
        if m["fn"] == "quantile" {
            m = json!({"fn": "count", "as": "n"});
        }
        query = json!({"kind": "threshold", "measure": m, "window_mode": mode,
            "window_seconds": *r.pick(&[60, 3600, 86400]), "op": *r.pick(&["gt", "gte", "lt"]),
            "value": *r.pick(&[0, 1, 5, 1000])});
        query["group_by"] = json!(dimensions(r, nginx));
        if query["group_by"].as_array().unwrap().is_empty() {
            query["group_by"] = json!([{"field": if nginx { "remote_addr" } else { "city" }}]);
        }
    } else if kind < 9 {
        let steps: Vec<Value> = (0..2 + r.below(2))
            .map(|_| {
                let mut step = json!({"event": *r.pick(&["view", "cart", "paid"])});
                if r.chance(15) {
                    step["filter"] = filter(r, nginx, 1);
                }
                step
            })
            .collect();
        query = json!({"kind": "funnel", "steps": steps,
            "identity": *r.pick(&["user_id", "session_id", "city"]),
            "within_seconds": *r.pick(&[600, 86400, 172800])});
        if r.chance(30) {
            query["group_by"] = json!([{"field": "city"}]);
        }
    } else {
        query = json!({"kind": "retention", "identity": *r.pick(&["user_id", "session_id", "city"]),
            "cohort_event": *r.pick(&["signup", "view"]), "return_event": *r.pick(&["view", "paid"]),
            "cohort_bucket": *r.pick(&["day", "week"]), "offsets": [0, 1, 2]});
    }
    if r.chance(35) {
        query["filter"] = filter(r, nginx, 0);
    }
    let mut wire = json!({"spec_version": "1.0", "source": source, "time": time, "query": query});
    // No memory ceiling (an estimate that may improve) and no state ceiling beside a quantile.
    if r.chance(8) {
        let limit = *r.pick(&[
            "max_rows_scanned",
            "max_group_cardinality",
            "max_result_rows",
            "max_distinct_states",
        ]);
        if limit != "max_distinct_states" || !wire.to_string().contains("quantile") {
            wire["limits"] = json!({limit: *r.pick(&[1, 7, 300, 700, 1500])});
        }
    }
    wire
}

fn answer(data: &Data, wire: &Value, tune: &dyn Fn(&mut plan::Plan)) -> Value {
    let result = spec::from_slice(wire.to_string().as_bytes()).and_then(|spec| {
        let mut plan = plan::build(&spec, &data.config, &FixedClock::parse(NOW).unwrap())?;
        tune(&mut plan);
        exec::execute(&plan, CancellationToken::default(), None)
    });
    match result {
        Ok(result) => {
            let mut out = serde_json::to_value(result).unwrap();
            out["meta"].as_object_mut().unwrap().remove("duration_ms");
            assert_eq!(out["meta"]["engine_version"], astrolab::ENGINE_VERSION);
            // The release the digests were taken with: a new number is not another answer.
            out["meta"]["engine_version"] = json!("0.1.0");
            out
        }
        Err(error) => json!({"error": serde_json::to_value(error).unwrap()}),
    }
}

fn corpus() -> Vec<Data> {
    let clean = Flavour {
        odd: 0,
        bad_money: 0,
        long: 0,
    };
    let dirty = Flavour {
        odd: 1,
        bad_money: 1,
        long: 0,
    };
    let long = Flavour {
        odd: 0,
        bad_money: 0,
        long: 6000,
    };
    let mut out = vec![
        events("raw", 11, 130, clean, false),
        events("raw-dirty", 12, 130, dirty, false),
        events("packed", 13, 130, clean, true),
        events("packed-dirty", 14, 130, dirty, true),
        events("packed-long", 15, 90, long, true),
        nginx("nginx", 16, 900, clean),
        nginx("nginx-long", 17, 700, long),
    ];
    for (data, policy) in [(1, OnInvalidMoney::Null), (3, OnInvalidMoney::SkipRecord)] {
        match out[data]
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
    }
    out
}

fn digest(answer: &Value) -> String {
    Sha256::digest(answer.to_string().as_bytes())[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[test]
fn answers_are_those_of_the_serial_scan() {
    let golden = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/scan_golden.txt");
    let bless = std::env::var_os("ASTROLAB_BLESS").is_some();
    let show: Option<usize> = std::env::var("ASTROLAB_CASE")
        .ok()
        .and_then(|s| s.parse().ok());
    let pinned = fs::read_to_string(golden).unwrap_or_default();
    let mut pinned = pinned.lines();
    let (mut at, mut good, mut wrong) = (0, 0, Vec::new());
    let mut r = Rng(0x5eed);
    for data in corpus() {
        assert!(data.dir.0.is_dir());
        for _ in 0..CASES_PER_STORE {
            let wire = case(&mut r, data.nginx);
            let got = answer(&data, &wire, &|_| {});
            let error = got.get("error").map(|e| e["code"].to_string());
            good += usize::from(error.is_none());
            let line = digest(&got);
            if show == Some(at) {
                println!("case {at}: {wire}\n{got}");
            }
            if bless {
                println!("GOLDEN {line}");
            } else if pinned.next() != Some(line.as_str()) {
                wrong.push((at, wire, error));
            }
            at += 1;
        }
    }
    println!("{good} of {at} cases gave rows");
    assert!(
        good * 2 > at,
        "too few cases reach an answer: {good} of {at}"
    );
    assert!(
        wrong.is_empty(),
        "{} answers changed, first: {:?}",
        wrong.len(),
        wrong.first()
    );
}

/// The same queries cut into tiny tasks on several threads, and on one, say the same.
#[test]
fn threads_and_task_size_change_nothing() {
    let mut r = Rng(0xfeed);
    let mut answered = 0;
    for data in corpus() {
        for _ in 0..40 {
            let wire = case(&mut r, data.nginx);
            let serial = answer(&data, &wire, &|p| p.set_scan(1, 1 << 20));
            answered += usize::from(serial.get("error").is_none());
            for (workers, chunk) in [(2, 700), (3, 4096), (4, 1 << 18)] {
                let parallel = answer(&data, &wire, &|p| p.set_scan(workers, chunk));
                assert_eq!(parallel, serial, "{workers} workers, {chunk} bytes: {wire}");
            }
        }
    }
    assert!(answered > 100, "{answered}");
}
