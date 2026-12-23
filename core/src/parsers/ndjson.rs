//! The NDJSON event reader: one event per line, as ingest writes it and as the conformance
//! fixtures supply it (`input/events.ndjson`).
//!
//! # Record shape
//!
//! A **flat** JSON object. The reserved columns are `ts` (RFC 3339 string, required), `event`
//! (string, required), `user_id`, `session_id`, `anon_id` (strings, optional), `writer_id`
//! (string, optional) and `ingest_seq` (unsigned integer, optional). Every *other* member is a
//! property, whatever its type; [`EventRecord::props`] holds them. This is why ingest must refuse
//! a property named like a reserved column: in this layout it would be indistinguishable from the
//! column itself.
//!
//! # Rules a reader must know
//!
//! * A line is skipped, whole, if it is not a JSON object, is not valid UTF-8, has no valid `ts` or
//!   no `event`, or has a reserved column of the wrong type. A missing `user_id` is not an error:
//!   it is `None`, and funnel and retention count it as `skipped_null_identity` (decision D10).
//! * `ingest_seq` and `writer_id` may be absent (the fixtures omit `writer_id`); they are what
//!   gives equal timestamps a total order `(ts, writer_id, ingest_seq)` (decision D9).
//! * Money fields declared for the source are checked under `on_invalid_money` (section 11); a
//!   value is never routed through `f64`.
use super::{LineParser, MoneyPolicy, ParseStats, optional_string};
use crate::{Error, redact::MoneyCheck, timestamp::Timestamp};
use serde_json::{Map, Value};

/// One event read from an NDJSON file.
#[derive(Debug, Clone, PartialEq)]
pub struct EventRecord {
    /// Event time, UTC microseconds.
    pub ts: Timestamp,
    /// Event name.
    pub event: String,
    /// Identity columns.
    pub user_id: Option<String>,
    /// Identity columns.
    pub session_id: Option<String>,
    /// Identity columns.
    pub anon_id: Option<String>,
    /// The writer that assigned `ingest_seq`.
    pub writer_id: Option<String>,
    /// Per-writer monotonic sequence (decision D9).
    pub ingest_seq: Option<u64>,
    /// Every other member of the record: the event's properties.
    pub props: Map<String, Value>,
}

/// Reader for NDJSON event files.
#[derive(Debug, Clone)]
pub struct NdjsonParser {
    money: MoneyPolicy,
}
impl NdjsonParser {
    /// A reader that enforces `money` on each record's properties.
    pub fn new(money: MoneyPolicy) -> Self {
        Self { money }
    }

    fn parse(&self, line: &[u8], stats: &mut ParseStats) -> Result<Option<EventRecord>, Error> {
        if line.contains(&0) {
            return Ok(None);
        }
        let Some(Value::Object(mut obj)) = serde_json::from_slice::<Value>(line).ok() else {
            return Ok(None);
        };
        let Some(Value::String(ts)) = obj.remove("ts") else {
            return Ok(None);
        };
        let Ok(ts) = Timestamp::parse(&ts) else {
            return Ok(None);
        };
        let Some(Value::String(event)) = obj.remove("event") else {
            return Ok(None);
        };
        if event.is_empty() {
            return Ok(None);
        }
        let (Ok(user_id), Ok(session_id), Ok(anon_id), Ok(writer_id)) = (
            optional_string(&mut obj, "user_id"),
            optional_string(&mut obj, "session_id"),
            optional_string(&mut obj, "anon_id"),
            optional_string(&mut obj, "writer_id"),
        ) else {
            return Ok(None);
        };
        let ingest_seq = match obj.remove("ingest_seq") {
            None | Some(Value::Null) => None,
            Some(Value::Number(n)) => match n.as_u64() {
                Some(v) => Some(v),
                None => return Ok(None),
            },
            Some(_) => return Ok(None),
        };
        self.admit(
            EventRecord {
                ts,
                event,
                user_id,
                session_id,
                anon_id,
                writer_id,
                ingest_seq,
                props: obj,
            },
            stats,
        )
    }

