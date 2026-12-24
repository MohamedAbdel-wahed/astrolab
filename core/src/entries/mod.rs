//! Reading log entries (`docs/log-entries.md`): the engine reads, filters, masks and pages the
//! files of a log source, newest first, for a viewer.
//!
//! A file is read backwards, one [`Blocks`] per file, and the files are merged by time. A record of
//! the `laravel` and `nginx_error` parsers runs from a line with a header to the next such line;
//! for the others a line is a record. An entry and a cursor name a file by its inode and a place in it, so they stay
//! good across appends and renames.
mod mask;
mod read;
mod shape;

use crate::{
    Error,
    config::{Config, LogParser, SourceConfig},
    error::{LimitName, SpecIssue},
    limits::{
        CancellationToken,
        runtime::{Budget, Permit},
    },
    parsers::{
        LineParser, MoneyPolicy, ParseStats,
        jsonl::{JsonlFieldMap, JsonlParser},
        laravel::LaravelParser,
        nginx::{COMBINED_REQUEST_TIME, NginxParser},
        nginx_error::NginxErrorParser,
    },
    paths::SourceDir,
    spec::Ident,
    timestamp::Timestamp,
};
use read::{BLOCK, Blocks, Meter, Stop};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use shape::{Allow, Format, Parsed};
use std::collections::{BTreeMap, HashMap};

/// The bytes one request may read.
const LIST_SHARE: u64 = 64 * 1024 * 1024;
const GROUPS_SHARE: u64 = 256 * 1024 * 1024;
/// Entries may be this much out of order, and a file's time this much behind its last entry.
const SLACK: i64 = 60_000_000;
/// Characters of a message outside mode `entry`.
const MESSAGE_CHARS: usize = 500;
/// The longest header: a datetime, a channel and a level.
const HEADER_BYTES: u64 = 256;
/// A cursor travels in a page address.
const MAX_CURSOR_BYTES: usize = 2000;
/// What is read of a file to know how old its first entry is.
const FIRST_BYTES: u64 = 4096;
/// Members of an entry that only mode `entry` shows.
const DETAILS: [&str; 8] = [
    "context",
    "trace",
    "exception",
    "target",
    "protocol",
    "referer",
    "user_agent",
    "user",
];
/// The same, for an entry of nginx's error log, beside [`DETAILS`].
const ERROR_DETAILS: [&str; 4] = ["endpoint", "server", "host", "upstream"];

/// The most entries a request may ask to pass over, and to count after its page.
const MAX_OFFSET: u64 = 100_000;
const MAX_COUNT: u64 = 10_000;

/// The answer to one request.
#[derive(Debug, Serialize)]
pub struct Answer {
    /// The source asked about.
    pub source: String,
    /// `laravel`, `nginx`, `jsonl` or `nginx_error`.
    pub parser: &'static str,
    /// Modes `list` and `entry`, newest first.
    pub entries: Vec<Value>,
    /// Mode `groups`, the most recent first.
    pub groups: Vec<Value>,
    /// How to go on, or `None` when there is nothing older.
    pub next: Option<String>,
    /// `false` when the request stopped after reading its share of bytes.
    pub complete: bool,
    /// The oldest time looked at.
    pub reached: Option<Timestamp>,
    /// Lines that belong to no entry.
    pub unreadable_lines: u64,
    /// Where `count` was asked: how many more entries, or groups, follow these.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remaining: Option<u64>,
    /// `false` when counting stopped before the end, so that there are at least `remaining`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remaining_exact: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    source: String,
    mode: Option<String>,
    id: Option<String>,
    from: Option<Timestamp>,
    to: Option<Timestamp>,
    levels: Option<Vec<String>>,
    status_min: Option<u64>,
    status_max: Option<u64>,
    path: Option<String>,
    ip: Option<String>,
    min_seconds: Option<f64>,
    search: Option<String>,
    limit: Option<u64>,
    offset: Option<u64>,
    count: Option<u64>,
    cursor: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    List,
    Groups,
    Entry,
}

fn invalid(issue: SpecIssue) -> Error {
    Error::SpecInvalid { issue }
}

/// Parses the payload and checks every value by hand.
fn request(bytes: &[u8], config: &Config) -> Result<(Request, Mode), Error> {
    let ceiling = config.limits.max_spec_bytes;
    if bytes.len() as u64 > ceiling {
        return Err(Error::LimitExceeded {
            limit: LimitName::MaxSpecBytes,
            value: ceiling,
        });
    }
    // An array would also deserialise.
    if !bytes.trim_ascii_start().starts_with(b"{") {
        return Err(invalid(SpecIssue::Shape));
    }
    let r: Request = serde_json::from_slice(bytes).map_err(|_| invalid(SpecIssue::Shape))?;
    let mode = match r.mode.as_deref() {
        None | Some("list") => Mode::List,
        Some("groups") => Mode::Groups,
        Some("entry") => Mode::Entry,
        Some(_) => return Err(invalid(SpecIssue::Shape)),
    };
    let sized =
        |s: &Option<String>, max: usize| s.as_ref().is_none_or(|s| !s.is_empty() && s.len() <= max);
    let status = |s: Option<u64>| s.is_none_or(|s| (100..=599).contains(&s));
    let ok = r.id.is_some() == (mode == Mode::Entry)
        && sized(&r.id, 64)
        && sized(&r.path, 512)
        && sized(&r.ip, 64)
        && sized(&r.search, 200)
        && r.cursor.is_none() | (mode == Mode::List)
        && r.levels.as_ref().is_none_or(|l| {
            (1..=16).contains(&l.len()) && l.iter().all(|n| !n.is_empty() && n.len() <= 64)
        })
        && status(r.status_min)
        && status(r.status_max)
        && r.min_seconds.is_none_or(|s| s.is_finite() && s >= 0.0)
        && r.limit.is_none_or(|l| (1..=200).contains(&l))
        && (r.offset.is_none() && r.count.is_none()) | (mode != Mode::Entry)
        && r.offset.is_none_or(|o| o <= MAX_OFFSET)
        && r.count.is_none_or(|c| (1..=MAX_COUNT).contains(&c));
    if !ok {
        return Err(invalid(SpecIssue::Shape));
    }
    if let (Some(from), Some(to)) = (r.from, r.to)
        && from.micros() > to.micros()
    {
        return Err(invalid(SpecIssue::TimeRange));
    }
    Ok((r, mode))
}

