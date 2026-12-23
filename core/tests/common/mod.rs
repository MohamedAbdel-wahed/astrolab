//! Shared by the compaction read tests: a temporary store, the queries, and sample data.
#![allow(dead_code)] // Each test binary uses its own part.
use astrolab::{
    clock::FixedClock,
    compact::manifest::{Compaction, Manifest, Part},
    config::{Config, OnInvalidMoney, SourceConfig},
    exec::{self, FirstSeenIndex},
    limits::CancellationToken,
    plan,
    spec::{self, Ident},
    timestamp::Timestamp,
};
use proptest::prelude::*;
use serde_json::{Value, json};
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

pub const NOW: &str = "2026-01-10T00:00:00Z";
static NEXT: AtomicU64 = AtomicU64::new(0);

/// A temporary directory holding a storage root (which it does not create).
pub struct Store {
    pub dir: PathBuf,
    pub config: Config,
}
impl Drop for Store {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}
impl Store {
    pub fn new() -> Self {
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
    pub fn root(&self) -> PathBuf {
        PathBuf::from(&self.config.storage.root)
    }
    pub fn raw(&self, dt: &str, writer: &str) -> PathBuf {
        self.root()
            .join(format!("events/raw/dt={dt}/events-{writer}.ndjson"))
    }
    pub fn append(&self, dt: &str, writer: &str, text: &str) {
        let path = self.raw(dt, writer);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut all = fs::read_to_string(&path).unwrap_or_default();
        all.push_str(text);
        fs::write(path, all).unwrap();
    }
    pub fn lines(&self, dt: &str, writer: &str, rows: &[Value]) {
        let text: String = rows.iter().map(|r| format!("{r}\n")).collect();
        self.append(dt, writer, &text);
    }
    pub fn part(&self, part: &Part) -> PathBuf {
        self.root()
            .join(format!("events/parquet/dt={}/{}", part.dt, part.name))
    }
    pub fn manifest(&self) -> Manifest {
        Manifest::load(&self.root()).unwrap()
    }
    pub fn commit(&self, manifest: &Manifest) {
        Compaction::begin(&self.root())
            .unwrap()
            .commit(manifest)
            .unwrap();
    }
    pub fn raw_files(&self) -> Vec<(String, String, PathBuf)> {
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
    /// What prune does after a full compaction.
    pub fn remove_raw(&self) {
        fs::remove_dir_all(self.root().join("events/raw")).unwrap();
    }
    pub fn plan(&self, wire: &Value, now: &str) -> Result<plan::Plan, astrolab::Error> {
        let spec = spec::from_slice(&serde_json::to_vec(wire).unwrap()).unwrap();
        plan::build(&spec, &self.config, &FixedClock::parse(now).unwrap())
    }
    pub fn query_at(&self, wire: &Value, now: &str) -> Value {
        answer(self.plan(wire, now))
    }
    pub fn query(&self, wire: &Value) -> Value {
        self.query_at(wire, NOW)
    }
    pub fn answers(&self) -> Vec<Value> {
        queries().iter().map(|q| self.query(q)).collect()
    }
}

pub struct Index;
impl FirstSeenIndex for Index {
    fn first_seen(&self, _: &Ident, _: &Ident, _: &Value) -> Option<Timestamp> {
        Timestamp::parse("2026-01-01T00:00:00Z").ok()
    }
}

/// The whole answer but its duration, or the whole error.
pub fn answer(plan: Result<plan::Plan, astrolab::Error>) -> Value {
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

pub fn wire(query: Value) -> Value {
    json!({"spec_version":"1.0","source":{"kind":"events"},
        "time":{"from":"2026-01-01T00:00:00Z","to":"2026-01-05T00:00:00Z"},"query":query})
}

/// Every analysis that runs today, with and without filters, groups and money.
pub fn queries() -> Vec<Value> {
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

pub fn row(day: u32, second: u32, event: &str, user: &str) -> Value {
    json!({"ts":format!("2026-01-{day:02}T00:00:{second:02}Z"),"event":event,"user_id":user,
        "city":"Cairo","v":0.1,"amount":10})
}

/// Two days, three writers (whose file order differs from their id order), mixed types, float sums
/// that depend on order, money that is wrong, malformed and blank lines.
pub fn sample(store: &Store) {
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

pub fn money(store: &mut Store, policy: OnInvalidMoney) {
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

pub const POLICIES: [OnInvalidMoney; 3] = [
    OnInvalidMoney::Error,
    OnInvalidMoney::SkipRecord,
    OnInvalidMoney::Null,
];

pub fn any_line() -> impl Strategy<Value = (u32, usize, String)> {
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