    /// The rules for a line that has parsed as an event: the money policy. Also for events read
    /// back from compacted parts, which are stored without it.
    pub(crate) fn admit(
        &self,
        mut record: EventRecord,
        stats: &mut ParseStats,
    ) -> Result<Option<EventRecord>, Error> {
        Ok(self
            .check_money(&mut record.props, stats)?
            .then_some(record))
    }

    /// Applies the money policy to an event's properties, or to those of them it names; `false`
    /// if the event is to be left out.
    pub(crate) fn check_money(
        &self,
        props: &mut Map<String, Value>,
        stats: &mut ParseStats,
    ) -> Result<bool, Error> {
        match self.money.check(props)? {
            MoneyCheck::Clean => {}
            MoneyCheck::Nulled(n) => stats.money_nulled += u64::from(n),
            MoneyCheck::Skip => {
                stats.money_skipped += 1;
                return Ok(false);
            }
        }
        Ok(true)
    }
}

impl LineParser for NdjsonParser {
    type Record = EventRecord;
    fn parse_line(
        &self,
        line: &[u8],
        stats: &mut ParseStats,
    ) -> Result<Option<EventRecord>, Error> {
        self.parse(line, stats)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        config::OnInvalidMoney,
        parsers::{count_lines, parse_bytes},
        spec::Ident,
    };
    use serde_json::json;

    #[test]
    fn reads_the_fixture_shape() {
        let p = NdjsonParser::new(MoneyPolicy::none());
        let mut stats = ParseStats::default();
        let r = p
            .parse(
                br#"{"ts":"2026-11-04T09:15:00Z","event":"order_paid","user_id":"u1","city":"Cairo","amount":10000,"ingest_seq":7,"writer_id":"w1"}"#,
                &mut stats,
            )
            .unwrap()
            .unwrap();
        assert_eq!(r.event, "order_paid");
        assert_eq!(r.user_id.as_deref(), Some("u1"));
        assert_eq!(
            (r.ingest_seq, r.writer_id.as_deref()),
            (Some(7), Some("w1"))
        );
        assert_eq!(r.props.get("city"), Some(&json!("Cairo")));
        assert_eq!(r.props.get("amount"), Some(&json!(10000)));
        assert!(!r.props.contains_key("ts") && !r.props.contains_key("event"));
    }

    #[test]
    fn skips_without_aborting() {
        let p = NdjsonParser::new(MoneyPolicy::none());
        let data = b"{\"ts\":\"2026-11-04T09:15:00Z\",\"event\":\"a\"}\n\
not json at all\n\
{\"ts\":\"2026-11-04T09:15:00Z\"}\n\
{\"event\":\"a\"}\n\
{\"ts\":\"yesterday\",\"event\":\"a\"}\n\
{\"ts\":\"2026-11-04T09:15:00Z\",\"event\":\"a\",\"user_id\":5}\n\
{\"ts\":\"2026-11-04T09:15:00Z\",\"event\":\"a\",\"ingest_seq\":-1}\n\
{\"ts\":\"2026-11-04T09:15:00Z\",\"event\":\"b\"}\n";
        let stats = parse_bytes(data, &p, 1 << 20, |_| {}).unwrap();
        assert_eq!((stats.rows_scanned, stats.skipped_lines), (2, 6));
        assert_eq!(stats.lines_read(), count_lines(data));
    }

    #[test]
    fn money_policies() {
        let line = br#"{"ts":"2026-11-04T09:15:00Z","event":"order_paid","amount":"450"}"#;
        let policy = |p| MoneyPolicy::new(vec![Ident::new("amount").unwrap()], p);
        let run = |p| {
            let mut stats = ParseStats::default();
            let out = NdjsonParser::new(policy(p)).parse(line, &mut stats);
            (out, stats)
        };
        let (out, _) = run(OnInvalidMoney::Error);
        assert_eq!(out.unwrap_err().code(), "money_must_be_minor_units");
        let (out, stats) = run(OnInvalidMoney::SkipRecord);
        assert!(out.unwrap().is_none());
        assert_eq!(stats.money_skipped, 1);
        let (out, stats) = run(OnInvalidMoney::Null);
        assert_eq!(
            out.unwrap().unwrap().props.get("amount"),
            Some(&Value::Null)
        );
        assert_eq!(stats.money_nulled, 1);
    }
}
