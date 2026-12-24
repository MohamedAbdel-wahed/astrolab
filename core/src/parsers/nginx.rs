//! The nginx access-log parser: combined format plus `$request_time`, or any configured
//! `log_format` string (semantics section 8).
//!
//! The record exposes exactly the canonical field set, [`CANONICAL_FIELDS`]: `remote_addr`,
//! `remote_user`, `time_local`, `method`, `target`, `path`, `protocol`, `status`,
//! `body_bytes_sent`, `http_referer`, `http_user_agent`, `request_time` and the derived
//! `endpoint`.
//!
//! # Format strings
//!
//! A format is literals and `$variable` references, as in nginx's `log_format`. Recognised
//! variables are the canonical ones (`remote_addr`, `remote_user`, `time_local`, `request`,
//! `status`, `body_bytes_sent`, `http_referer`, `http_user_agent`, `request_time`); any other
//! `$name` is accepted and its value ignored, so a site's extra columns do not break parsing. A
//! variable's value runs to the next literal's first occurrence; the last variable runs to the end
//! of the line. Two variables with no literal between them are ambiguous and are refused when the
//! format is compiled, as is a format without `$time_local` or `$request`. This is a hand-written
//! scanner: no regular-expression engine is involved, so there is no backtracking surface.
//!
//! # Rules a reader must know
//!
//! * A line that does not match the format, has invalid UTF-8 or a NUL, has a `time_local` that is
//!   not `dd/Mon/yyyy:HH:MM:SS +ZZZZ`, a non-numeric `status`/`body_bytes_sent`/`request_time`, or a
//!   `$request` that is not `METHOD target HTTP/x` is **skipped whole**. In particular the `"-"`
//!   or binary-garbage request line nginx logs for a 400 is skipped, not kept as a half-row.
//! * `-` is a real string for the string fields (`remote_user`, `http_referer`: the conformance
//!   README says so) and `null` for a numeric field.
//! * nginx's own `\xNN` escapes are left as written; nothing is decoded.
//! * `time_local` becomes UTC microseconds ([`Timestamp`]), so the original offset is not kept.
//! * `endpoint` comes from config `endpoint_rules`, compiled path templates (never regexes):
//!   `:name` matches exactly one non-empty segment, the first matching rule wins, and no rule
//!   normalises a trailing slash or percent-encoding. An unmatched path becomes `(other)` or the
//!   raw path per `unmatched_endpoint`.
//! * An optional [`Redactor`] applies the IP strategy to `remote_addr` at parse time.
use super::{LineParser, ParseStats, text_line};
use crate::{
    Error,
    config::{EndpointFallback, EndpointRule, LogParser, Segment, SourceConfig},
    error::SpecIssue,
    redact::Redactor,
    spec::Ident,
    timestamp::Timestamp,
};
use chrono::Datelike;
use memchr::{memchr, memchr_iter, memrchr};
use serde_json::{Map, Number, Value};
use std::sync::Arc;

/// The fixed set of fields a nginx record exposes, in documentation order.
pub const CANONICAL_FIELDS: [&str; 13] = [
    "remote_addr",
    "remote_user",
    "time_local",
    "method",
    "target",
    "path",
    "protocol",
    "status",
    "body_bytes_sent",
    "http_referer",
    "http_user_agent",
    "request_time",
    "endpoint",
];

/// nginx `combined` with `$request_time` appended: the default `nginx_combined_request_time`.
pub const COMBINED_REQUEST_TIME: &str = r#"$remote_addr - $remote_user [$time_local] "$request" $status $body_bytes_sent "$http_referer" "$http_user_agent" $request_time"#;

