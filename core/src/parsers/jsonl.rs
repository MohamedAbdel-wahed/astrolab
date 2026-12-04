//! The generic JSON-lines log parser (semantics section 8).
//!
//! For a Laravel Rust or Go application whose `tracing` / `slog` output is one JSON object per
//! line. A [`JsonlFieldMap`] says which member of the object plays `ts`, `level`, `channel`,
//! `message` and `context`, so the result is a [`LogRecord`] with the same field set as the
//! `laravel` parser and one report works across ecosystems.
//!
//! # Rules a reader must know
//!
//! * Each line must be a JSON **object**; anything else (an array, a scalar, truncated JSON,
//!   invalid UTF-8, trailing garbage) is skipped and counted. Nesting is bounded by `serde_json`'s
//!   recursion limit (128), so a deeply nested line is skipped rather than overflowing the stack.
//! * The `ts` member is **required** and must be an RFC 3339 string with an explicit offset. A
//!   bare integer is refused: its unit (seconds, milliseconds, microseconds) cannot be known, and
//!   guessing it would silently shift every timestamp.
//! * `level`, `channel` and `message` are optional; an absent or `null` member is `None`, and a
//!   member of the wrong type skips the line (a partial row is never produced).
//! * `context` is the mapped member's value when present. Every remaining top-level member is kept
//!   in [`LogRecord::fields`], so `outcome` and `remote_addr` (the security presets' fields) stay
//!   reachable. Duplicate keys in one object resolve to the last, as `serde_json` does.
use super::{LineParser, LogRecord, MoneyPolicy, ParseStats, optional_string};
use crate::{
    Error,
    config::{LogParser, SourceConfig},
    error::SpecIssue,
    spec::Ident,
    timestamp::Timestamp,
};
use serde_json::Value;

/// Which JSON member plays each canonical name. [`Default`] is the identity map.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonlFieldMap {
    /// Member holding the timestamp.
    pub ts: String,
    /// Member holding the severity.
    pub level: String,
    /// Member holding the channel / target / logger name.
    pub channel: String,
    /// Member holding the message.
    pub message: String,
    /// Member holding nested structured context.
    pub context: String,
}
impl Default for JsonlFieldMap {
    fn default() -> Self {
        Self {
            ts: "ts".into(),
            level: "level".into(),
            channel: "channel".into(),
            message: "message".into(),
            context: "context".into(),
        }
    }
}
impl JsonlFieldMap {
    /// A map with the given member names, each checked as an identifier.
    pub fn new(
        ts: &str,
        level: &str,
        channel: &str,
        message: &str,
        context: &str,
    ) -> Result<Self, Error> {
        for name in [ts, level, channel, message, context] {
            Ident::new(name)?;
        }
        Ok(Self {
            ts: ts.into(),
            level: level.into(),
            channel: channel.into(),
            message: message.into(),
            context: context.into(),
        })
    }
}

/// Parser for JSON-lines logs.
#[derive(Debug, Clone)]
pub struct JsonlParser {
    map: JsonlFieldMap,
    money: MoneyPolicy,
}
impl JsonlParser {
    /// A parser with a field map and the source's money policy.
    pub fn new(map: JsonlFieldMap, money: MoneyPolicy) -> Self {
        Self { map, money }
    }

    /// Builds the parser a configured `jsonl` log source describes, with an explicit field map
    /// (the configuration file has no key for the map yet).
    pub fn from_source(source: &SourceConfig, map: JsonlFieldMap) -> Result<Self, Error> {
        match source {
            SourceConfig::Logs {
                parser: LogParser::Jsonl,
                ..
            } => Ok(Self::new(map, MoneyPolicy::from_source(source))),
            _ => Err(Error::SpecInvalid {
                issue: SpecIssue::Configuration,
            }),
        }
    }