/// Where reading stands in one file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Place {
    /// Records that start before this are still to be read; 0 when the file is finished.
    at: u64,
    /// No record starts from here to `at`.
    low: u64,
    /// Records at or after the cursor's mark are still being passed over.
    skipping: bool,
}

/// An entry's place in the order of entries: its time, its file and where it starts.
type Key = (i64, u64, u64);

/// A file the cursor does not name is finished, or not reached yet, or new: in each case what it
/// has at or after the mark was given already or is newer than the first page, and what is before
/// the mark is still to be given.
#[derive(Debug, Default, PartialEq, Eq)]
struct Cursor {
    /// The lowest entry looked at.
    mark: Option<Key>,
    /// The files that are partly read.
    places: BTreeMap<u64, Place>,
}

fn base36(mut n: u64) -> String {
    let mut digits = Vec::new();
    loop {
        digits.push(char::from_digit((n % 36) as u32, 36).unwrap_or('0'));
        n /= 36;
        if n == 0 {
            return digits.iter().rev().collect();
        }
    }
}

fn from36(s: &str) -> Option<u64> {
    s.bytes()
        .all(|b| b.is_ascii_digit() || b.is_ascii_lowercase())
        .then(|| u64::from_str_radix(s, 36).ok())?
}

impl Cursor {
    /// `2_[<time>.<inode>.<start>]_<inode>.<at>[.<at - low>][~]_...`, numbers in base 36, `~` for
    /// a file that is still passing over records.
    fn write(&self) -> String {
        let mut out = String::from("2_");
        if let Some((time, ino, start)) = self.mark {
            let sign = if time < 0 { "-" } else { "" };
            let time = base36(time.unsigned_abs());
            out.push_str(&format!("{sign}{time}.{}.{}", base36(ino), base36(start)));
        }
        for (&ino, p) in &self.places {
            out.push_str(&format!("_{}.{}", base36(ino), base36(p.at)));
            if p.at > p.low {
                out.push('.');
                out.push_str(&base36(p.at - p.low));
            }
            if p.skipping {
                out.push('~');
            }
        }
        out
    }

    fn read(text: &str) -> Option<Self> {
        if text.len() > MAX_CURSOR_BYTES {
            return None;
        }
        let mut parts = text.split('_');
        if parts.next()? != "2" {
            return None;
        }
        let mark = match parts.next()? {
            "" => None,
            mark => {
                let mut fields = mark.split('.');
                let time = fields.next()?;
                let time = match time.strip_prefix('-') {
                    Some(t) => 0i64.checked_sub_unsigned(from36(t)?)?,
                    None => i64::try_from(from36(time)?).ok()?,
                };
                let key = (time, from36(fields.next()?)?, from36(fields.next()?)?);
                if fields.next().is_some() {
                    return None;
                }
                Some(key)
            }
        };
        let mut places = BTreeMap::new();
        for part in parts {
            let (part, skipping) = match part.strip_suffix('~') {
                Some(part) => (part, true),
                None => (part, false),
            };
            let fields: Vec<&str> = part.split('.').collect();
            let (ino, at, back) = match fields.as_slice() {
                [ino, at] => (ino, from36(at)?, 0),
                [ino, at, back] => (ino, from36(at)?, from36(back)?),
                _ => return None,
            };
            let low = at.checked_sub(back)?;
            let place = Place { at, low, skipping };
            if at == 0 || places.insert(from36(ino)?, place).is_some() {
                return None;
            }
        }
        Some(Self { mark, places })
    }
}

/// A file of the source, as the listing found it.
struct Listed {
    name: String,
    ino: u64,
    /// Microseconds.
    changed: i64,
    len: u64,
}

fn identity(meta: &std::fs::Metadata) -> u64 {
    #[cfg(unix)]
    {
        std::os::unix::fs::MetadataExt::ino(meta)
    }
    // No source directory opens on other platforms.
    #[cfg(not(unix))]
    {
        let _ = meta;
        0
    }
}

/// When the file last changed, in microseconds.
fn changed(meta: &std::fs::Metadata) -> i64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.mtime()
            .saturating_mul(1_000_000)
            .saturating_add(meta.mtime_nsec() / 1000)
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        i64::MAX
    }
}

