//! The Laravel (Monolog line formatter) log parser (semantics section 8).
//!
//! The line shape is `[<datetime>] <channel>.<LEVEL>: <message> <context> <extra>`. It exposes
//! `ts`, `level`, `channel`, `message` and `context` as a [`LogRecord`].
//!
//! # Rules a reader must know
//!
//! * `<datetime>` is either Laravel's default `YYYY-MM-DD HH:MM:SS[.ffffff]`, interpreted in the
//!   source's configured `timezone`, or an RFC 3339 instant with an explicit offset. For a local
//!   time that occurs twice (a DST fold) the **earlier** instant is used; a local time that does
//!   not exist (a DST gap) makes the line malformed. A line without a parseable datetime is skipped.
//! * `<message>` is free text. The trailing `<context>` and `<extra>` are JSON written by Monolog.
//!   Finding the boundary is a search: candidate positions are a `{` or `[` at the start of the
//!   text or after a space, and the first (of at most [`MAX_CONTEXT_CANDIDATES`]) whose suffix is
//!   exactly one JSON value, optionally followed by one more, wins. If none qualifies the whole
//!   remainder is the message and `context` is `None`; the line is **not** skipped for that. The
//!   attempt cap is what keeps a hostile message full of braces linear-time.
//! * `[]` and `{}` contexts become `None`; a non-empty context is kept as a nested [`Value`].
//! * **Records are one line.** Laravel 9+ JSON-encodes a stack trace into the context, so it stays on
//!   the line. Older multi-line traces put `#0 ...` continuation lines after the record; those
//!   lines do not start a record and are **skipped and counted**, which inflates `skipped_lines`
//!   for such logs. That is deliberate: the alternative, stitching lines together, needs unbounded
//!   buffering across lines.
//! * Invalid UTF-8 or a NUL byte skips the line.
use super::{LineParser, LogRecord, MoneyPolicy, ParseStats, text_line};
use crate::{
    Error,
    config::{LogParser, SourceConfig},
    error::SpecIssue,
    timestamp::Timestamp,
};
use chrono::{LocalResult, NaiveDateTime, TimeZone};
use chrono_tz::Tz;
use serde_json::Value;

/// How many `{`/`[` positions are tried as the start of the context before giving up and treating
/// the rest of the line as message text.
pub const MAX_CONTEXT_CANDIDATES: usize = 32;

/// What the start of a record says.
pub(crate) struct Header<'a> {
    pub ts: Timestamp,
    pub channel: &'a str,
    pub level: &'a str,
    /// Where `message context extra` starts in the text.
    pub body: usize,
}

/// Parser for Laravel's default log format.
#[derive(Debug, Clone)]
pub struct LaravelParser {
    zone: Tz,
    money: MoneyPolicy,
}
impl LaravelParser {
    /// `timezone` is an IANA name (the source's configured `timezone`, default `UTC`), used for
    /// datetimes that carry no offset.
    pub fn new(timezone: &str, money: MoneyPolicy) -> Result<Self, Error> {
        let zone: Tz = timezone.parse().map_err(|_| Error::SpecInvalid {
            issue: SpecIssue::Timezone,
        })?;
        Ok(Self { zone, money })
    }

    /// Builds the parser a configured `laravel` log source describes (its `timezone` and money
    /// declarations).
    pub fn from_source(source: &SourceConfig) -> Result<Self, Error> {
        match source {
            SourceConfig::Logs {
                parser: LogParser::Laravel,
                timezone,
                ..
            } => Self::new(timezone, MoneyPolicy::from_source(source)),
            _ => Err(Error::SpecInvalid {
                issue: SpecIssue::Configuration,
            }),
        }
    }

    fn parse(&self, text: &str) -> Option<LogRecord> {
        let head = self.header(text)?;
        let (message, context) = split_message_context(text.get(head.body..).unwrap_or(""));
        Some(LogRecord {
            ts: head.ts,
            level: Some(head.level.to_owned()),
            channel: Some(head.channel.to_owned()),
            message: Some(message.to_owned()),
            context,
            fields: serde_json::Map::new(),
        })
    }