/// One parsed access-log line.
#[derive(Debug, Clone, PartialEq)]
pub struct NginxRecord {
    /// Client address (after the optional IP redaction); `None` if the format lacks it or it was
    /// dropped by `ip_strategy = "redact"`.
    pub remote_addr: Option<String>,
    /// `$remote_user`, `"-"` when unauthenticated.
    pub remote_user: Option<String>,
    /// Request time, UTC microseconds.
    pub time_local: Timestamp,
    /// Request method.
    pub method: String,
    /// Full request target including any query string.
    pub target: String,
    /// `target` with the query string stripped.
    pub path: String,
    /// Protocol, e.g. `HTTP/1.1`.
    pub protocol: String,
    /// Response status.
    pub status: Option<i64>,
    /// Response body bytes.
    pub body_bytes_sent: Option<i64>,
    /// `$http_referer`, `"-"` when absent.
    pub http_referer: Option<String>,
    /// `$http_user_agent`.
    pub http_user_agent: Option<String>,
    /// Seconds.
    pub request_time: Option<f64>,
    /// Derived from the configured endpoint rules.
    pub endpoint: String,
}
impl NginxRecord {
    /// The record as a JSON object with **exactly** [`CANONICAL_FIELDS`] as keys; absent values
    /// are `null`. `time_local` is its RFC 3339 form.
    pub fn to_json_map(&self) -> Map<String, Value> {
        let text =
            |s: &Option<String>| s.as_ref().map_or(Value::Null, |v| Value::String(v.clone()));
        let int = |n: Option<i64>| n.map_or(Value::Null, Value::from);
        let mut m = Map::new();
        m.insert("remote_addr".into(), text(&self.remote_addr));
        m.insert("remote_user".into(), text(&self.remote_user));
        m.insert(
            "time_local".into(),
            Value::String(self.time_local.to_string()),
        );
        m.insert("method".into(), Value::String(self.method.clone()));
        m.insert("target".into(), Value::String(self.target.clone()));
        m.insert("path".into(), Value::String(self.path.clone()));
        m.insert("protocol".into(), Value::String(self.protocol.clone()));
        m.insert("status".into(), int(self.status));
        m.insert("body_bytes_sent".into(), int(self.body_bytes_sent));
        m.insert("http_referer".into(), text(&self.http_referer));
        m.insert("http_user_agent".into(), text(&self.http_user_agent));
        m.insert(
            "request_time".into(),
            self.request_time
                .and_then(Number::from_f64)
                .map_or(Value::Null, Value::Number),
        );
        m.insert("endpoint".into(), Value::String(self.endpoint.clone()));
        m
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Var {
    RemoteAddr,
    RemoteUser,
    TimeLocal,
    Request,
    Status,
    BodyBytesSent,
    HttpReferer,
    HttpUserAgent,
    RequestTime,
    Other,
}
impl Var {
    fn named(name: &str) -> Self {
        match name {
            "remote_addr" => Self::RemoteAddr,
            "remote_user" => Self::RemoteUser,
            "time_local" => Self::TimeLocal,
            "request" => Self::Request,
            "status" => Self::Status,
            "body_bytes_sent" => Self::BodyBytesSent,
            "http_referer" => Self::HttpReferer,
            "http_user_agent" => Self::HttpUserAgent,
            "request_time" => Self::RequestTime,
            _ => Self::Other,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Element {
    Literal(Vec<u8>),
    Variable(Var),
}

/// A compiled `log_format`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NginxFormat(Vec<Element>);
impl NginxFormat {
    /// Compiles a format string. Fails (as `configuration_invalid`) on two adjacent variables, an
    /// empty variable name, a repeated recognised variable, or a format with no `$time_local` or
    /// `$request`.
    pub fn parse(format: &str) -> Result<Self, Error> {
        let bad = || Error::SpecInvalid {
            issue: SpecIssue::Configuration,
        };
        let bytes = format.as_bytes();
        let mut elements: Vec<Element> = Vec::new();
        let mut literal: Vec<u8> = Vec::new();
        let mut i = 0usize;
        while i < bytes.len() {
            if bytes[i] != b'$' {
                literal.push(bytes[i]);
                i += 1;
                continue;
            }
            let start = i + 1;
            let mut end = start;
            while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
                end += 1;
            }
            if end == start {
                return Err(bad());
            }
            if !literal.is_empty() {
                elements.push(Element::Literal(std::mem::take(&mut literal)));
            }
            if matches!(elements.last(), Some(Element::Variable(_))) {
                return Err(bad());
            }
            let name = std::str::from_utf8(&bytes[start..end]).map_err(|_| bad())?;
            elements.push(Element::Variable(Var::named(name)));
            i = end;
        }
        if !literal.is_empty() {
            elements.push(Element::Literal(literal));
        }
        let has = |v: Var| elements.contains(&Element::Variable(v));
        let unique = |v: Var| {
            elements
                .iter()
                .filter(|e| **e == Element::Variable(v))
                .count()
                <= 1
        };
        let recognised = [
            Var::RemoteAddr,
            Var::RemoteUser,
            Var::TimeLocal,
            Var::Request,
            Var::Status,
            Var::BodyBytesSent,
            Var::HttpReferer,
            Var::HttpUserAgent,
            Var::RequestTime,
        ];
        if !has(Var::TimeLocal) || !has(Var::Request) || !recognised.iter().all(|v| unique(*v)) {
            return Err(bad());
        }
        Ok(Self(elements))
    }
}

/// The nginx parser: a compiled format, compiled endpoint rules, and the unmatched-path choice.
#[derive(Debug, Clone)]
pub struct NginxParser {
    format: NginxFormat,
    rules: Vec<EndpointRule>,
    fallback: EndpointFallback,
    ip: Option<Redactor>,
}
impl NginxParser {
    /// The combined-plus-`request_time` format with explicit endpoint rules.
    pub fn new(rules: Vec<EndpointRule>, fallback: EndpointFallback) -> Result<Self, Error> {
        Self::with_format(COMBINED_REQUEST_TIME, rules, fallback)
    }
    /// A configured format string.
    pub fn with_format(
        format: &str,
        rules: Vec<EndpointRule>,
        fallback: EndpointFallback,
    ) -> Result<Self, Error> {
        Ok(Self {
            format: NginxFormat::parse(format)?,
            rules,
            fallback,
            ip: None,
        })
    }
    /// Builds the parser a configured `nginx_combined_request_time` log source describes.
    pub fn from_source(source: &SourceConfig) -> Result<Self, Error> {
        match source {
            SourceConfig::Logs {
                parser: LogParser::NginxCombinedRequestTime,
                endpoint_rules,
                unmatched_endpoint,
                ..
            } => Self::new(endpoint_rules.clone(), *unmatched_endpoint),
            _ => Err(Error::SpecInvalid {
                issue: SpecIssue::Configuration,
            }),
        }
    }
    /// Applies `redactor`'s IP strategy to `remote_addr` while parsing, so a raw address never
    /// reaches a result.
    pub fn with_ip_redaction(mut self, redactor: Redactor) -> Self {
        self.ip = Some(redactor);
        self
    }

    /// The endpoint for a request path.
    pub fn endpoint_for(&self, path: &str) -> String {
        match self.rule_for(path) {
            Some(rule) => rule.template().to_owned(),
            None => self.unmatched(path).to_owned(),
        }
    }

    fn rule_for(&self, path: &str) -> Option<&EndpointRule> {
        self.rules
            .iter()
            .find(|rule| template_matches(rule.segments(), path))
    }

    fn unmatched<'a>(&self, path: &'a str) -> &'a str {
        match self.fallback {
            EndpointFallback::Path => path,
            EndpointFallback::Other => "(other)",
        }
    }

    fn redacted(&self, addr: &str) -> Option<String> {
        match &self.ip {
            Some(redactor) => redactor.redact_ip(addr),
            None => Some(addr.to_owned()),
        }
    }

    /// A parser that builds only `wanted`, for scans. See [`NarrowNginx`].
    #[doc(hidden)]
    pub fn narrow(&self, wanted: &[Ident]) -> NarrowNginx {
        NarrowNginx {
            fields: wanted.iter().map(|w| Field::named(w.as_str())).collect(),
            rule_names: self.rules.iter().map(|r| r.template().into()).collect(),
            parser: self.clone(),
        }
    }

    /// Everything that decides whether a line is a record, borrowing from it. Both the full and
    /// the narrow parse go through here, so they cannot accept different lines.
    fn check<'a>(&self, text: &'a str) -> Option<Checked<'a>> {
        let mut slots = Slots::default();
        let mut pos = 0usize;
        let elements = &self.format.0;
        for (i, element) in elements.iter().enumerate() {
            match element {
                Element::Literal(lit) => {
                    let rest = text.as_bytes().get(pos..)?;
                    if !rest.starts_with(lit) {
                        return None;
                    }
                    pos += lit.len();
                }
                Element::Variable(var) => {
                    let rest = text.get(pos..)?;
                    let len = match elements.get(i + 1) {
                        Some(Element::Literal(next)) => find(rest.as_bytes(), next)?,
                        _ => rest.len(),
                    };
                    let value = rest.get(..len)?;
                    slots.set(*var, value);
                    pos += len;
                }
            }
        }
        if pos != text.len() {
            return None;
        }
        let time_local = parse_time_local(slots.time_local?)?;
        let (method, target, protocol) = split_request(slots.request?)?;
        Some(Checked {
            time_local,
            method,
            target,
            path: memchr(b'?', target.as_bytes())
                .and_then(|at| target.get(..at))
                .unwrap_or(target),
            protocol,
            status: optional_int(slots.status)?,
            body_bytes_sent: optional_int(slots.body_bytes_sent)?,
            request_time: optional_float(slots.request_time)?,
            slots,
        })
    }

