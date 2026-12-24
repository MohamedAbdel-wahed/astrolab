//! What an entry is made of: the record's fields, masked, and only those the source lets out.
use super::mask;
use crate::{
    config::Config,
    parsers::{
        jsonl::JsonlParser,
        laravel::{LaravelParser, split_message_context},
        nginx::{NginxParser, NginxRecord},
    },
    spec::Ident,
};
use serde_json::{Map, Value, json};

pub(super) enum Format {
    Laravel(LaravelParser),
    Nginx(Box<NginxParser>),
    Jsonl(Box<JsonlParser>),
}
impl Format {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Laravel(_) => "laravel",
            Self::Nginx(_) => "nginx",
            Self::Jsonl(_) => "jsonl",
        }
    }
}

/// The source's `queryable`: empty lets every field out.
pub(super) struct Allow<'a>(pub &'a [Ident]);
impl Allow<'_> {
    pub fn has(&self, name: &str) -> bool {
        self.0.is_empty() || self.0.iter().any(|f| f.as_str() == name)
    }
}

/// A record as it was read.
pub(super) enum Parsed {
    Laravel {
        channel: String,
        level: String,
        /// Everything after the header, continuation lines included.
        body: String,
    },
    Nginx(Box<NginxRecord>),
    Json(Box<crate::parsers::LogRecord>),
}
impl Parsed {
    pub fn level(&self) -> Option<&str> {
        match self {
            Self::Laravel { level, .. } => Some(level),
            Self::Json(r) => r.level.as_deref(),
            Self::Nginx(_) => None,
        }
    }
}

fn masked(s: &str) -> Value {
    Value::String(mask::text(s).into_owned())
}
fn optional(s: Option<&str>) -> Value {
    s.map_or(Value::Null, masked)
}

/// Every member an entry can have but `id`, `ts` and `truncated`.
pub(super) fn fields(parsed: &Parsed, allow: &Allow<'_>) -> Map<String, Value> {
    let mut out = Map::new();
    let mut put = |member: &str, field: &str, value: &dyn Fn() -> Value| {
        if allow.has(field) {
            out.insert(member.to_owned(), value());
        }
    };
    match parsed {
        Parsed::Nginx(r) => {
            put("method", "method", &|| masked(&r.method));
            put("path", "path", &|| masked(&r.path));
            put("endpoint", "endpoint", &|| masked(&r.endpoint));
            put("status", "status", &|| json!(r.status));
            put("bytes", "body_bytes_sent", &|| json!(r.body_bytes_sent));
            put("seconds", "request_time", &|| json!(r.request_time));
            put("ip", "remote_addr", &|| optional(r.remote_addr.as_deref()));
            put("target", "target", &|| masked(&r.target));
            put("protocol", "protocol", &|| masked(&r.protocol));
            put("referer", "http_referer", &|| {
                optional(r.http_referer.as_deref())
            });
            put("user_agent", "http_user_agent", &|| {
                optional(r.http_user_agent.as_deref())
            });
            put("user", "remote_user", &|| {
                optional(r.remote_user.as_deref())
            });
        }
        Parsed::Laravel {
            channel,
            level,
            body,
        } => {
            let (message, context, tail) = laravel_body(body);
            put("level", "level", &|| masked(level));
            put("channel", "channel", &|| masked(channel));
            put("message", "message", &|| masked(&message));
            let mut context = context.unwrap_or(Value::Null);
            mask::value(&mut context);
            if allow.has("context") {
                details(&mut out, context, &tail);
            }
        }
        Parsed::Json(r) => {
            put("level", "level", &|| optional(r.level.as_deref()));
            put("channel", "channel", &|| optional(r.channel.as_deref()));
            put("message", "message", &|| {
                masked(r.message.as_deref().unwrap_or(""))
            });
            // Members of a line that have no name of their own here are part of its context.
            let extra: Map<String, Value> = r
                .fields
                .iter()
                .filter(|(name, _)| allow.has(name))
                .map(|(name, v)| (name.clone(), v.clone()))
                .collect();
            let own = r.context.clone().filter(|_| allow.has("context"));
            let shown = allow.has("context") || !extra.is_empty();
            let mut context = match own {
                None if extra.is_empty() => Value::Null,
                None => Value::Object(extra),
                Some(Value::Object(mut own)) => {
                    for (name, v) in extra {
                        own.entry(name).or_insert(v);
                    }
                    Value::Object(own)
                }
                Some(own) if extra.is_empty() => own,
                Some(own) => {
                    let mut all = extra;
                    all.insert("context".into(), own);
                    Value::Object(all)
                }
            };
            mask::value(&mut context);
            if shown {
                details(&mut out, context, "");
            }
        }
    }
    out
}