    /// Reads `[<datetime>] <channel>.<LEVEL>:`, which is what makes a line start a record.
    pub(crate) fn header<'a>(&self, text: &'a str) -> Option<Header<'a>> {
        let rest = text.strip_prefix('[')?;
        let close = rest.find(']')?;
        let ts = self.datetime(rest.get(..close)?)?;
        let rest = rest.get(close + 1..)?.strip_prefix(' ')?;
        // `channel.LEVEL:`
        let colon = rest.find(':')?;
        let head = rest.get(..colon)?;
        let tail = rest.get(colon + 1..)?;
        let message_part = match tail.strip_prefix(' ') {
            Some(t) => t,
            None if tail.is_empty() => tail,
            None => return None,
        };
        let dot = head.rfind('.')?;
        let (channel, level) = (head.get(..dot)?, head.get(dot + 1..)?);
        let channel_ok = !channel.is_empty()
            && channel.len() <= 64
            && channel
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'));
        let level_ok = !level.is_empty()
            && level.len() <= 16
            && level.bytes().all(|b| b.is_ascii_alphabetic());
        (channel_ok && level_ok).then_some(Header {
            ts,
            channel,
            level,
            body: text.len() - message_part.len(),
        })
    }

    fn datetime(&self, text: &str) -> Option<Timestamp> {
        if text.contains('T') || text.contains('t') {
            return Timestamp::parse(text).ok();
        }
        let naive = NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S%.f").ok()?;
        let local = match self.zone.from_local_datetime(&naive) {
            LocalResult::Single(t) => t,
            LocalResult::Ambiguous(earlier, _) => earlier,
            LocalResult::None => return None,
        };
        Timestamp::from_micros(local.timestamp_micros()).ok()
    }
}

impl LineParser for LaravelParser {
    type Record = LogRecord;
    fn parse_line(&self, line: &[u8], stats: &mut ParseStats) -> Result<Option<LogRecord>, Error> {
        let Some(mut record) = text_line(line).and_then(|t| self.parse(t)) else {
            return Ok(None);
        };
        Ok(record.apply_money(&self.money, stats)?.then_some(record))
    }
}