    fn parse(&self, text: &str) -> Option<NginxRecord> {
        let c = self.check(text)?;
        Some(NginxRecord {
            remote_addr: c.slots.remote_addr.and_then(|a| self.redacted(a)),
            remote_user: c.slots.remote_user.map(str::to_owned),
            time_local: c.time_local,
            method: c.method.to_owned(),
            endpoint: self.endpoint_for(c.path),
            target: c.target.to_owned(),
            path: c.path.to_owned(),
            protocol: c.protocol.to_owned(),
            status: c.status,
            body_bytes_sent: c.body_bytes_sent,
            http_referer: c.slots.http_referer.map(str::to_owned),
            http_user_agent: c.slots.http_user_agent.map(str::to_owned),
            request_time: c.request_time,
        })
    }
}

/// A line that passed every check, still borrowed.
struct Checked<'a> {
    slots: Slots<'a>,
    time_local: Timestamp,
    method: &'a str,
    target: &'a str,
    path: &'a str,
    protocol: &'a str,
    status: Option<i64>,
    body_bytes_sent: Option<i64>,
    request_time: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Field {
    RemoteAddr,
    RemoteUser,
    TimeLocal,
    Method,
    Target,
    Path,
    Protocol,
    Status,
    BodyBytesSent,
    HttpReferer,
    HttpUserAgent,
    RequestTime,
    Endpoint,
}
impl Field {
    fn named(name: &str) -> Option<Self> {
        Some(match name {
            "remote_addr" => Self::RemoteAddr,
            "remote_user" => Self::RemoteUser,
            "time_local" => Self::TimeLocal,
            "method" => Self::Method,
            "target" => Self::Target,
            "path" => Self::Path,
            "protocol" => Self::Protocol,
            "status" => Self::Status,
            "body_bytes_sent" => Self::BodyBytesSent,
            "http_referer" => Self::HttpReferer,
            "http_user_agent" => Self::HttpUserAgent,
            "request_time" => Self::RequestTime,
            "endpoint" => Self::Endpoint,
            _ => return None,
        })
    }
}