/// Why the listing is out of date.
enum Trouble {
    /// A file was renamed or removed after it was listed: look again.
    Moved,
    Fail(Error),
}
impl From<Error> for Trouble {
    fn from(error: Error) -> Self {
        Self::Fail(error)
    }
}

fn open(dir: &SourceDir, listed: &Listed, meter: &Meter) -> Result<Blocks, Trouble> {
    let file = match dir.open_file(&listed.name) {
        Ok(file) => file.into_file(),
        Err(Error::IoError {
            kind: crate::error::IoKind::NotFound,
            ..
        }) => return Err(Trouble::Moved),
        Err(e) => return Err(e.into()),
    };
    let meta = file.metadata().map_err(|e| meter.io(&e))?;
    if identity(&meta) != listed.ino {
        return Err(Trouble::Moved);
    }
    Ok(Blocks::new(file, listed.len.min(meta.len())))
}

/// The files of the source, the most recently changed first.
fn list(dir: &SourceDir, config: &Config, meter: &Meter) -> Result<Vec<Listed>, Error> {
    let names = dir.list()?;
    let most = config.limits.max_partitions_scanned;
    if names.len() as u64 > most {
        return Err(Error::LimitExceeded {
            limit: LimitName::MaxPartitionsScanned,
            value: most,
        });
    }
    let mut files = Vec::new();
    for name in names {
        if crate::paths::is_compressed(&name) {
            continue;
        }
        meter.budget.check()?;
        let file = match dir.open_file(&name) {
            Ok(file) => file.into_file(),
            Err(Error::IoError {
                kind: crate::error::IoKind::NotFound,
                ..
            }) => continue,
            Err(e) => return Err(e),
        };
        let meta = file.metadata().map_err(|e| meter.io(&e))?;
        let changed = changed(&meta);
        files.push(Listed {
            name,
            ino: identity(&meta),
            changed,
            len: meta.len(),
        });
    }
    files.sort_by(|a, b| b.changed.cmp(&a.changed).then(b.ino.cmp(&a.ino)));
    Ok(files)
}

/// A record found and not yet used.
struct Head {
    start: u64,
    ts: Timestamp,
    /// The record was longer than `max_record_bytes`.
    cut: bool,
    data: Vec<u8>,
    parsed: Parsed,
}

/// Up to `max` bytes of the record in `start..end`, without its line end, and whether it is longer.
fn record(
    blocks: &mut Blocks,
    start: u64,
    end: u64,
    max: u64,
    meter: &Meter,
) -> Result<(Vec<u8>, bool), Error> {
    // Two more than the limit: a line end is not part of the record.
    let take = (end - start).min(max.saturating_add(2));
    let mut data = blocks.bytes(start, take, meter)?;
    while matches!(data.last(), Some(b'\n' | b'\r')) {
        data.pop();
    }
    let max = usize::try_from(max).unwrap_or(usize::MAX);
    let cut = data.len() > max || end - start > take;
    data.truncate(max);
    Ok((data, cut))
}

/// Whether lines that do not start a record belong to the one before.
fn multiline(format: &Format) -> bool {
    matches!(format, Format::Laravel(_) | Format::NginxError(_))
}

/// The time in the header of this line, if the format has records of several lines and the line
/// starts one.
fn header_time(format: &Format, line: &[u8]) -> Option<Timestamp> {
    let line = line.split(|&b| b == b'\n').next()?;
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    let text = match std::str::from_utf8(line) {
        Ok(text) => text,
        Err(e) => std::str::from_utf8(line.get(..e.valid_up_to())?).ok()?,
    };
    match format {
        Format::Laravel(parser) => Some(parser.header(text)?.ts),
        Format::NginxError(parser) => Some(parser.header(text)?.ts),
        Format::Nginx(_) | Format::Jsonl(_) => None,
    }
}

/// The time of the record that starts with this line, if one does.
fn line_time(format: &Format, text: &[u8]) -> Result<Option<Timestamp>, Error> {
    let line = text.split(|&b| b == b'\n').next().unwrap_or(&[]);
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    let mut stats = ParseStats::default();
    Ok(match format {
        Format::Laravel(_) | Format::NginxError(_) => header_time(format, line),
        Format::Nginx(p) => p.parse_line(line, &mut stats)?.map(|r| r.time_local),
        Format::Jsonl(p) => p.parse_line(line, &mut stats)?.map(|r| r.ts),
    })
}

/// Reads the record in `start..end`; `None` for a line that is no entry.
fn parse(
    format: &Format,
    blocks: &mut Blocks,
    start: u64,
    end: u64,
    max: u64,
    meter: &Meter,
) -> Result<Option<Head>, Error> {
    let (data, cut) = record(blocks, start, end, max, meter)?;
    let mut stats = ParseStats::default();
    let (ts, parsed) = match format {
        Format::Laravel(parser) => {
            let text = String::from_utf8_lossy(&data);
            let text = text.replace("\r\n", "\n");
            let Some(head) = parser.header(&text) else {
                return Ok(None);
            };
            let parsed = Parsed::Laravel {
                channel: head.channel.to_owned(),
                level: head.level.to_owned(),
                body: text.get(head.body..).unwrap_or("").to_owned(),
            };
            (head.ts, parsed)
        }
        Format::NginxError(parser) => {
            let text = String::from_utf8_lossy(&data).replace("\r\n", "\n");
            let Some(r) = parser.record(&text, data.len(), !cut) else {
                return Ok(None);
            };
            (r.ts, Parsed::NginxError(Box::new(r)))
        }
        // A line cut short is another line: it is not read at all.
        _ if cut => return Ok(None),
        Format::Nginx(parser) => match parser.parse_line(&data, &mut stats)? {
            Some(r) => (r.time_local, Parsed::Nginx(Box::new(r))),
            None => return Ok(None),
        },
        Format::Jsonl(parser) => match parser.parse_line(&data, &mut stats)? {
            Some(r) => (r.ts, Parsed::Json(Box::new(r))),
            None => return Ok(None),
        },
    };
    Ok(Some(Head {
        start,
        ts,
        cut,
        data,
        parsed,
    }))
}

