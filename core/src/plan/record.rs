use crate::{
    parsers::{LogRecord, ndjson::EventRecord, nginx::NginxRecord},
    timestamp::Timestamp,
};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// A projected source record. JSON domains are retained without coercion.
#[derive(Debug, Clone)]
pub struct Record {
    /// Timestamp used by this query, in UTC microseconds.
    pub timestamp: i64,
    /// Stable event ordering within a timestamp.
    pub writer_id: String,
    /// Per-writer ingest order, or source line order for legacy input without a sequence.
    pub ingest_seq: u64,
    pub(crate) fields: BTreeMap<String, Value>,
}
impl Record {
    /// Looks up a projected field; absent fields are null.
    pub fn get(&self, name: &str) -> &Value {
        self.fields.get(name).unwrap_or(&Value::Null)
    }
    pub(crate) fn bytes(&self) -> u64 {
        256 + self.writer_id.capacity() as u64
            + self
                .fields
                .iter()
                .map(|(k, v)| 192 + k.capacity() as u64 + json_bytes(v))
                .sum::<u64>()
    }
}
pub(crate) fn json_bytes(v: &Value) -> u64 {
    match v {
        Value::String(s) => 64 + s.capacity() as u64,
        Value::Array(a) => 64 + a.capacity() as u64 * 64 + a.iter().map(json_bytes).sum::<u64>(),
        Value::Object(m) => {
            64 + m
                .iter()
                .map(|(k, v)| 192 + k.capacity() as u64 + json_bytes(v))
                .sum::<u64>()
        }
        _ => 64,
    }
}
pub(crate) fn lookup<'a>(map: &'a Map<String, Value>, field: &str) -> &'a Value {
    let mut segments = field.split('.');
    let mut value = map
        .get(segments.next().unwrap_or(""))
        .unwrap_or(&Value::Null);
    for segment in segments {
        value = value.get(segment).unwrap_or(&Value::Null);
    }
    value
}
pub(crate) fn event_map(r: EventRecord) -> Map<String, Value> {
    let mut m = r.props;
    m.insert("ts".into(), Value::String(r.ts.to_string()));
    m.insert("event".into(), Value::String(r.event));
    for (key, v) in [
        ("user_id", r.user_id),
        ("session_id", r.session_id),
        ("anon_id", r.anon_id),
        ("writer_id", r.writer_id),
    ] {
        m.insert(key.into(), v.map(Value::String).unwrap_or(Value::Null));
    }
    m.insert(
        "ingest_seq".into(),
        r.ingest_seq.map(Value::from).unwrap_or(Value::Null),
    );
    m
}
pub(crate) fn log_map(r: LogRecord) -> Map<String, Value> {
    let mut m = r.fields;
    m.insert("ts".into(), Value::String(r.ts.to_string()));
    for (key, v) in [
        ("level", r.level),
        ("channel", r.channel),
        ("message", r.message),
    ] {
        m.insert(key.into(), v.map(Value::String).unwrap_or(Value::Null));
    }
    m.insert("context".into(), r.context.unwrap_or(Value::Null));
    m
}
pub(crate) fn nginx_map(r: NginxRecord) -> Map<String, Value> {
    r.to_json_map()
}
pub(crate) fn timestamp(map: &Map<String, Value>, field: &str) -> Option<i64> {
    lookup(map, field)
        .as_str()
        .and_then(|s| Timestamp::parse(s).ok())
        .map(|t| t.micros())
}

#[cfg(test)]
mod tests {
    use super::event_map;
    use crate::{
        compact::parquet::{decode, encode},
        parsers::ndjson::EventRecord,
        spec::Ident,
        timestamp::Timestamp,
    };

    /// Compaction must not change what a query sees: `ts` reaches queries as text.
    #[test]
    fn a_compacted_event_maps_to_the_same_columns() {
        let rows: Vec<EventRecord> = [
            "2026-11-04T09:15:00Z",
            "2026-11-04T09:15:00+00:00",
            "2026-11-04T11:15:00+02:00",
            "1969-12-31T20:29:59.5-03:30",
        ]
        .iter()
        .map(|ts| EventRecord {
            ts: Timestamp::parse(ts).unwrap(),
            event: "order_paid".into(),
            user_id: Some("u1".into()),
            session_id: None,
            anon_id: None,
            writer_id: Some("w1".into()),
            ingest_seq: Some(7),
            props: serde_json::from_str(r#"{"city":"Cairo","amount":10000,"note":null}"#).unwrap(),
        })
        .collect();
        let source = Ident::new("app").unwrap();
        let back = decode(&source, &encode(&source, &rows).unwrap()).unwrap();
        let maps = |rows: Vec<EventRecord>| rows.into_iter().map(event_map).collect::<Vec<_>>();
        assert_eq!(maps(back), maps(rows));
    }
}