/// Puts `text` in `slot`, reusing the string already there.
fn set_text(slot: &mut Value, text: &str) {
    match slot {
        Value::String(held) => {
            held.clear();
            held.push_str(text);
        }
        _ => *slot = Value::String(text.to_owned()),
    }
}

/// [`NginxParser`] restricted to some fields. It accepts exactly the lines the full parser does
/// and yields, for each wanted name, what [`NginxRecord::to_json_map`] holds under it.
///
/// The caller passes the same `out` for every line, one slot per wanted name. Strings are written
/// into the buffers already there, so no allocation is made for them after the first lines.
/// Numbers always allocate (serde_json keeps their digits as text).
#[doc(hidden)]
#[derive(Debug, Clone)]
pub struct NarrowNginx {
    parser: NginxParser,
    /// `None` for a name nginx records do not have.
    fields: Vec<Option<Field>>,
    rule_names: Vec<Arc<str>>,
}
impl NarrowNginx {
    /// The endpoint templates, in the order [`NarrowNginx::parse_indexed`] counts them.
    pub fn rule_names(&self) -> &[Arc<str>] {
        &self.rule_names
    }

    /// Parses one line (without its terminator, already checked to be UTF-8). `None` means the
    /// line is skipped, and `out` is then left as it was.
    pub fn parse(&self, line: &str, out: &mut [Value]) -> Option<Timestamp> {
        let (ts, rule) = self.parse_indexed(line, out)?;
        if let Some(name) = rule.and_then(|i| self.rule_names.get(i)) {
            for (slot, field) in out.iter_mut().zip(&self.fields) {
                if *field == Some(Field::Endpoint) {
                    set_text(slot, name);
                }
            }
        }
        Some(ts)
    }

