use astrolab::{
    Error,
    clock::FixedClock,
    config::Config,
    exec,
    limits::CancellationToken,
    paths::SourceDir,
    plan::{self, Input},
    result::QueryResult,
    spec::{self, Ident},
};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};
pub static QUERIES: std::sync::Mutex<()> = std::sync::Mutex::new(());
static NEXT: AtomicU64 = AtomicU64::new(0);
pub struct Data(pub PathBuf);
impl Data {
    pub fn new(rows: &[Value]) -> Self {
        Self::text(&rows.iter().map(|r| format!("{r}\n")).collect::<String>())
    }
    pub fn text(s: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "astrolab-2c-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&path).unwrap();
        std::fs::write(path.join("events.ndjson"), s).unwrap();
        Self(path)
    }
    pub fn input(&self) -> Input {
        Input::Flat(
            SourceDir::open_dir(Ident::new("events").unwrap(), &self.0, "events.ndjson").unwrap(),
        )
    }
}
impl Drop for Data {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}
pub fn spec(query: Value) -> Value {
    json!({"spec_version":"1.0","source":{"kind":"events"},"time":{"from":"2026-01-01T00:00:00Z","to":"2026-01-03T00:00:00Z"},"query":query})
}
pub fn event(seconds: i64, event: &str, id: Value, props: Value) -> Value {
    let mut row = props.as_object().cloned().unwrap_or_default();
    row.insert(
        "ts".into(),
        json!(
            astrolab::timestamp::Timestamp::from_micros(
                1_767_225_600_000_000 + seconds * 1_000_000
            )
            .unwrap()
            .to_string()
        ),
    );
    row.insert("event".into(), json!(event));
    row.insert("user_id".into(), id);
    row.insert("ingest_seq".into(), json!(seconds.unsigned_abs() + 1));
    Value::Object(row)
}
pub fn run(rows: &[Value], wire: Value) -> Result<Value, Error> {
    run_config(rows, wire, Config::default(), "2026-01-05T00:00:00Z", None)
        .map(|r| serde_json::to_value(r).unwrap())
}
pub fn run_config(
    rows: &[Value],
    wire: Value,
    config: Config,
    now: &str,
    index: Option<&dyn exec::FirstSeenIndex>,
) -> Result<QueryResult, Error> {
    let _serial = QUERIES.lock().unwrap_or_else(|e| e.into_inner());
    let data = Data::new(rows);
    let spec = spec::from_slice(&serde_json::to_vec(&wire).unwrap())?;
    let p = plan::build_with_input(
        &spec,
        &config,
        &FixedClock::parse(now).unwrap(),
        data.input(),
    )?;
    exec::execute(&p, CancellationToken::default(), index)
}
pub fn aggregate(select: Value) -> Value {
    spec(json!({"kind":"aggregate","select":select}))
}