    fn parse(&self, line: &[u8]) -> Option<LogRecord> {
        if line.contains(&0) {
            return None;
        }
        let Value::Object(mut obj) = serde_json::from_slice::<Value>(line).ok()? else {
            return None;
        };
        let ts = match obj.remove(&self.map.ts)? {
            Value::String(s) => Timestamp::parse(&s).ok()?,
            _ => return None,
        };
        let level = optional_string(&mut obj, &self.map.level).ok()?;
        let channel = optional_string(&mut obj, &self.map.channel).ok()?;
        let message = optional_string(&mut obj, &self.map.message).ok()?;
        let context = match obj.remove(&self.map.context) {
            None | Some(Value::Null) => None,
            Some(v) => Some(v),
        };
        Some(LogRecord {
            ts,
            level,
            channel,
            message,
            context,
            fields: obj,
        })
    }
}

impl LineParser for JsonlParser {
    type Record = LogRecord;
    fn parse_line(&self, line: &[u8], stats: &mut ParseStats) -> Result<Option<LogRecord>, Error> {
        let Some(mut record) = self.parse(line) else {
            return Ok(None);
        };
        Ok(record.apply_money(&self.money, stats)?.then_some(record))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parsers::{count_lines, parse_bytes};
    use serde_json::json;

    #[test]
    fn maps_slog_style_names_onto_the_canonical_ones() {
        let map = JsonlFieldMap::new("time", "lvl", "logger", "msg", "ctx").unwrap();
        let p = JsonlParser::new(map, MoneyPolicy::none());
        let line = br#"{"time":"2026-12-04T09:30:17.5Z","lvl":"WARN","logger":"auth","msg":"login failed","ctx":{"user":3},"outcome":"failed","remote_addr":"1.2.3.4"}"#;
        let r = p.parse(line).unwrap();
        assert_eq!(r.ts.to_string(), "2026-12-04T09:30:17.5Z");
        assert_eq!(r.level.as_deref(), Some("WARN"));
        assert_eq!(r.channel.as_deref(), Some("auth"));
        assert_eq!(r.message.as_deref(), Some("login failed"));
        assert_eq!(r.context, Some(json!({"user":3})));
        assert_eq!(r.fields.get("outcome"), Some(&json!("failed")));
        assert_eq!(r.fields.len(), 2);
    }

    #[test]
    fn malformed_lines_are_skipped() {
        let p = JsonlParser::new(JsonlFieldMap::default(), MoneyPolicy::none());
        let mut data = Vec::new();
        for line in [
            r#"{"ts":"2026-12-04T09:30:17Z","message":"ok"}"#,
            r#"{"ts":1764840617,"message":"unit unknown"}"#,
            r#"{"message":"no ts"}"#,
            r#"{"ts":"2026-12-04T09:30:17Z","level":5}"#,
            r#"[1,2]"#,
            r#"{"ts":"2026-12-04T09:30:17Z""#,
            r#"{"ts":"2026-12-04T09:30:17Z"} trailing"#,
            "",
        ] {
            data.extend_from_slice(line.as_bytes());
            data.push(b'\n');
        }
        data.extend_from_slice(b"{\"ts\":\"2026-12-04T09:30:17Z\",\"message\":\"\xff\"}\n");
        let mut rows = 0;
        let stats = parse_bytes(&data, &p, 1 << 20, |_| rows += 1).unwrap();
        assert_eq!((stats.rows_scanned, stats.skipped_lines), (1, 8));
        assert_eq!(stats.lines_read(), count_lines(&data));
        let deep = format!("{}1{}\n", "[".repeat(100_000), "]".repeat(100_000));
        let stats = parse_bytes(deep.as_bytes(), &p, 1 << 20, |_| {}).unwrap();
        assert_eq!((stats.rows_scanned, stats.skipped_lines), (0, 1));
    }

    #[test]
    fn money_in_a_field_follows_the_policy() {
        use crate::config::OnInvalidMoney;
        let policy = MoneyPolicy::new(vec![Ident::new("amount").unwrap()], OnInvalidMoney::Error);
        let p = JsonlParser::new(JsonlFieldMap::default(), policy);
        let mut stats = ParseStats::default();
        assert!(
            p.parse_line(br#"{"ts":"2026-12-04T09:30:17Z","amount":450}"#, &mut stats)
                .unwrap()
                .is_some()
        );
        assert!(
            p.parse_line(
                br#"{"ts":"2026-12-04T09:30:17Z","amount":450.5}"#,
                &mut stats
            )
            .is_err()
        );
    }
}