/// A file being read.
struct Open {
    ino: u64,
    blocks: Blocks,
    place: Place,
    head: Option<Head>,
    /// Lines passed that wait for the header above them.
    loose: u64,
    /// Opened by this request, with nothing taken from it: the cursor may leave it out.
    fresh: bool,
}
impl Open {
    /// Finds the next record going backwards, unless there is one already.
    fn advance(
        &mut self,
        format: &Format,
        max: u64,
        meter: &mut Meter,
        unreadable: &mut u64,
    ) -> Result<(), Stop> {
        while self.head.is_none() && self.place.at > 0 {
            if self.place.low == 0 {
                *unreadable += std::mem::take(&mut self.loose);
                self.place.at = 0;
                break;
            }
            let start = self.blocks.line_start_before(&mut self.place.low, meter)?;
            if multiline(format) {
                let line = self.blocks.bytes(start, HEADER_BYTES, meter)?;
                if header_time(format, &line).is_none() {
                    self.loose += 1;
                    continue;
                }
            }
            match parse(format, &mut self.blocks, start, self.place.at, max, meter)? {
                Some(head) => {
                    meter.budget.reserve(head.data.len() as u64)?;
                    self.loose = 0;
                    self.head = Some(head);
                }
                None => {
                    *unreadable += 1;
                    self.place.at = start;
                }
            }
        }
        Ok(())
    }

    /// Takes the record found: what is left ends where it starts.
    fn take(&mut self, meter: &mut Meter) -> Option<Head> {
        let head = self.head.take()?;
        meter.budget.release(head.data.len() as u64);
        self.place.at = head.start;
        self.place.low = head.start;
        self.fresh = false;
        Some(head)
    }

    fn saved(&self) -> Place {
        let mut place = self.place;
        if let Some(head) = &self.head {
            // The next search finds this record again, at once.
            place.low = head.start + 1;
        }
        place
    }

    /// Moves `place` down to the first record at or after `bound`, by halving.
    fn seek(&mut self, format: &Format, bound: i64, meter: &mut Meter) -> Result<(), Stop> {
        let mut low = 0;
        while self.place.at - low > BLOCK {
            let mid = low + (self.place.at - low) / 2;
            let mut search = mid + 1;
            // The record that holds `mid`.
            let found = loop {
                if search == 0 {
                    break None;
                }
                let start = self.blocks.line_start_before(&mut search, meter)?;
                let line = self
                    .blocks
                    .bytes(start, BLOCK.min(mid - low + BLOCK), meter)?;
                if let Some(time) = line_time(format, &line)? {
                    break Some((start, time));
                }
                // Below `low` every record is older than the bound already.
                if start <= low {
                    break None;
                }
            };
            match found {
                Some((start, time)) if time.micros() >= bound => {
                    self.place.at = start;
                    self.place.low = start;
                }
                _ => low = mid,
            }
        }
        Ok(())
    }
}

/// What a request asks of each entry.
struct Filter<'a> {
    allow: Allow<'a>,
    request: &'a Request,
    /// The needle in lower case, and whether the raw record can rule it out.
    search: Option<(String, bool)>,
}
impl Filter<'_> {
    fn level(&self, head: &Head) -> bool {
        self.request.levels.as_ref().is_none_or(|levels| {
            head.parsed
                .level()
                .is_some_and(|level| levels.iter().any(|l| l.eq_ignore_ascii_case(level)))
        })
    }

    /// Whether the entry passes, for one that is only counted: its fields are made only when a
    /// filter looks at them.
    fn keeps(&self, head: &Head) -> bool {
        let r = self.request;
        let looks = self.search.is_some()
            || r.status_min.is_some()
            || r.status_max.is_some()
            || r.path.is_some()
            || r.ip.is_some()
            || r.min_seconds.is_some();
        if looks {
            self.pass(head).is_some()
        } else {
            self.level(head)
        }
    }

    /// The entry's fields if it passes, without the time, which the caller checked.
    fn pass(&self, head: &Head) -> Option<Map<String, Value>> {
        let r = self.request;
        if !self.level(head) {
            return None;
        }
        if let Some((needle, true)) = &self.search
            && memchr::memmem::find(&head.data.to_ascii_lowercase(), needle.as_bytes()).is_none()
        {
            return None;
        }
        let brief = self.search.is_none();
        let fields = shape::fields(&head.parsed, head.cut, brief, &self.allow);
        let status = fields.get("status").and_then(Value::as_u64);
        if r.status_min.is_some_and(|m| status.is_none_or(|s| s < m))
            || r.status_max.is_some_and(|m| status.is_none_or(|s| s > m))
        {
            return None;
        }
        if let Some(ip) = &r.ip
            && fields.get("ip").and_then(Value::as_str) != Some(ip.as_str())
        {
            return None;
        }
        if let Some(part) = &r.path
            && !fields
                .get("path")
                .and_then(Value::as_str)
                .is_some_and(|p| p.contains(part.as_str()))
        {
            return None;
        }
        if let Some(least) = r.min_seconds
            && fields
                .get("seconds")
                .and_then(Value::as_f64)
                .is_none_or(|s| s < least)
        {
            return None;
        }
        if let Some((needle, _)) = &self.search
            && !shape::shows(&fields, needle)
        {
            return None;
        }
        Some(fields)
    }
}

