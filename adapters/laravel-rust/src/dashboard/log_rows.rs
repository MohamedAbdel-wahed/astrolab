//! Turns log entries into what the pages draw. Every member of an entry may be absent: a source's
//! `queryable` leaves fields out. Nothing here makes HTML.
use astrolab::timestamp::Timestamp;
use chrono_tz::Tz;
use serde_json::Value;

use super::format;

const SHORT: &str = "%-d %b, %H:%M:%S";
const FULL: &str = "%a %-d %b %Y, %H:%M:%S";

/// One line of the list.
pub(crate) struct Row {
    /// Empty where the entry has no id, and so no page of its own.
    pub id: String,
    pub time: String,
    pub full: String,
    pub level: String,
    pub tone: &'static str,
    pub text: String,
    pub details: String,
    pub more: bool,
    /// For a group: how often, and since when.
    pub repeated: Option<(String, String)>,
}

/// One entry in full.
pub(crate) struct Entry {
    pub time: String,
    pub level: String,
    pub tone: &'static str,
    pub message: String,
    pub body: Body,
}

pub(crate) enum Body {
    /// An access log: its fields.
    Request(Vec<(&'static str, String)>),
    Record {
        channel: String,
        exception: Option<Exception>,
        context: Option<String>,
        /// Runs of lines: the application's own, and the framework's to fold away.
        trace: Vec<(bool, Vec<String>)>,
    },
}

pub(crate) struct Exception {
    pub class: String,
    pub message: String,
    pub place: String,
}

/// A string, a number or a flag, written out.
fn scalar(entry: &Value, name: &str) -> Option<String> {
    match &entry[name] {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(flag) => Some(flag.to_string()),
        _ => None,
    }
}

pub(crate) fn time(value: &Value, zone: Tz, pattern: &str) -> String {
    let Some(text) = value.as_str() else {
        return String::new();
    };
    match Timestamp::parse(text) {
        Ok(at) => format::time(at, zone, pattern),
        Err(_) => text.to_owned(),
    }
}

/// An access log's status stands where a level does.
fn level(entry: &Value) -> String {
    scalar(entry, "level")
        .or_else(|| scalar(entry, "status"))
        .unwrap_or_default()
}

fn tone(entry: &Value) -> &'static str {
    if let Some(status) = entry["status"].as_i64() {
        return match status {
            500.. => "bad",
            400.. => "warn",
            _ => "",
        };
    }
    match level(entry).to_ascii_lowercase().as_str() {
        "error" | "critical" | "alert" | "emergency" => "bad",
        "warning" => "warn",
        _ => "",
    }
}

fn message(entry: &Value) -> String {
    scalar(entry, "message").unwrap_or_else(|| {
        let method = scalar(entry, "method").unwrap_or_default();
        let path = scalar(entry, "path")
            .or_else(|| scalar(entry, "endpoint"))
            .unwrap_or_default();
        format!("{method} {path}").trim().to_owned()
    })
}

pub(crate) fn row(entry: &Value, zone: Tz) -> Row {
    let mut details = Vec::new();
    if let Some(seconds) = entry["seconds"].as_f64() {
        details.push(format!("{} s", format::number(seconds)));
    }
    details.extend(scalar(entry, "ip"));
    Row {
        id: scalar(entry, "id").unwrap_or_default(),
        time: time(&entry["ts"], zone, SHORT),
        full: time(&entry["ts"], zone, FULL),
        level: level(entry),
        tone: tone(entry),
        text: message(entry),
        details: details.join(" · "),
        more: entry["truncated"] == Value::Bool(true),
        repeated: None,
    }
}

pub(crate) fn group(group: &Value, zone: Tz) -> Row {
    let count = group["count"].as_i64().unwrap_or_default();
    let times = if count == 1 { "time" } else { "times" };
    let mut row = row(group, zone);
    row.time = time(&group["last"], zone, SHORT);
    row.full = time(&group["last"], zone, FULL);
    row.details = String::new();
    row.repeated = Some((
        format!("{} {times}", format::integer(count)),
        time(&group["first"], zone, SHORT),
    ));
    row
}

pub(crate) fn entry(entry: &Value, nginx: bool, zone: Tz) -> Entry {
    let body = if nginx {
        let labels = [
            ("method", "Method"),
            ("target", "Target"),
            ("path", "Path"),
            ("endpoint", "Endpoint"),
            ("protocol", "Protocol"),
            ("status", "Status"),
            ("bytes", "Bytes"),
            ("seconds", "Seconds"),
            ("ip", "Address"),
            ("user", "User"),
            ("referer", "Referrer"),
            ("user_agent", "User agent"),
        ];
        Body::Request(
            labels
                .into_iter()
                .filter_map(|(name, label)| {
                    let value = scalar(entry, name)?;
                    (!value.is_empty()).then_some((label, value))
                })
                .collect(),
        )
    } else {
        record(entry)
    };
    Entry {
        time: time(&entry["ts"], zone, FULL),
        level: level(entry),
        tone: tone(entry),
        message: message(entry),
        body,
    }
}

fn record(entry: &Value) -> Body {
    let thrown = &entry["exception"];
    let part = |name| scalar(thrown, name).filter(|part| !part.is_empty());
    let (class, message, file, line) = (part("class"), part("message"), part("file"), part("line"));
    let any = class.is_some() || message.is_some() || file.is_some() || line.is_some();
    let exception = any.then(|| Exception {
        class: class.unwrap_or_else(|| "Exception".to_owned()),
        message: message.unwrap_or_default(),
        place: match (file, line) {
            (Some(file), Some(line)) => format!("{file}:{line}"),
            (Some(file), None) => file,
            _ => String::new(),
        },
    });
    let context = &entry["context"];
    let empty = context.is_null()
        || context.as_object().is_some_and(serde_json::Map::is_empty)
        || context.as_array().is_some_and(Vec::is_empty);
    let mut trace: Vec<(bool, Vec<String>)> = Vec::new();
    for line in entry["trace"].as_array().into_iter().flatten() {
        let Some(line) = line.as_str() else {
            continue;
        };
        let path = line.replace('\\', "/");
        let vendor = ["/vendor/", "{main}", "[internal function]"]
            .iter()
            .any(|mark| path.contains(mark));
        match trace.last_mut() {
            Some((last, lines)) if *last == vendor => lines.push(line.to_owned()),
            _ => trace.push((vendor, vec![line.to_owned()])),
        }
    }
    Body::Record {
        channel: scalar(entry, "channel").unwrap_or_default(),
        exception,
        // A `Value` always writes out.
        context: (!empty).then(|| serde_json::to_string_pretty(context).unwrap_or_default()),
        trace,
    }
}