/// `context`, `trace` and `exception`. The context is masked already.
fn details(out: &mut Map<String, Value>, context: Value, tail: &str) {
    let (exception, mut trace) = exception(context.get("exception"));
    if trace.is_empty() {
        trace = lines(&mask::text(tail));
    }
    out.insert("context".into(), context);
    out.insert("trace".into(), Value::Array(trace));
    out.insert("exception".into(), exception);
}

fn lines(text: &str) -> Vec<Value> {
    text.lines()
        .map(str::trim_end)
        .filter(|l| !l.is_empty() && *l != "[stacktrace]")
        .map(Value::from)
        .collect()
}

/// `path:12` as the path and the line.
fn place(at: &str) -> (Value, Value) {
    match at
        .rsplit_once(':')
        .and_then(|(file, line)| Some((file, line.parse::<u64>().ok()?)))
    {
        Some((file, line)) => (file.into(), line.into()),
        None => (at.into(), Value::Null),
    }
}

/// Monolog's `[object] (Class(code: 0): message at /file.php:12)\n[stacktrace]\n#0 ...`, or an
/// object with the same parts.
fn exception(value: Option<&Value>) -> (Value, Vec<Value>) {
    match value {
        Some(Value::String(text)) => {
            let Some(rest) = text.strip_prefix("[object] (") else {
                return (Value::Null, Vec::new());
            };
            // The message may have lines of its own; the trace starts at its mark.
            let (head, trace) = rest.split_once("\n[stacktrace]").unwrap_or((rest, ""));
            let head = head.trim_end();
            let head = head.strip_suffix(')').unwrap_or(head);
            let (class, after) = match head.split_once("(code: ") {
                Some((class, after)) => (class, after.split_once("): ").map_or("", |(_, m)| m)),
                None => (head, ""),
            };
            let (message, at) = after.rsplit_once(" at ").unwrap_or((after, ""));
            let (file, line) = if at.is_empty() {
                (Value::Null, Value::Null)
            } else {
                place(at)
            };
            let class = if class.is_empty() {
                Value::Null
            } else {
                class.into()
            };
            (
                json!({"class": class, "message": message, "file": file, "line": line}),
                lines(trace),
            )
        }
        Some(Value::Object(e)) => {
            let text = |name: &str| e.get(name).filter(|v| v.is_string()).cloned();
            let (mut file, mut line) = (text("file"), e.get("line").cloned());
            if line.is_none()
                && let Some(at) = file.as_ref().and_then(Value::as_str)
            {
                let (f, l) = place(at);
                (file, line) = (Some(f), Some(l));
            }
            let trace = match e.get("trace") {
                Some(Value::Array(t)) => t
                    .iter()
                    .map(|v| match v {
                        Value::String(s) => s.as_str().into(),
                        other => other.to_string().into(),
                    })
                    .collect(),
                Some(Value::String(t)) => lines(t),
                _ => Vec::new(),
            };
            (
                json!({"class": text("class"), "message": text("message"), "file": file, "line": line}),
                trace,
            )
        }
        _ => (Value::Null, Vec::new()),
    }
}

/// The message, the context, and the lines of a trace written after the record.
fn laravel_body(body: &str) -> (String, Option<Value>, String) {
    if let Some((message, context)) = split_lines(body)
        && context.is_some()
    {
        return (message, context, String::new());
    }
    // Older logs write the trace as lines of its own.
    let mut at = 0;
    let trace = body.split_inclusive('\n').find_map(|line| {
        let start = at;
        at += line.len();
        let line = line.trim();
        (start > 0
            && (line.starts_with("#0 ")
                || line == "[stacktrace]"
                || line.starts_with("Stack trace:")))
        .then_some(start)
    });
    let (head, tail) = body.split_at(trace.unwrap_or(body.len()));
    let (message, context) = split_lines(head.trim_end()).unwrap_or_default();
    (message, context, tail.to_owned())
}