/// Cuts a message to its first characters; says whether it did.
fn shorten(value: &mut Value) -> bool {
    if let Value::String(s) = value
        && let Some((at, _)) = s.char_indices().nth(MESSAGE_CHARS)
    {
        s.truncate(at);
        return true;
    }
    false
}

/// An entry as it is sent.
fn entry(
    ino: u64,
    head: &Head,
    mut fields: Map<String, Value>,
    whole: bool,
    allow: &Allow<'_>,
    nginx: bool,
) -> Value {
    fields.insert("id".into(), format!("{ino}-{}", head.start).into());
    if allow.has(if nginx { "time_local" } else { "ts" }) {
        fields.insert("ts".into(), head.ts.to_string().into());
    }
    if !whole {
        let mut more = head.cut;
        let error: &[&str] = match head.parsed {
            Parsed::NginxError(_) => &ERROR_DETAILS,
            _ => &[],
        };
        for &name in DETAILS.iter().chain(error) {
            let detail = fields.remove(name);
            more |=
                detail.is_some_and(|d| !d.is_null() && d.as_array().is_none_or(|a| !a.is_empty()));
        }
        if let Some(message) = fields.get_mut("message") {
            more |= shorten(message);
        }
        if !nginx {
            fields.insert("truncated".into(), more.into());
        }
    } else if !nginx {
        fields.insert("truncated".into(), head.cut.into());
    }
    Value::Object(fields)
}

struct Group {
    members: Map<String, Value>,
    count: u64,
    first: Timestamp,
    last: Timestamp,
}

#[derive(Default)]
struct Groups {
    by_kind: HashMap<String, usize>,
    all: Vec<Group>,
}
impl Groups {
    fn add(
        &mut self,
        ino: u64,
        head: &Head,
        mut fields: Map<String, Value>,
        meter: &mut Meter,
    ) -> Result<(), Error> {
        let nginx = matches!(head.parsed, Parsed::Nginx(_));
        let shared: &[&str] = if nginx {
            &["status", "method", "endpoint"]
        } else {
            &["level", "channel"]
        };
        let mut key: Vec<Value> = shared.iter().map(|m| json!(fields.get(*m))).collect();
        if let Some(message) = fields.get("message").and_then(Value::as_str) {
            key.push(shape::kind_of(message).into());
        }
        let key = Value::Array(key).to_string();
        if let Some(group) = self.by_kind.get(&key).and_then(|&i| self.all.get_mut(i)) {
            group.count += 1;
            group.first = if head.ts.micros() < group.first.micros() {
                head.ts
            } else {
                group.first
            };
            return Ok(());
        }
        meter.budget.groups(self.all.len() + 1)?;
        fields.retain(|m, _| shared.contains(&m.as_str()) || m == "message");
        if let Some(message) = fields.get_mut("message") {
            shorten(message);
        }
        fields.insert("id".into(), format!("{ino}-{}", head.start).into());
        // The key, the message of 500 characters and the containers around them.
        meter.budget.reserve(2 * key.len() as u64 + 4096)?;
        self.by_kind.insert(key, self.all.len());
        self.all.push(Group {
            members: fields,
            count: 1,
            first: head.ts,
            last: head.ts,
        });
        Ok(())
    }

    fn finish(mut self, offset: usize, limit: usize, timed: bool) -> Vec<Value> {
        self.all.sort_by_key(|g| std::cmp::Reverse(g.last.micros()));
        self.all
            .into_iter()
            .skip(offset)
            .take(limit)
            .map(|g| {
                let mut members = g.members;
                members.insert("count".into(), g.count.into());
                if timed {
                    members.insert("first".into(), g.first.to_string().into());
                    members.insert("last".into(), g.last.to_string().into());
                }
                Value::Object(members)
            })
            .collect()
    }
}

/// Everything a request needs that does not change while it reads.
struct Query<'a> {
    format: Format,
    filter: Filter<'a>,
    request: &'a Request,
    mode: Mode,
    limit: usize,
    max_record: u64,
}

/// The cursor of a list that goes on below `mark`.
fn save(opened: &[Open], mark: Option<Key>) -> Result<String, Error> {
    let places = opened
        .iter()
        .filter(|f| f.place.at > 0)
        // Untouched, and wholly older than the mark: it is found again by its time.
        .filter(|f| {
            !f.fresh
                || f.head
                    .as_ref()
                    .is_none_or(|h| mark.is_none_or(|m| h.ts.micros().saturating_add(SLACK) >= m.0))
        })
        .map(|f| (f.ino, f.saved()))
        .collect();
    let cursor = Cursor { mark, places }.write();
    if let Some(fits) = cursor.get(..MAX_CURSOR_BYTES)
        && cursor.len() > MAX_CURSOR_BYTES
    {
        // Never a cursor cut short: too many files are being written at once.
        return Err(Error::LimitExceeded {
            limit: LimitName::MaxPartitionsScanned,
            value: fits.matches('_').count() as u64 - 1,
        });
    }
    Ok(cursor)
}