    /// As [`NarrowNginx::parse`], but an endpoint that a rule matched is returned as that rule's
    /// index into [`NarrowNginx::rule_names`] and its slots are **not written** (they keep
    /// whatever they held). The index is `None` when no rule matched, and the slot is then filled,
    /// and always `None` when `endpoint` is not wanted.
    pub fn parse_indexed(
        &self,
        line: &str,
        out: &mut [Value],
    ) -> Option<(Timestamp, Option<usize>)> {
        debug_assert_eq!(out.len(), self.fields.len());
        if memchr(0, line.as_bytes()).is_some() {
            return None;
        }
        let c = self.parser.check(line)?;
        let mut rule = None;
        for (slot, field) in out.iter_mut().zip(&self.fields) {
            let text = match field {
                None => None,
                Some(Field::RemoteAddr) => match (c.slots.remote_addr, &self.parser.ip) {
                    (Some(addr), None) => Some(addr),
                    (addr, _) => {
                        *slot = addr
                            .and_then(|a| self.parser.redacted(a))
                            .map_or(Value::Null, Value::String);
                        continue;
                    }
                },
                Some(Field::RemoteUser) => c.slots.remote_user,
                Some(Field::TimeLocal) => {
                    *slot = Value::String(c.time_local.to_string());
                    continue;
                }
                Some(Field::Method) => Some(c.method),
                Some(Field::Target) => Some(c.target),
                Some(Field::Path) => Some(c.path),
                Some(Field::Protocol) => Some(c.protocol),
                Some(Field::Status) => {
                    *slot = c.status.map_or(Value::Null, Value::from);
                    continue;
                }
                Some(Field::BodyBytesSent) => {
                    *slot = c.body_bytes_sent.map_or(Value::Null, Value::from);
                    continue;
                }
                Some(Field::HttpReferer) => c.slots.http_referer,
                Some(Field::HttpUserAgent) => c.slots.http_user_agent,
                Some(Field::RequestTime) => {
                    *slot = c
                        .request_time
                        .and_then(Number::from_f64)
                        .map_or(Value::Null, Value::Number);
                    continue;
                }
                Some(Field::Endpoint) => {
                    rule = self
                        .parser
                        .rules
                        .iter()
                        .position(|r| template_matches(r.segments(), c.path));
                    if rule.is_some() {
                        continue;
                    }
                    Some(self.parser.unmatched(c.path))
                }
            };
            match text {
                Some(text) => set_text(slot, text),
                None => *slot = Value::Null,
            }
        }
        Some((c.time_local, rule))
    }
}

impl LineParser for NginxParser {
    type Record = NginxRecord;
    fn parse_line(&self, line: &[u8], _: &mut ParseStats) -> Result<Option<NginxRecord>, Error> {
        Ok(text_line(line).and_then(|text| self.parse(text)))
    }
}

