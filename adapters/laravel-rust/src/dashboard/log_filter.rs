//! What the query string of a log page asks for. A bad value is left out, so a page never fails
//! because of its address.
use astrolab::timestamp::Timestamp;
use serde_json::{Map, Value, json};

use super::{last, range::Range};

pub(crate) const LEVELS: [&str; 8] = [
    "debug",
    "info",
    "notice",
    "warning",
    "error",
    "critical",
    "alert",
    "emergency",
];

pub(crate) const STATUSES: [&str; 4] = ["2xx", "3xx", "4xx", "5xx"];

/// The core's own ceiling: a cursor names a place in every file it has open.
const MAX_CURSOR: usize = 16_384;

const SECOND: i64 = 1_000_000;

#[derive(Debug, Clone)]
pub(crate) struct LogFilter {
    pub range: Range,
    /// One column of the chart: both or neither.
    pub window: Option<(String, String)>,
    pub levels: Vec<String>,
    pub status: Option<&'static str>,
    pub path: Option<String>,
    pub slow: Option<String>,
    pub search: Option<String>,
    pub grouped: bool,
    pub cursor: Option<String>,
    /// Where the first page of a list began, in seconds.
    at: Option<i64>,
}

fn text(pairs: &[(String, String)], name: &str, bytes: usize) -> Option<String> {
    let value = last(pairs, name)?;
    // What was not UTF-8 arrives as the replacement character.
    (!value.is_empty() && value.len() <= bytes && !value.contains('\u{FFFD}'))
        .then(|| value.to_owned())
}

/// An instant with its zone, as the chart's links write it.
fn instant(text: &str) -> Option<i64> {
    let (_, time) = text.split_once('T')?;
    let zone = time.len().checked_sub(6).and_then(|at| time.get(at..));
    let zoned = time.ends_with('Z') || zone.is_some_and(|zone| zone.starts_with(['+', '-']));
    Timestamp::parse(text)
        .ok()
        .filter(|_| zoned)
        .map(|at| at.micros())
}

fn is_level(level: &str) -> bool {
    (1..=32).contains(&level.len())
        && level
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// `level[]=x` as a form sends it, `level[0]=x` and `level=x`.
fn is_level_key(key: &str) -> bool {
    key == "level"
        || key
            .strip_prefix("level[")
            .and_then(|rest| rest.strip_suffix(']'))
            .is_some_and(|index| index.bytes().all(|b| b.is_ascii_digit()))
}

/// Seconds, as `12` or `1.5`.
fn is_slow(value: &str) -> bool {
    let digits = |part: &str, most| {
        (1..=most).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_digit())
    };
    match value.split_once('.') {
        Some((whole, part)) => digits(whole, 6) && digits(part, 3),
        None => digits(value, 6),
    }
}

impl LogFilter {
    pub(crate) fn from(pairs: &[(String, String)], nginx: bool, now: i64) -> Self {
        let window = match (text(pairs, "from", 40), text(pairs, "to", 40)) {
            (Some(from), Some(to)) => match (instant(&from), instant(&to)) {
                (Some(start), Some(end)) if start < end => Some((from, to)),
                _ => None,
            },
            _ => None,
        };
        let mut levels: Vec<String> = Vec::new();
        for (key, value) in pairs {
            if !nginx && is_level_key(key) && is_level(value) {
                let level = value.to_ascii_lowercase();
                if levels.len() < 16 && !levels.contains(&level) {
                    levels.push(level);
                }
            }
        }
        let status = last(pairs, "status")
            .filter(|_| nginx)
            .and_then(|asked| STATUSES.into_iter().find(|status| *status == asked));
        let at = text(pairs, "at", 11)
            .filter(|at| at.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|at| at.parse().ok())
            .filter(|at| *at > 0 && *at <= now / SECOND);
        Self {
            range: Range::from(last(pairs, "range")),
            window,
            levels,
            status,
            path: text(pairs, "path", 512).filter(|_| nginx),
            slow: text(pairs, "slow", 12).filter(|slow| nginx && is_slow(slow)),
            search: text(pairs, "q", 200),
            grouped: last(pairs, "view") == Some("groups"),
            cursor: text(pairs, "cursor", MAX_CURSOR),
            at,
        }
    }

    /// True when something besides the range narrows the list.
    pub(crate) fn narrows(&self) -> bool {
        self.window.is_some()
            || !self.levels.is_empty()
            || self.status.is_some()
            || self.path.is_some()
            || self.slow.is_some()
            || self.search.is_some()
    }

    pub(crate) fn without_cursor(&self) -> Self {
        Self {
            cursor: None,
            at: None,
            ..self.clone()
        }
    }

    /// The members of an `entries` request. `timed`: false where the source does not let its time
    /// out, which the core would refuse.
    pub(crate) fn request(&self, source: &str, timed: bool, now: i64) -> Map<String, Value> {
        let mut asked = Map::new();
        let mut set = |name: &str, value: Value| {
            asked.insert(name.to_owned(), value);
        };
        set("source", json!(source));
        match &self.window {
            _ if !timed => {}
            Some((from, to)) => {
                set("from", json!(from));
                set("to", json!(to));
            }
            // The core takes instants only. The older pages of one list keep the first page's
            // start, so that they ask the question the cursor came from.
            None => {
                let at = self.at.unwrap_or(now / SECOND);
                let since = (at - i64::from(self.range.hours()) * 3_600) * SECOND;
                if let Ok(since) = Timestamp::from_micros(since) {
                    set("from", json!(since.to_string()));
                }
            }
        }
        if !self.levels.is_empty() {
            set("levels", json!(self.levels));
        }
        if let Some(status) = self.status {
            let first = u64::from(status.as_bytes()[0] - b'0') * 100;
            set("status_min", json!(first));
            set("status_max", json!(first + 99));
        }
        if let Some(path) = &self.path {
            set("path", json!(path));
        }
        if let Some(seconds) = self.slow.as_deref().and_then(|s| s.parse::<f64>().ok()) {
            set("min_seconds", json!(seconds));
        }
        if let Some(search) = &self.search {
            set("search", json!(search));
        }
        if let Some(cursor) = &self.cursor {
            set("cursor", json!(cursor));
        }
        asked
    }

    /// The query string that asks for the same again, the place in the list aside.
    pub(crate) fn params(&self) -> Vec<(&'static str, String)> {
        let mut params = vec![("range", self.range.key.to_owned())];
        if let Some((from, to)) = &self.window {
            params.push(("from", from.clone()));
            params.push(("to", to.clone()));
        }
        params.extend(self.levels.iter().map(|level| ("level[]", level.clone())));
        let rest = [
            ("status", self.status.map(str::to_owned)),
            ("path", self.path.clone()),
            ("slow", self.slow.clone()),
            ("q", self.search.clone()),
            ("view", self.grouped.then(|| "groups".to_owned())),
        ];
        params.extend(rest.into_iter().filter_map(|(k, v)| v.map(|v| (k, v))));
        params
    }

    /// The same, at a place in the list.
    pub(crate) fn older(&self, cursor: &str, now: i64) -> Vec<(&'static str, String)> {
        let mut params = self.params();
        params.push(("cursor", cursor.to_owned()));
        if self.window.is_none() {
            params.push(("at", self.at.unwrap_or(now / SECOND).to_string()));
        }
        params
    }

    /// Where this page is, for the way back from an entry.
    pub(crate) fn here(&self, now: i64) -> Vec<(&'static str, String)> {
        match &self.cursor {
            Some(cursor) => self.older(cursor, now),
            None => self.params(),
        }
    }
}