/// Lists, groups or one entry, newest first.
fn gather(
    query: &Query<'_>,
    dir: &SourceDir,
    files: &[Listed],
    cursor: &Cursor,
    meter: &mut Meter,
    answer: &mut Answer,
) -> Result<(), Trouble> {
    let r = query.request;
    let format = &query.format;
    let from = r.from.map(|t| t.micros());
    let floor = from.map(|f| f.saturating_sub(SLACK));
    let to = r.to.map(|t| t.micros());
    let mut opened: Vec<Open> = Vec::new();
    let mut waiting: Vec<&Listed> = Vec::new();
    let mut seen_inodes = std::collections::BTreeSet::new();
    for listed in files {
        if !seen_inodes.insert(listed.ino) {
            continue;
        }
        match cursor.places.get(&listed.ino) {
            Some(&saved) => {
                let blocks = open(dir, listed, meter)?;
                // A file that became shorter is not the one the cursor knows.
                let place = if saved.at > blocks.len {
                    Place {
                        at: 0,
                        low: 0,
                        skipping: false,
                    }
                } else {
                    saved
                };
                meter.budget.reserve(BLOCK)?;
                opened.push(Open {
                    ino: listed.ino,
                    blocks,
                    place,
                    head: None,
                    loose: 0,
                    fresh: false,
                });
            }
            None if floor.is_none_or(|f| listed.changed >= f) => waiting.push(listed),
            None => {}
        }
    }
    let mut waiting = waiting.into_iter().peekable();
    // What the cursor the request came with has passed, and what this request reaches.
    let passed = cursor.mark;
    let mut mark = cursor.mark;
    let mut reached: Option<Timestamp> = None;
    let mut groups = Groups::default();
    let mut seen = 0u64;
    let mut skip = r.offset.unwrap_or(0);
    // Set once the page is full: where the next one starts, and the lines passed until then.
    let mut page_end: Option<(String, u64)> = None;
    let mut remaining = 0u64;
    let mut capped = false;
    let mut outcome = || -> Result<bool, Trouble> {
        loop {
            meter.budget.check()?;
            for file in &mut opened {
                match file.advance(
                    format,
                    query.max_record,
                    meter,
                    &mut answer.unreadable_lines,
                ) {
                    Ok(()) => {}
                    Err(Stop::Share) => return Ok(false),
                    Err(Stop::Fail(e)) => return Err(e.into()),
                }
                if file.place.skipping
                    && let Some(head) = &file.head
                    && passed.is_some_and(|p| (head.ts.micros(), file.ino, head.start) < p)
                {
                    file.place.skipping = false;
                }
            }
            let best = opened
                .iter()
                .enumerate()
                .filter_map(|(i, f)| f.head.as_ref().map(|h| (h.ts.micros(), f.ino, i)))
                .max();
            // A file not opened yet may hold something newer than the best record.
            let next = waiting
                .next_if(|l| best.is_none_or(|(ts, _, _)| l.changed.saturating_add(SLACK) >= ts));
            if let Some(listed) = next {
                let mut blocks = open(dir, listed, meter)?;
                // Nothing at or after this is wanted from a file that was not named.
                let bound = [to, passed.map(|p| p.0)].into_iter().flatten().min();
                if let Some(bound) = bound {
                    // A file that begins later than that is finished, or has nothing to give.
                    let start = blocks.bytes(0, FIRST_BYTES, meter)?;
                    let mut first = None;
                    for line in start.split(|&b| b == b'\n') {
                        first = line_time(format, line)?;
                        if first.is_some() {
                            break;
                        }
                    }
                    if first.is_some_and(|t| t.micros() > bound.saturating_add(SLACK)) {
                        continue;
                    }
                }
                meter.budget.reserve(BLOCK)?;
                let len = blocks.len;
                let mut file = Open {
                    ino: listed.ino,
                    blocks,
                    place: Place {
                        at: len,
                        low: len,
                        skipping: passed.is_some(),
                    },
                    head: None,
                    loose: 0,
                    fresh: true,
                };
                let sought = match bound {
                    Some(bound) => file.seek(format, bound.saturating_add(SLACK), meter),
                    None => Ok(()),
                };
                opened.push(file);
                match sought {
                    Ok(()) => continue,
                    Err(Stop::Share) => return Ok(false),
                    Err(Stop::Fail(e)) => return Err(e.into()),
                }
            }
            let Some((ts, ino, index)) = best else {
                return Ok(true);
            };
            let Some(file) = opened.get_mut(index) else {
                return Ok(true);
            };
            if file.place.skipping {
                file.take(meter);
                continue;
            }
            seen += 1;
            meter.budget.rows(seen)?;
            let Some(head) = file.head.as_ref() else {
                return Ok(true);
            };
            if page_end.is_none() && reached.is_none_or(|old| ts < old.micros()) {
                reached = Some(head.ts);
            }
            if floor.is_some_and(|f| ts < f) {
                file.take(meter);
                file.place = Place {
                    at: 0,
                    low: 0,
                    skipping: false,
                };
                continue;
            }
            let wanted = from.is_none_or(|f| ts >= f) && to.is_none_or(|t| ts < t);
            let list = query.mode == Mode::List;
            let page_full = list && answer.entries.len() == query.limit;
            if list && (skip > 0 || page_full) {
                if wanted && query.filter.keeps(head) {
                    if page_full {
                        // Past the page there is something older; how much, only when asked.
                        if page_end.is_none() {
                            page_end = Some((save(&opened, mark)?, answer.unreadable_lines));
                            meter.share_from_here(LIST_SHARE);
                        }
                        remaining += 1;
                        if r.count.is_none_or(|most| remaining >= most) {
                            capped = true;
                            return Ok(true);
                        }
                    } else {
                        skip -= 1;
                    }
                }
            } else if let Some(fields) = wanted.then(|| query.filter.pass(head)).flatten() {
                if query.mode == Mode::Groups {
                    groups.add(ino, head, fields, meter)?;
                } else {
                    let nginx = matches!(format, Format::Nginx(_));
                    let value = entry(ino, head, fields, false, &query.filter.allow, nginx);
                    meter
                        .budget
                        .reserve(2 * head.data.len().min(4096) as u64 + 1024)?;
                    answer.entries.push(value);
                }
            }
            if let Some(head) = opened.get_mut(index).and_then(|f| f.take(meter)) {
                let key = (ts, ino, head.start);
                mark = Some(mark.map_or(key, |m| m.min(key)));
            }
        }
    };
    let ended = outcome()?;
    answer.reached = reached;
    let filled = query.mode == Mode::List && answer.entries.len() == query.limit;
    answer.complete = ended || filled;
    if let Some((next, unreadable)) = page_end {
        answer.next = Some(next);
        answer.unreadable_lines = unreadable;
    } else if query.mode == Mode::List && !ended {
        answer.next = Some(save(&opened, mark)?);
    }
    if query.mode == Mode::List && r.count.is_some() {
        answer.remaining = Some(remaining);
        answer.remaining_exact = Some(ended && !capped);
    }
    if query.mode == Mode::Groups {
        let nginx = matches!(format, Format::Nginx(_));
        let timed = query
            .filter
            .allow
            .has(if nginx { "time_local" } else { "ts" });
        let offset = usize::try_from(r.offset.unwrap_or(0)).unwrap_or(usize::MAX);
        if let Some(most) = r.count {
            let after = groups.all.len().saturating_sub(offset);
            let after = after.saturating_sub(query.limit) as u64;
            answer.remaining = Some(after.min(most));
            answer.remaining_exact = Some(ended && after <= most);
        }
        answer.groups = groups.finish(offset, query.limit, timed);
    }
    Ok(())
}