#[derive(Default)]
struct Slots<'a> {
    remote_addr: Option<&'a str>,
    remote_user: Option<&'a str>,
    time_local: Option<&'a str>,
    request: Option<&'a str>,
    status: Option<&'a str>,
    body_bytes_sent: Option<&'a str>,
    http_referer: Option<&'a str>,
    http_user_agent: Option<&'a str>,
    request_time: Option<&'a str>,
}
impl<'a> Slots<'a> {
    fn set(&mut self, var: Var, value: &'a str) {
        let slot = match var {
            Var::RemoteAddr => &mut self.remote_addr,
            Var::RemoteUser => &mut self.remote_user,
            Var::TimeLocal => &mut self.time_local,
            Var::Request => &mut self.request,
            Var::Status => &mut self.status,
            Var::BodyBytesSent => &mut self.body_bytes_sent,
            Var::HttpReferer => &mut self.http_referer,
            Var::HttpUserAgent => &mut self.http_user_agent,
            Var::RequestTime => &mut self.request_time,
            Var::Other => return,
        };
        *slot = Some(value);
    }
}

/// First occurrence of `needle` in `hay`, as an offset. `needle` is never empty here.
fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    let Some(&first) = needle.first() else {
        return Some(0);
    };
    memchr_iter(first, hay).find(|&at| hay[at..].starts_with(needle))
}

/// `GET /path?q HTTP/1.1` -> `("GET", "/path?q", "HTTP/1.1")`. The target is everything between
/// the first and the last space, so a stray space inside it does not shift the other two.
pub(super) fn split_request(request: &str) -> Option<(&str, &str, &str)> {
    let first = memchr(b' ', request.as_bytes())?;
    let last = memrchr(b' ', request.as_bytes())?;
    if last <= first {
        return None;
    }
    let method = request.get(..first)?;
    let target = request.get(first + 1..last)?;
    let protocol = request.get(last + 1..)?;
    let method_ok = !method.is_empty()
        && method.len() <= 32
        && method
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b == b'-' || b == b'_');
    (method_ok && !target.is_empty() && protocol.starts_with("HTTP/"))
        .then_some((method, target, protocol))
}

/// `04/Dec/2026:09:30:17 +0200` -> UTC microseconds.
fn parse_time_local(text: &str) -> Option<Timestamp> {
    let micros = match fixed_time_local(text.as_bytes()) {
        Some(micros) => micros,
        // Anything the fixed reading is not sure of is chrono's to accept or refuse.
        None => chrono::DateTime::parse_from_str(text, "%d/%b/%Y:%H:%M:%S %z")
            .ok()?
            .timestamp_micros(),
    };
    Timestamp::from_micros(micros).ok()
}

