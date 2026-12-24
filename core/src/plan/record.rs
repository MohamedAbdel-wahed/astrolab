use crate::{
    parsers::{LogRecord, ndjson::EventRecord, nginx::NginxRecord, nginx_error},
    timestamp::Timestamp,
};
use serde_json::{Map, Value};
use std::sync::Arc;

/// A projected source record. JSON domains are retained without coercion.
#[derive(Debug, Clone)]
pub struct Record {
    /// Timestamp used by this query, in UTC microseconds.
    pub timestamp: i64,
    /// Stable event ordering within a timestamp.
    pub writer_id: String,
    /// Per-writer ingest order, or source line order for legacy input without a sequence.
    pub ingest_seq: u64,
    /// The query's field names, shared by every record of a scan.
    pub(crate) names: Arc<[String]>,
    /// One value per name. The query's own time field is null unless the query reads it.
    pub(crate) values: Vec<Value>,
    /// What this record is charged to the memory limit.
    pub(crate) bytes: u64,
}
impl Record {
    /// Looks up a projected field; absent fields are null.
    pub fn get(&self, name: &str) -> &Value {
        self.names
            .iter()
            .position(|n| n == name)
            .and_then(|i| self.values.get(i))
            .unwrap_or(&Value::Null)
    }
    pub(crate) fn bytes(&self) -> u64 {
        self.bytes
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
/// How long `ts` is as text, without writing it.
pub(super) fn text_len(ts: &Timestamp) -> u64 {
    let micros = ts.micros();
    let mut fraction = micros.rem_euclid(1_000_000);
    let mut digits = 0;
    if fraction != 0 {
        digits = 7;
        while fraction % 10 == 0 {
            fraction /= 10;
            digits -= 1;
        }
    }
    // `YYYY-MM-DDTHH:MM:SS`, the fraction, then `Z` or `+hh:mm`.
    19 + digits + ts.stored_offset().map_or(1, |_| 6)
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
/// What `lookup` finds in [`event_map`] of the same event, without building the map.
pub(super) fn event_value(r: &EventRecord, field: &str) -> Value {
    let mut segments = field.split('.');
    let head = segments.next().unwrap_or("");
    let text = |v: &Option<String>| v.as_ref().map(|v| Value::String(v.clone()));
    let column = match head {
        "ts" => Some(Some(Value::String(r.ts.to_string()))),
        "event" => Some(Some(Value::String(r.event.clone()))),
        "user_id" => Some(text(&r.user_id)),
        "session_id" => Some(text(&r.session_id)),
        "anon_id" => Some(text(&r.anon_id)),
        "writer_id" => Some(text(&r.writer_id)),
        "ingest_seq" => Some(r.ingest_seq.map(Value::from)),
        _ => None,
    };
    match column {
        // A column is a scalar: nothing is below it.
        Some(value) => match segments.next() {
            None => value.unwrap_or(Value::Null),
            Some(_) => Value::Null,
        },
        None => {
            let mut value = r.props.get(head).unwrap_or(&Value::Null);
            for segment in segments {
                value = value.get(segment).unwrap_or(&Value::Null);
            }
            value.clone()
        }
    }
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
pub(crate) fn nginx_error_map(r: nginx_error::NginxErrorRecord) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("ts".into(), Value::String(r.ts.to_string()));
    m.insert("level".into(), r.level.into());
    m.insert("channel".into(), nginx_error::CHANNEL.into());
    m.insert("message".into(), Value::String(r.message));
    for (key, v) in [
        ("ip", r.ip),
        ("server", r.server),
        ("method", r.method),
        ("path", r.path),
        ("endpoint", r.endpoint),
        ("target", r.target),
        ("protocol", r.protocol),
        ("upstream", r.upstream),
        ("host", r.host),
        ("referer", r.referer),
    ] {
        m.insert(key.into(), v.map(Value::String).unwrap_or(Value::Null));
    }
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
    use super::{event_map, event_value, lookup, text_len};
    use crate::{
        compact::parquet::{decode, encode},
        parsers::ndjson::EventRecord,
        spec::Ident,
        timestamp::Timestamp,
    };

    fn rows() -> Vec<EventRecord> {
        [
            "2026-11-04T09:15:00Z",
            "2026-11-04T09:15:00+00:00",
            "2026-11-04T11:15:00.5+02:00",
            "1969-12-31T20:29:59.000001-03:30",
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
            props: serde_json::from_str(
                r#"{"city":"Cairo","amount":10000,"note":null,"ctx":{"tag":"a","l":[1]}}"#,
            )
            .unwrap(),
        })
        .collect()
    }

    /// Compaction must not change what a query sees: `ts` reaches queries as text.
    #[test]
    fn a_compacted_event_maps_to_the_same_columns() {
        let source = Ident::new("app").unwrap();
        let back = decode(&source, &encode(&source, &rows()).unwrap()).unwrap();
        let maps = |rows: Vec<EventRecord>| rows.into_iter().map(event_map).collect::<Vec<_>>();
        assert_eq!(maps(back), maps(rows()));
    }

    #[test]
    fn a_value_read_from_the_event_is_the_one_its_map_holds() {
        let names = [
            "ts",
            "event",
            "user_id",
            "session_id",
            "writer_id",
            "ingest_seq",
            "user_id.x",
            "city",
            "note",
            "missing",
            "ctx",
            "ctx.tag",
            "ctx.l",
            "ctx.tag.x",
        ];
        for row in rows() {
            let map = event_map(row.clone());
            for name in names {
                assert_eq!(event_value(&row, name), *lookup(&map, name), "{name}");
            }
            assert_eq!(text_len(&row.ts), row.ts.to_string().len() as u64);
        }
    }
}