/// The one entry an id names, if it is still there.
fn one(
    query: &Query<'_>,
    dir: &SourceDir,
    files: &[Listed],
    meter: &mut Meter,
    answer: &mut Answer,
) -> Result<(), Trouble> {
    let number = |s: &str| {
        s.bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| s.parse::<u64>().ok())?
    };
    let id = query.request.id.as_deref().unwrap_or("");
    let Some((Some(ino), Some(start))) = id.split_once('-').map(|(i, s)| (number(i), number(s)))
    else {
        return Ok(());
    };
    let Some(listed) = files.iter().find(|f| f.ino == ino) else {
        return Ok(());
    };
    let mut blocks = open(dir, listed, meter)?;
    if start >= blocks.len || (start > 0 && blocks.bytes(start - 1, 1, meter)? != b"\n") {
        return Ok(());
    }
    // As much as an entry can show, and a header beyond it.
    let window = blocks.bytes(start, query.max_record.saturating_add(HEADER_BYTES), meter)?;
    let lines = multiline(&query.format);
    let end = memchr::memchr_iter(b'\n', &window)
        .find(|&at| {
            !lines || header_time(&query.format, window.get(at + 1..).unwrap_or(&[])).is_some()
        })
        .map_or_else(
            || {
                if start + window.len() as u64 >= blocks.len {
                    blocks.len
                } else {
                    // Longer than what is shown: any end beyond says so.
                    blocks
                        .len
                        .min(start.saturating_add(query.max_record).saturating_add(3))
                }
            },
            |at| start + at as u64 + 1,
        );
    let Some(head) = parse(
        &query.format,
        &mut blocks,
        start,
        end,
        query.max_record,
        meter,
    )?
    else {
        return Ok(());
    };
    let allow = &query.filter.allow;
    let nginx = matches!(query.format, Format::Nginx(_));
    let fields = shape::fields(&head.parsed, head.cut, false, allow);
    answer.reached = Some(head.ts);
    answer
        .entries
        .push(entry(ino, &head, fields, true, allow, nginx));
    Ok(())
}

/// Answers one `entries` request, whose payload is `request_bytes`.
pub fn run(
    request_bytes: &[u8],
    config: &Config,
    token: &CancellationToken,
) -> Result<Answer, Error> {
    run_sharing(request_bytes, config, token, None)
}