/// The exact shape nginx writes, `dd/Mon/yyyy:HH:MM:SS +ZZZZ`, when every part of it is
/// unambiguously valid. `None` means undecided, not invalid.
fn fixed_time_local(text: &[u8]) -> Option<i64> {
    let b: &[u8; 26] = text.try_into().ok()?;
    if [b[2], b[6], b[11], b[14], b[17], b[20]] != *b"//::: " {
        return None;
    }
    let digit = |i: usize| {
        let d = b[i].wrapping_sub(b'0');
        (d < 10).then_some(u32::from(d))
    };
    let two = |i: usize| Some(digit(i)? * 10 + digit(i + 1)?);
    let month = match &b[3..6] {
        b"Jan" => 1,
        b"Feb" => 2,
        b"Mar" => 3,
        b"Apr" => 4,
        b"May" => 5,
        b"Jun" => 6,
        b"Jul" => 7,
        b"Aug" => 8,
        b"Sep" => 9,
        b"Oct" => 10,
        b"Nov" => 11,
        b"Dec" => 12,
        _ => return None,
    };
    let year = i32::try_from(two(7)? * 100 + two(9)?).ok()?;
    let (hour, minute, second) = (two(12)?, two(15)?, two(18)?);
    let (east_hours, east_minutes) = (two(22)?, two(24)?);
    let sign = match b[21] {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    if hour > 23 || minute > 59 || second > 59 || east_hours > 23 || east_minutes > 59 {
        return None;
    }
    let date = chrono::NaiveDate::from_ymd_opt(year, month, two(0)?)?;
    // 1970-01-01 is day 719163 of the common era.
    let days = i64::from(date.num_days_from_ce()) - 719_163;
    let local = days * 86_400 + i64::from(hour * 3600 + minute * 60 + second);
    let east = sign * i64::from(east_hours * 3600 + east_minutes * 60);
    Some((local - east) * 1_000_000)
}

/// `-` is null; digits are an integer; anything else makes the whole line malformed (`None`).
fn optional_int(text: Option<&str>) -> Option<Option<i64>> {
    match text {
        None | Some("-") => Some(None),
        Some(t) if !t.is_empty() && t.len() <= 18 && t.bytes().all(|b| b.is_ascii_digit()) => {
            t.parse().ok().map(Some)
        }
        Some(_) => None,
    }
}
/// `-` is null; a finite, non-negative decimal is a float; anything else is malformed.
fn optional_float(text: Option<&str>) -> Option<Option<f64>> {
    match text {
        None | Some("-") => Some(None),
        Some(t) => {
            let plain = !t.is_empty()
                && t.len() <= 32
                && t.bytes().all(|b| b.is_ascii_digit() || b == b'.')
                && t.bytes().filter(|&b| b == b'.').count() <= 1;
            let v: f64 = if plain { t.parse().ok()? } else { return None };
            (v.is_finite() && v >= 0.0).then_some(Some(v))
        }
    }
}

/// Whether compiled template segments match a request path (no query string).
fn template_matches(segments: &[Segment], path: &str) -> bool {
    let Some(rest) = path.strip_prefix('/') else {
        return false;
    };
    if rest.is_empty() {
        return segments.is_empty();
    }
    let mut parts = rest.split('/');
    for segment in segments {
        match (segment, parts.next()) {
            (Segment::Literal(lit), Some(part)) if lit == part => {}
            (Segment::Parameter(_), Some(part)) if !part.is_empty() => {}
            _ => return false,
        }
    }
    parts.next().is_none()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parsers::parse_bytes;

    fn rules(templates: &[&str]) -> Vec<EndpointRule> {
        templates
            .iter()
            .map(|t| serde_json::from_value(serde_json::json!({ "match": t })).unwrap())
            .collect()
    }
    fn parser() -> NginxParser {
        NginxParser::new(
            rules(&["/users/:id", "/orders/:id/items/:item_id"]),
            EndpointFallback::Other,
        )
        .unwrap()
    }
    const LINE: &str = r#"192.0.2.12 - alice [03/Dec/2026:10:02:00 +0200] "GET /users/42?x=1 HTTP/1.1" 200 514 "-" "Mozilla/5.0 (X11)" 0.600"#;

    #[test]
    fn parses_the_canonical_field_set() {
        let rec = parser().parse(LINE).unwrap();
        assert_eq!(rec.remote_addr.as_deref(), Some("192.0.2.12"));
        assert_eq!(rec.remote_user.as_deref(), Some("alice"));
        assert_eq!(rec.time_local.to_string(), "2026-12-03T08:02:00Z");
        assert_eq!(
            (
                rec.method.as_str(),
                rec.target.as_str(),
                rec.path.as_str(),
                rec.protocol.as_str()
            ),
            ("GET", "/users/42?x=1", "/users/42", "HTTP/1.1")
        );
        assert_eq!((rec.status, rec.body_bytes_sent), (Some(200), Some(514)));
        assert_eq!(rec.http_referer.as_deref(), Some("-"));
        assert_eq!(rec.http_user_agent.as_deref(), Some("Mozilla/5.0 (X11)"));
        assert_eq!(rec.request_time, Some(0.6));
        assert_eq!(rec.endpoint, "/users/:id");
        let keys: Vec<_> = rec.to_json_map().keys().cloned().collect();
        let mut expected: Vec<_> = CANONICAL_FIELDS.iter().map(|s| s.to_string()).collect();
        let mut got = keys;
        got.sort();
        expected.sort();
        assert_eq!(got, expected);
    }

    #[test]
    fn endpoint_templates_are_segment_exact() {
        let p = parser();
        assert_eq!(p.endpoint_for("/users/1"), "/users/:id");
        assert_eq!(p.endpoint_for("/users/1/extra"), "(other)");
        assert_eq!(p.endpoint_for("/users/"), "(other)");
        assert_eq!(p.endpoint_for("/users"), "(other)");
        assert_eq!(
            p.endpoint_for("/orders/9/items/3"),
            "/orders/:id/items/:item_id"
        );
        assert_eq!(p.endpoint_for("/orders/9/items"), "(other)");
        let path = NginxParser::new(rules(&["/"]), EndpointFallback::Path).unwrap();
        assert_eq!(path.endpoint_for("/"), "/");
        assert_eq!(path.endpoint_for("/x/y"), "/x/y");
    }

    #[test]
    fn malformed_lines_are_skipped_whole() {
        let mut data = Vec::new();
        for line in [
            LINE,
            "-- corrupted line: connection reset by peer --",
            "",
            r#"1.1.1.1 - - [03/Dec/2026:10:02:00 +0000] "-" 400 0 "-" "-" 0.000"#,
            r#"1.1.1.1 - - [32/Dec/2026:10:02:00 +0000] "GET / HTTP/1.1" 200 0 "-" "-" 0.1"#,
            r#"1.1.1.1 - - [03/Dec/2026:10:02:00 +0000] "GET / HTTP/1.1" abc 0 "-" "-" 0.1"#,
            r#"1.1.1.1 - - [03/Dec/2026:10:02:00 +0000] "GET / HTTP/1.1" 200 0 "-" "-" inf"#,
            LINE,
        ] {
            data.extend_from_slice(line.as_bytes());
            data.push(b'\n');
        }
        data.extend_from_slice(b"\xff\xfe invalid utf8\n");
        data.extend_from_slice(b"1.1.1.1 - - [03/Dec/2026:10:02:00 +0000] \"GET /\0 HTTP/1.1\" 200 0 \"-\" \"-\" 0.1\n");
        let mut rows = 0;
        let stats = parse_bytes(&data, &parser(), 1 << 20, |_| rows += 1).unwrap();
        assert_eq!(rows, 2);
        assert_eq!(stats.rows_scanned, 2);
        assert_eq!(stats.skipped_lines, 8);
        assert_eq!(stats.lines_read(), crate::parsers::count_lines(&data));
    }

    #[test]
    fn custom_format_and_unknown_variables() {
        let p = NginxParser::with_format(
            r#"$remote_addr [$time_local] "$request" $status $upstream_response_time rt=$request_time"#,
            Vec::new(),
            EndpointFallback::Path,
        )
        .unwrap();
        let rec = p
            .parse(r#"10.0.0.1 [03/Dec/2026:10:02:00 +0000] "POST /a HTTP/2.0" 201 0.010 rt=0.250"#)
            .unwrap();
        assert_eq!(rec.status, Some(201));
        assert_eq!(rec.request_time, Some(0.25));
        assert_eq!(rec.body_bytes_sent, None);
        assert_eq!(rec.endpoint, "/a");
        assert!(NginxFormat::parse("$remote_addr$status [$time_local] $request").is_err());
        assert!(NginxFormat::parse("$remote_addr").is_err());
        assert!(NginxFormat::parse("$ [$time_local] $request").is_err());
    }

    #[test]
    fn ip_redaction_is_applied_at_parse_time() {
        let mut config = crate::config::Config::default();
        config.ingest.privacy.ip_strategy = crate::config::IpStrategy::Truncate;
        let redactor = Redactor::new(&config, "events", None).unwrap();
        let p = parser().with_ip_redaction(redactor);
        assert_eq!(
            p.parse(LINE).unwrap().remote_addr.as_deref(),
            Some("192.0.2.0")
        );
    }
}