/// Splits `message context extra` into the message and the context.
pub(crate) fn split_message_context(rest: &str) -> (&str, Option<Value>) {
    let bytes = rest.as_bytes();
    let mut tried = 0usize;
    for (i, &b) in bytes.iter().enumerate() {
        if !(b == b'{' || b == b'[') || !(i == 0 || bytes[i - 1] == b' ') {
            continue;
        }
        if tried == MAX_CONTEXT_CANDIDATES {
            break;
        }
        tried += 1;
        let Some(suffix) = rest.get(i..) else {
            continue;
        };
        let mut stream = serde_json::Deserializer::from_str(suffix).into_iter::<Value>();
        let Some(Ok(context)) = stream.next() else {
            continue;
        };
        let after = suffix.get(stream.byte_offset()..).unwrap_or("");
        let after = after.trim_end();
        let extra_ok = after.is_empty()
            || after
                .strip_prefix(' ')
                .is_some_and(|extra| serde_json::from_str::<Value>(extra.trim()).is_ok());
        if !extra_ok {
            continue;
        }
        let message = rest.get(..i).unwrap_or("").trim_end();
        let context = match context {
            Value::Object(m) if m.is_empty() => None,
            Value::Array(a) if a.is_empty() => None,
            other => Some(other),
        };
        return (message, context);
    }
    (rest.trim_end(), None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parsers::{count_lines, parse_bytes};
    use serde_json::json;

    fn parser(tz: &str) -> LaravelParser {
        LaravelParser::new(tz, MoneyPolicy::none()).unwrap()
    }

    #[test]
    fn parses_the_five_fields() {
        let r = parser("UTC")
            .parse(r#"[2026-12-04 09:30:17] production.ERROR: Login failed {"outcome":"failed","user":{"id":7}} []"#)
            .unwrap();
        assert_eq!(r.ts.to_string(), "2026-12-04T09:30:17Z");
        assert_eq!(r.channel.as_deref(), Some("production"));
        assert_eq!(r.level.as_deref(), Some("ERROR"));
        assert_eq!(r.message.as_deref(), Some("Login failed"));
        assert_eq!(r.context, Some(json!({"outcome":"failed","user":{"id":7}})));
    }

    #[test]
    fn empty_context_and_plain_messages() {
        let p = parser("UTC");
        let r = p
            .parse("[2026-12-04 09:30:17] local.INFO: hello [] []")
            .unwrap();
        assert_eq!((r.message.as_deref(), r.context), (Some("hello"), None));
        let r = p
            .parse("[2026-12-04 09:30:17] local.INFO: just text")
            .unwrap();
        assert_eq!((r.message.as_deref(), r.context), (Some("just text"), None));
        let r = p
            .parse("[2026-12-04 09:30:17] local.INFO: array [1,2] failed {oops} {\"a\":1} []")
            .unwrap();
        assert_eq!(r.message.as_deref(), Some("array [1,2] failed {oops}"));
        assert_eq!(r.context, Some(json!({"a":1})));
        let r = p.parse("[2026-12-04 09:30:17] local.INFO:").unwrap();
        assert_eq!(r.message.as_deref(), Some(""));
    }

    #[test]
    fn timezone_and_offsets() {
        let cairo = parser("Africa/Cairo");
        let r = cairo.parse("[2026-12-04 09:30:17] local.INFO: x").unwrap();
        assert_eq!(
            r.ts.micros(),
            crate::timestamp::Timestamp::parse("2026-12-04T07:30:17Z")
                .unwrap()
                .micros()
        );
        let r = parser("UTC")
            .parse("[2026-12-04T09:30:17.123456+02:00] local.INFO: x")
            .unwrap();
        assert_eq!(r.ts.to_string(), "2026-12-04T09:30:17.123456+02:00");
        // DST gap in America/New_York: 2026-03-08 02:30 does not exist.
        assert!(
            parser("America/New_York")
                .parse("[2026-03-08 02:30:00] a.INFO: x")
                .is_none()
        );
        // DST fold: 2026-11-01 01:30 happens twice; the earlier (EDT) instant is used.
        let fold = parser("America/New_York")
            .parse("[2026-11-01 01:30:00] a.INFO: x")
            .unwrap();
        assert_eq!(fold.ts.to_string(), "2026-11-01T05:30:00Z");
        assert!(LaravelParser::new("Not/AZone", MoneyPolicy::none()).is_err());
    }

    #[test]
    fn malformed_and_continuation_lines_are_skipped() {
        let data = b"[2026-12-04 09:30:17] local.ERROR: boom {\"a\":1} []\n#0 /var/www/app.php(12): foo()\n\n[bad] local.INFO: x\n[2026-12-04 09:30:17] local INFO: x\n\xff\xfe\n";
        let mut rows = 0;
        let stats = parse_bytes(data, &parser("UTC"), 1 << 20, |_| rows += 1).unwrap();
        assert_eq!((stats.rows_scanned, stats.skipped_lines), (1, 5));
        assert_eq!(stats.lines_read(), count_lines(data));
        assert_eq!(rows, 1);
    }

    #[test]
    fn brace_flood_stays_fast_and_degrades_to_message() {
        let msg = " {".repeat(200_000);
        let line = format!("[2026-12-04 09:30:17] local.INFO: {msg}");
        let r = parser("UTC").parse(&line).unwrap();
        assert!(r.context.is_none());
    }

    #[test]
    fn money_inside_context_follows_the_policy() {
        use crate::{config::OnInvalidMoney, spec::Ident};
        let policy = |p| MoneyPolicy::new(vec![Ident::new("context.amount").unwrap()], p);
        let line = br#"[2026-12-04 09:30:17] local.INFO: paid {"amount":4.5} []"#;
        let run = |p| {
            let parser = LaravelParser::new("UTC", policy(p)).unwrap();
            let mut stats = ParseStats::default();
            let out = parser.parse_line(line, &mut stats);
            (out, stats)
        };
        assert!(run(OnInvalidMoney::Error).0.is_err());
        let (out, stats) = run(OnInvalidMoney::SkipRecord);
        assert!(out.unwrap().is_none());
        assert_eq!(stats.money_skipped, 1);
        let (out, stats) = run(OnInvalidMoney::Null);
        assert_eq!(out.unwrap().unwrap().context, Some(json!({"amount":null})));
        assert_eq!(stats.money_nulled, 1);
    }
}