/// Test seam: [`run`] with another share of bytes than the mode's.
#[doc(hidden)]
pub fn run_sharing(
    request_bytes: &[u8],
    config: &Config,
    token: &CancellationToken,
    share: Option<u64>,
) -> Result<Answer, Error> {
    let _permit = Permit::acquire(config.limits.max_concurrent_queries)?;
    let budget = Budget::new(config.limits.clone(), token.clone());
    let (r, mode) = request(request_bytes, config)?;
    let name = Ident::new(&r.source)?;
    let Some(
        source @ SourceConfig::Logs {
            parser,
            log_format,
            endpoint_rules,
            unmatched_endpoint,
            field_map,
            queryable,
            ..
        },
    ) = config.sources.get(&name)
    else {
        return Err(Error::SourceUnknown { source: name });
    };
    let format = match parser {
        LogParser::Laravel => Format::Laravel(LaravelParser::from_source(source)?),
        LogParser::NginxCombinedRequestTime => Format::Nginx(Box::new(NginxParser::with_format(
            log_format.as_deref().unwrap_or(COMBINED_REQUEST_TIME),
            endpoint_rules.clone(),
            *unmatched_endpoint,
        )?)),
        LogParser::NginxError => {
            Format::NginxError(Box::new(NginxErrorParser::from_source(source)?))
        }
        LogParser::Jsonl => {
            let map = match field_map {
                Some(m) => JsonlFieldMap::new(&m.ts, &m.level, &m.channel, &m.message, "context")?,
                None => JsonlFieldMap::default(),
            };
            // A viewer shows money as the log wrote it: the money policy is for reports.
            Format::Jsonl(Box::new(JsonlParser::new(map, MoneyPolicy::none())))
        }
    };
    let nginx = matches!(format, Format::Nginx(_));
    // What only the access log has, and what both logs of nginx have.
    let access = r.status_min.is_some() || r.status_max.is_some() || r.min_seconds.is_some();
    let request = r.path.is_some() || r.ip.is_some();
    let errors = matches!(format, Format::NginxError(_));
    if (nginx && r.levels.is_some()) || (!nginx && access) || (!nginx && !errors && request) {
        return Err(invalid(SpecIssue::SourceQueryMismatch));
    }
    let allow = Allow(queryable);
    let time = if nginx { "time_local" } else { "ts" };
    let ip = if nginx { "remote_addr" } else { "ip" };
    // A filter on a field that is not let out would tell what is in it.
    for (asked, field) in [
        (r.from.is_some() || r.to.is_some(), time),
        (r.levels.is_some(), "level"),
        (r.status_min.is_some() || r.status_max.is_some(), "status"),
        (r.path.is_some(), "path"),
        (r.ip.is_some(), ip),
        (r.min_seconds.is_some(), "request_time"),
    ] {
        if asked && !allow.has(field) {
            return Err(Error::FieldNotAllowed {
                field: Ident::new(field)?,
            });
        }
    }
    let search = r.search.as_ref().map(|s| {
        let needle = s.to_ascii_lowercase();
        let raw = shape::can_prefilter(&needle, &format, config, &r.source);
        (needle, raw)
    });
    let limit = r.limit.unwrap_or(50);
    // A page far back is reached by reading all that is newer.
    let share = share.unwrap_or(if mode == Mode::Groups || r.offset.is_some_and(|o| o > 0) {
        GROUPS_SHARE
    } else {
        LIST_SHARE
    });
    let cursor = match &r.cursor {
        Some(text) => Cursor::read(text).ok_or_else(|| invalid(SpecIssue::Shape))?,
        None => Cursor::default(),
    };
    let query = Query {
        filter: Filter {
            allow,
            request: &r,
            search,
        },
        request: &r,
        mode,
        limit: usize::try_from(limit).unwrap_or(200),
        max_record: config.limits.max_record_bytes,
        format,
    };
    let dir = SourceDir::open(config, &r.source)?;
    let mut meter = Meter::new(budget, share, name.clone());
    // A rotation between the listing and an open is seen: list again.
    for _ in 0..4 {
        let mut answer = Answer {
            source: r.source.clone(),
            parser: query.format.name(),
            entries: Vec::new(),
            groups: Vec::new(),
            next: None,
            complete: true,
            reached: None,
            unreadable_lines: 0,
            remaining: None,
            remaining_exact: None,
        };
        let files = list(&dir, config, &meter)?;
        let done = match mode {
            Mode::Entry => one(&query, &dir, &files, &mut meter, &mut answer),
            _ => gather(&query, &dir, &files, &cursor, &mut meter, &mut answer),
        };
        match done {
            Ok(()) => return Ok(answer),
            Err(Trouble::Moved) => {}
            Err(Trouble::Fail(e)) => return Err(e),
        }
    }
    Err(meter.io(&std::io::ErrorKind::Interrupted.into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cursor_reads_back_and_a_bad_one_is_refused() {
        let place = |at, low, skipping| Place { at, low, skipping };
        let cursor = Cursor {
            mark: Some((-5, 7, 36)),
            places: BTreeMap::from([(8, place(36, 4, false)), (9, place(10, 10, true))]),
        };
        assert_eq!(cursor.write(), "2_-5.7.10_8.10.w_9.a~");
        assert_eq!(Cursor::read(&cursor.write()), Some(cursor));
        assert_eq!(Cursor::read("2_"), Some(Cursor::default()));
        for bad in [
            "",
            "1_",
            "2",
            "2_x",
            "2_1.2",
            "2_1.2.3.4",
            "2__",
            "2__1",
            "2__1.2.3",
            "2__1.0",
            "2__+1.2",
            "2__1.A",
            "2__1.2.3.4",
            "2__1.2_1.2",
        ] {
            assert_eq!(Cursor::read(bad), None, "{bad:?}");
        }
        assert_eq!(Cursor::read(&format!("2__{}.1", "1".repeat(2000))), None);
    }
}