/// The parser's split over a remainder of several lines. Monolog writes real newlines inside the
/// strings of its context, so they are escaped, once, and the end of the message mapped back.
fn split_lines(body: &str) -> Option<(String, Option<Value>)> {
    if !body.bytes().any(|b| b < 0x20) {
        let (message, context) = split_message_context(body);
        return Some((message.to_owned(), context));
    }
    let width = |c: char| match c {
        '\n' | '\r' | '\t' => 2,
        c if c < ' ' => 6,
        c => c.len_utf8(),
    };
    let mut escaped = String::with_capacity(body.len() + body.len() / 16);
    for c in body.chars() {
        match c {
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\t' => escaped.push_str("\\t"),
            c if c < ' ' => escaped.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => escaped.push(c),
        }
    }
    let (message, context) = split_message_context(&escaped);
    let mut left = message.len();
    let mut end = 0;
    for c in body.chars() {
        let Some(rest) = left.checked_sub(width(c)) else {
            break;
        };
        left = rest;
        end += c.len_utf8();
    }
    let message = body.get(..end)?.trim_end().to_owned();
    Some((message, context))
}

/// Whether any text the entry shows contains `needle`, which is in lower case.
pub(super) fn shows(fields: &Map<String, Value>, needle: &str) -> bool {
    fn has(v: &Value, needle: &str, names: bool) -> bool {
        match v {
            Value::String(s) => s.to_ascii_lowercase().contains(needle),
            Value::Number(n) => n.to_string().contains(needle),
            Value::Array(a) => a.iter().any(|v| has(v, needle, names)),
            Value::Object(o) => o.iter().any(|(k, v)| {
                (names && k.to_ascii_lowercase().contains(needle)) || has(v, needle, names)
            }),
            _ => false,
        }
    }
    fields.iter().any(|(member, v)| match member.as_str() {
        "bytes" | "seconds" => false,
        // The names in `exception` are the answer's, not the log's.
        _ => has(v, needle, member == "context"),
    })
}

/// Whether a needle that the raw record does not contain cannot be in what it shows either.
pub(super) fn can_prefilter(needle: &str, format: &Format, config: &Config, source: &str) -> bool {
    let simple = needle
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b' ' | b'_' | b'-' | b'.'));
    // Some text is the engine's own: what it hid, and endpoint names.
    let own = |text: &str| text.to_ascii_lowercase().contains(needle);
    let endpoint = matches!(format, Format::Nginx(_))
        && (own("(other)")
            || Ident::new(source)
                .ok()
                .and_then(|s| config.sources.get(&s))
                .is_some_and(|s| s.endpoint_rules().iter().any(|r| own(r.template()))));
    simple && !own(mask::HIDDEN) && !endpoint
}

/// The first line of a message without what differs between two of a kind: quoted text, UUIDs,
/// hexadecimal ids and numbers.
pub(super) fn kind_of(message: &str) -> String {
    let line = message.lines().next().unwrap_or("").trim_end();
    let mut out = String::with_capacity(line.len());
    let mut chars = line.char_indices().peekable();
    let mut after_word = false;
    let mut unclosed = [false; 2];
    while let Some((at, c)) = chars.next() {
        let quote = usize::from(c == '\'');
        // An apostrophe inside a word opens nothing.
        if (c == '"' || (c == '\'' && !after_word)) && !unclosed[quote] {
            let rest = line.get(at + 1..).unwrap_or("");
            if let Some(close) = rest.find(c) {
                out.push('?');
                while chars.next_if(|&(i, _)| i <= at + 1 + close).is_some() {}
                after_word = false;
                continue;
            }
            unclosed[quote] = true;
        }
        if c.is_ascii_alphanumeric() {
            let mut end = at + 1;
            while let Some((i, _)) = chars.next_if(|&(_, n)| n.is_ascii_alphanumeric() || n == '-')
            {
                end = i + 1;
            }
            let word = line.get(at..end).unwrap_or("");
            let digits = word.bytes().any(|b| b.is_ascii_digit());
            let hex = word.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-');
            if digits && hex {
                out.push('?');
            } else {
                let mut number = false;
                for w in word.chars() {
                    if !w.is_ascii_digit() {
                        out.push(w);
                    } else if !number {
                        out.push('?');
                    }
                    number = w.is_ascii_digit();
                }
            }
            after_word = true;
        } else {
            out.push(c);
            after_word = false;
        }
    }
    out
}
