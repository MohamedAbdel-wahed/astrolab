//! One pass over a plan's rows.
//!
//! The work is cut into tasks in scan order: a run of whole lines of a raw file, or one part. A
//! task is turned into [`Chunk`]s without any state of the query (parsed, projected to the
//! query's fields, filtered), so they can be made on several threads. One thread then takes them
//! **in task order** and does everything that depends on what came before: row numbers and
//! limits, memory, batches, and the analysis itself. So an answer, or the first error, does not
//! depend on the number of threads.
//!
//! # Memory
//!
//! Files are read by their own thread, so that waiting for the disk takes no time from the fold.
//!
//! A chunk ends at [`PIECE_BYTES`] of rows, and a thread waits while two of its chunks are not yet
//! taken, so what the threads hold besides their input is bounded and reserved as one amount per
//! thread. A task's input (a part, or a very long line) is reserved by the query's thread before
//! the task is handed out; if that does not fit while other tasks are out, one is taken first.
//!
//! # Parts
//!
//! Only the columns the query or the money policy needs are read, and only the needed properties
//! of the rows that need them. What a row left out by the event list is charged for is then an
//! estimate, which can move the point where a batch ends and so which of two errors comes first.
//! A query that used this path and failed is therefore run again **exactly** (every column, every
//! property, on the query's thread) and that run's error is the answer. One difference is left: a
//! part with a good digest whose `props` are not a JSON object, which the writer cannot produce,
//! is refused only if some row's properties are read.
use super::{
    Parser, Plan, RawFile, Record, Rows, dimensions, measure_field, measure_filter, measures,
    predicate, query_filter, record,
    steps::{Asked, Identity, Steps},
    store::{self, Store},
};
use crate::{
    Error,
    compact::{
        manifest::Part,
        parquet::{self, Columns, Wanted},
    },
    config::SourceConfig,
    error::IoKind,
    limits::runtime::{Budget, Watch, Watched},
    parsers::{LineParser, ParseStats, ndjson::NdjsonParser, nginx::NarrowNginx, text_line},
    paths::{RefusalObserver, SourceDir, refusal_observer, with_refusal_observer},
    spec::{Ident, Query},
    timestamp::Timestamp,
};
use predicate::Diagnostics;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fs::File,
    io::{Read, Seek, SeekFrom},
    sync::{Arc, Condvar, Mutex, mpsc},
};

/// The selected records handed to an analysis at a time.
pub const BATCH_ROWS: usize = 256;
/// Raw bytes in one task, unless a line is longer.
const CHUNK_BYTES: usize = 256 * 1024;
/// The most threads one query uses to make chunks.
const MAX_WORKERS: usize = 4;
/// A chunk is handed on once its rows are charged this much,
const PIECE_BYTES: u64 = 512 * 1024;
/// or it has seen this many rows, so that the query's thread is never long without one.
const PIECE_ROWS: u32 = 4096;
/// What one thread is reserved for its chunks and the lines it works on.
const LANE_BYTES: u64 = 4 * 1024 * 1024;
/// Tasks the reading thread may be ahead of the one the query's thread hands out next. It is
/// deep enough for the parts it brings into the file cache to stay ahead of their decoding.
const READ_AHEAD: usize = 8;
/// The bytes of lines the reading thread may be ahead with; covered by its [`LANE_BYTES`].
const READ_BYTES: u64 = 2 * 1024 * 1024;
/// A task of lines no longer than this is covered by its thread's reservation.
const SHORT_LINES: usize = 2 * CHUNK_BYTES;
/// The columns every event has besides its properties.
const RESERVED: [&str; 7] = [
    "ts",
    "event",
    "user_id",
    "session_id",
    "anon_id",
    "writer_id",
    "ingest_seq",
];

/// What every task needs to know about the query.
struct Shape<'a> {
    plan: &'a Plan,
    names: Arc<[String]>,
    /// Whether the value of each name is needed. The time field alone is often not.
    read: Vec<bool>,
    /// Whether the query's time field is the source's own timestamp.
    native_time: bool,
    /// For an nginx source: the parser of the read fields, and the position of each among all.
    nginx: Option<(NarrowNginx, Vec<usize>)>,
    /// Where only the identity and the kind of an event count.
    asked: Option<Asked<'a>>,
    /// Read parts whole, as every row's error could need.
    exact: bool,
    /// The top-level properties read from a part: those the fields and the money policy name.
    keys: Vec<String>,
    /// The top-level money properties, and how each shows in a row's stored text.
    money: Vec<(String, memchr::memmem::Finder<'static>)>,
}

enum Task<'a> {
    /// Whole lines; the last may be unterminated.
    Lines(Vec<u8>, Arc<Parser>),
    /// A line over `max_record_bytes`, already discarded.
    TooLong,
    Part(Arc<SourceDir>, &'a Part, Arc<Parser>),
    Fail(Error),
}

/// A record within the effective window.
struct Row {
    /// Records outside the window (or without a time) read since the previous row.
    before: u64,
    bytes: u64,
    /// `None` if the filter left it out.
    record: Option<Record>,
    /// Whether `ingest_seq` is to be the record's row number.
    unnumbered: bool,
}

/// What a task, or a piece of it, came to.
#[derive(Default)]
struct Chunk {
    /// What the task's input really holds, where that differs from what was reserved.
    held: Option<u64>,
    /// No other piece of the task follows.
    last: bool,
    rows: Vec<Row>,
    /// Instead of rows, where only the identity and the kind of an event count.
    steps: Option<Steps>,
    /// Records outside the window after the last row, and all those that `steps` stands for.
    after: u64,
    /// Skipped lines and money counts. `rows_scanned` is not used.
    stats: ParseStats,
    mismatches: BTreeMap<String, u64>,
    /// Names that had a value in some row.
    present: Vec<bool>,
    /// What the rows are charged, and how many rows were seen.
    bytes: u64,
    seen: u32,
    /// What ends the scan after the rows.
    error: Option<Error>,
}

/// The chunks of a task being made.
struct Work<'e> {
    chunk: Chunk,
    d: Diagnostics,
    /// Records outside the window since the last row.
    outside: u64,
    /// Where the narrow nginx parser writes, from line to line.
    out: Vec<Value>,
    /// Names that had a value in some row of the task.
    had: Vec<bool>,
    /// The fields' names, a copy of the task's own: every record holds them, and threads counting
    /// the holders of one shared copy would slow each other down.
    names: Arc<[String]>,
    /// Takes a finished piece; `false` when no more are wanted.
    emit: &'e mut dyn FnMut(Chunk) -> bool,
    gone: bool,
}

impl Work<'_> {
    fn send(&mut self) {
        self.chunk.mismatches = std::mem::take(&mut self.d.mismatches);
        let next = Chunk {
            present: vec![false; self.had.len()],
            ..Chunk::default()
        };
        let chunk = std::mem::replace(&mut self.chunk, next);
        self.gone |= !(self.emit)(chunk);
    }

    /// Called after every input row.
    fn row_done(&mut self) {
        self.chunk.seen += 1;
        if self.chunk.bytes >= PIECE_BYTES || self.chunk.seen >= PIECE_ROWS {
            self.send();
        }
    }
}

impl<'a> Shape<'a> {
    fn new(plan: &'a Plan, read_by_query: &BTreeSet<Ident>, exact: bool) -> Self {
        let native = match &plan.source_config {
            SourceConfig::Logs {
                parser: crate::config::LogParser::NginxCombinedRequestTime,
                ..
            } => "time_local",
            _ => "ts",
        };
        let native_time = plan.time_field.as_str() == native;
        let read: Vec<bool> = plan
            .fields
            .iter()
            .map(|f| !(native_time && *f == plan.time_field) || read_by_query.contains(f))
            .collect();
        // A source that cannot be parsed is reported by the task that opens its first file.
        let nginx = match Parser::new(&plan.source_config) {
            Ok(Parser::Nginx(parser)) => {
                let (at, wanted): (Vec<usize>, Vec<Ident>) = plan
                    .fields
                    .iter()
                    .cloned()
                    .enumerate()
                    .filter(|(i, _)| read[*i])
                    .unzip();
                Some((parser.narrow(&wanted), at))
            }
            _ => None,
        };
        let top = |name: &str| name.split('.').next().unwrap_or("").to_owned();
        let money: BTreeSet<String> = match &plan.source_config {
            SourceConfig::Events { money, .. } => money
                .keys()
                .map(|field| top(field.as_str()))
                .filter(|key| !RESERVED.contains(&key.as_str()))
                .collect(),
            _ => BTreeSet::new(),
        };
        let keys: BTreeSet<String> = plan
            .fields
            .iter()
            .enumerate()
            .filter(|(i, _)| read[*i])
            .map(|(_, field)| top(field.as_str()))
            .filter(|key| !RESERVED.contains(&key.as_str()))
            .chain(money.iter().cloned())
            .collect();
        Self {
            asked: if exact { None } else { Asked::of(plan) },
            exact,
            keys: keys.into_iter().collect(),
            money: money
                .into_iter()
                .map(|key| {
                    let written = format!("\"{key}\"");
                    (
                        key,
                        memchr::memmem::Finder::new(written.as_bytes()).into_owned(),
                    )
                })
                .collect(),
            plan,
            names: plan.fields.iter().map(|f| f.as_str().to_owned()).collect(),
            read,
            native_time,
            nginx,
        }
    }

    fn inside(&self, ts: i64) -> bool {
        ts >= self.plan.effective_window.from.micros()
            && ts < self.plan.effective_window.to.micros()
    }

    /// Adds a record within the window: its filter verdict, warnings and memory charge.
    fn row(
        &self,
        work: &mut Work,
        ts: i64,
        time_bytes: u64,
        (writer_id, ingest_seq): (&str, Option<u64>),
        values: Vec<Value>,
    ) {
        let mut bytes = 256 + writer_id.len() as u64;
        for (i, (name, value)) in self.names.iter().zip(&values).enumerate() {
            let held = if self.read[i] {
                record::json_bytes(value)
            } else {
                64 + time_bytes
            };
            bytes += 192 + name.len() as u64 + held;
            if !value.is_null() || !self.read[i] {
                work.chunk.present[i] = true;
                work.had[i] = true;
            }
        }
        let record = Record {
            timestamp: ts,
            writer_id: writer_id.to_owned(),
            ingest_seq: ingest_seq.unwrap_or(0),
            names: Arc::clone(&work.names),
            values,
            bytes,
        };
        let selected = self.select(&record, &mut work.d);
        work.chunk.bytes += bytes;
        work.chunk.rows.push(Row {
            before: std::mem::take(&mut work.outside),
            bytes,
            record: selected.then_some(record),
            unnumbered: ingest_seq.is_none(),
        });
    }

    /// Whether the event list and the filter keep `row`. Warnings are collected here, once per
    /// record across every predicate that applies to it.
    fn select(&self, row: &Record, d: &mut Diagnostics) -> bool {
        let query = &self.plan.spec.query;
        d.begin_row();
        let filtered = query_filter(query).is_none_or(|f| predicate::eval(f, row, d));
        let events = match query {
            Query::Aggregate(a) => a.events.as_ref(),
            Query::Threshold(t) => t.events.as_ref(),
            _ => None,
        };
        let selected = filtered
            && events.is_none_or(|es| {
                let event = row.get("event").as_str();
                es.iter().any(|e| event == Some(e.as_str()))
            });
        if selected {
            for measure in measures(query) {
                if let Some(filter) = measure_filter(measure) {
                    predicate::eval(filter, row, d);
                }
            }
            if let Query::Funnel(q) = query {
                for step in &q.steps {
                    if row.get("event").as_str() == Some(step.event.as_str())
                        && let Some(filter) = &step.filter
                    {
                        predicate::eval(filter, row, d);
                    }
                }
            }
        }
        d.end_row();
        selected
    }

    /// A record of a log source that is a map of its fields.
    fn map_row(&self, map: &serde_json::Map<String, Value>, work: &mut Work) {
        let time = self.plan.time_field.as_str();
        // A missing alternate timestamp cannot satisfy the range.
        let Some(ts) = record::timestamp(map, time).filter(|ts| self.inside(*ts)) else {
            work.outside += 1;
            return;
        };
        let time_bytes = record::lookup(map, time)
            .as_str()
            .map_or(0, |s| s.len() as u64);
        let values = self
            .names
            .iter()
            .zip(&self.read)
            .map(|(name, read)| {
                if *read {
                    record::lookup(map, name).clone()
                } else {
                    Value::Null
                }
            })
            .collect();
        self.row(
            work,
            ts,
            time_bytes,
            (
                map.get("writer_id").and_then(Value::as_str).unwrap_or(""),
                map.get("ingest_seq").and_then(Value::as_u64),
            ),
            values,
        );
    }

    fn event_row(&self, event: &crate::parsers::ndjson::EventRecord, work: &mut Work) {
        let (ts, time_bytes) = if self.native_time {
            (Some(event.ts.micros()), record::text_len(&event.ts))
        } else {
            let value = record::event_value(event, self.plan.time_field.as_str());
            let text = value.as_str();
            (
                text.and_then(|s| Timestamp::parse(s).ok())
                    .map(|t| t.micros()),
                text.map_or(0, |s| s.len() as u64),
            )
        };
        let Some(ts) = ts.filter(|ts| self.inside(*ts)) else {
            work.outside += 1;
            return;
        };
        let values = self
            .names
            .iter()
            .zip(&self.read)
            .map(|(name, read)| {
                if *read {
                    record::event_value(event, name)
                } else {
                    Value::Null
                }
            })
            .collect();
        self.row(
            work,
            ts,
            time_bytes,
            (event.writer_id.as_deref().unwrap_or(""), event.ingest_seq),
            values,
        );
    }

    fn nginx_line(&self, narrow: &NarrowNginx, at: &[usize], line: &[u8], work: &mut Work) {
        work.out.resize(at.len(), Value::Null);
        let parsed = text_line(line).and_then(|text| narrow.parse_indexed(text, &mut work.out));
        let Some((time_local, rule)) = parsed else {
            work.chunk.stats.skipped_lines += 1;
            return;
        };
        if self.native_time && !self.inside(time_local.micros()) {
            work.outside += 1;
            return;
        }
        let mut values = vec![Value::Null; self.names.len()];
        // Moved out, not copied: the parser fills the slots again for the next line.
        for (&i, held) in at.iter().zip(&mut work.out) {
            // A matched rule is not written to its slot.
            values[i] = match rule {
                Some(rule) if self.names[i] == "endpoint" => narrow
                    .rule_names()
                    .get(rule)
                    .map_or(Value::Null, |r| Value::String(r.as_ref().to_owned())),
                _ => std::mem::take(held),
            };
        }
        let (ts, time_bytes) = if self.native_time {
            (Some(time_local.micros()), record::text_len(&time_local))
        } else {
            let time = self.plan.time_field.as_str();
            let text = self
                .names
                .iter()
                .position(|n| n == time)
                .and_then(|i| values[i].as_str());
            (
                text.and_then(|s| Timestamp::parse(s).ok())
                    .map(|t| t.micros()),
                text.map_or(0, |s| s.len() as u64),
            )
        };
        match ts.filter(|ts| self.inside(*ts)) {
            Some(ts) => self.row(work, ts, time_bytes, ("", None), values),
            None => work.outside += 1,
        }
    }

    fn line(&self, parser: &Parser, line: &[u8], work: &mut Work) -> Result<(), Error> {
        if let Some((narrow, at)) = &self.nginx {
            self.nginx_line(narrow, at, line, work);
            return Ok(());
        }
        match parser {
            Parser::Events(p) => match p.parse_line(line, &mut work.chunk.stats)? {
                Some(event) => self.event_row(&event, work),
                None => work.chunk.stats.skipped_lines += 1,
            },
            _ => match parser.parse(line, &mut work.chunk.stats)? {
                Some(map) => self.map_row(&map, work),
                None => work.chunk.stats.skipped_lines += 1,
            },
        }
        Ok(())
    }

    fn lines(&self, parser: &Parser, bytes: &[u8], work: &mut Work) -> Result<(), Error> {
        let max = usize::try_from(self.plan.limits.max_record_bytes).unwrap_or(usize::MAX);
        let mut start = 0;
        let ends = memchr::memchr_iter(b'\n', bytes);
        let last = (!bytes.ends_with(b"\n")).then_some(bytes.len());
        for end in ends.chain(last) {
            if work.gone {
                break;
            }
            let line = bytes.get(start..end).unwrap_or(&[]);
            start = end + 1;
            if line.len() > max {
                too_long(&mut work.chunk.stats);
            } else {
                let line = line.strip_suffix(b"\r").unwrap_or(line);
                self.line(parser, line, work)?;
            }
            work.row_done();
        }
        Ok(())
    }

    /// Reads one part. Its lines were classified when they were compacted, all but the money
    /// policy, which is applied here.
    fn part(
        &self,
        dir: &SourceDir,
        part: &Part,
        parser: &Parser,
        work: &mut Work,
    ) -> Result<(), Error> {
        let Parser::Events(parser) = parser else {
            return Err(Error::AnalysisUnsupported);
        };
        // The lines no row was made of, counted once per part.
        let stats = &mut work.chunk.stats;
        stats.skipped_lines = stats.skipped_lines.saturating_add(part.skipped_lines);
        stats.oversize_lines = stats.oversize_lines.saturating_add(part.oversize_lines);
        if !self.exact {
            return self.part_columns(dir, part, parser, work);
        }
        let (rows, (_, held)) = store::decode_part(dir, part)?;
        work.chunk.held = Some(held);
        for row in rows? {
            if work.gone {
                break;
            }
            match parser.admit(row, &mut work.chunk.stats)? {
                Some(event) => self.event_row(&event, work),
                None => work.chunk.stats.skipped_lines += 1,
            }
            work.row_done();
        }
        Ok(())
    }

    /// As [`Shape::part`], reading only what is needed.
    fn part_columns(
        &self,
        dir: &SourceDir,
        part: &Part,
        parser: &NdjsonParser,
        work: &mut Work,
    ) -> Result<(), Error> {
        let named = |name: &str| self.names.iter().any(|n| n.split('.').next() == Some(name));
        let wanted = Wanted {
            ts_offset: true,
            event: named("event"),
            user_id: named("user_id"),
            session_id: named("session_id"),
            anon_id: named("anon_id"),
            writer_id: true,
            ingest_seq: true,
            props: !self.keys.is_empty(),
        };
        let bytes = store::read_bytes(dir, part)?;
        let columns = parquet::decode_columns(&store::events()?, &bytes, wanted)?;
        let file = bytes.len() as u64;
        drop(bytes);
        if columns.len() as u64 != part.rows {
            return Err(damaged());
        }
        let text: u64 = (0..columns.len())
            .map(|i| columns.props(i).map_or(0, str::len) as u64)
            .sum();
        // Half as much text again for what decoding it takes while it is decoded.
        work.chunk.held = Some(
            file.saturating_add(text.saturating_add(text / 2))
                .saturating_add(part.rows.saturating_mul(128)),
        );
        let keys: Vec<&str> = self.keys.iter().map(String::as_str).collect();
        let mut picked = vec![Value::Null; keys.len()];
        if let Some(asked) = &self.asked {
            return self.step_rows(asked, &columns, parser, (&keys, &mut picked), work);
        }
        for row in 0..columns.len() {
            if work.gone {
                break;
            }
            self.columns_row(&columns, row, parser, (&keys, &mut picked), work)?;
            work.row_done();
        }
        Ok(())
    }

    fn may_hold_money(&self, props: &str) -> bool {
        self.money
            .iter()
            .any(|(_, written)| written.find(props.as_bytes()).is_some())
    }

    /// Applies the money policy to the picked properties; `false` if it skips the row.
    fn admit_money(
        &self,
        parser: &NdjsonParser,
        (keys, picked): (&[&str], &mut [Value]),
        stats: &mut ParseStats,
    ) -> Result<bool, Error> {
        let mut held = serde_json::Map::new();
        for (key, _) in &self.money {
            if let Some(i) = keys.iter().position(|k| k == key)
                && !picked[i].is_null()
            {
                held.insert(key.clone(), picked[i].clone());
            }
        }
        if !parser.check_money(&mut held, stats)? {
            stats.skipped_lines += 1;
            return Ok(false);
        }
        for (key, value) in held {
            if let Some(i) = keys.iter().position(|k| *k == key) {
                picked[i] = value;
            }
        }
        Ok(true)
    }

    /// The rows of a part for a query that asks only who did which event, and when.
    fn step_rows(
        &self,
        asked: &Asked<'_>,
        columns: &Columns,
        parser: &NdjsonParser,
        (keys, picked): (&[&str], &mut [Value]),
        work: &mut Work,
    ) -> Result<(), Error> {
        for row in 0..columns.len() {
            if work.gone {
                break;
            }
            let props = columns.props(row).unwrap_or("{}");
            if self.may_hold_money(props) {
                if !parquet::props_pick(props, keys, picked) {
                    return Err(damaged());
                }
                if !self.admit_money(parser, (keys, picked), &mut work.chunk.stats)? {
                    work.row_done();
                    continue;
                }
            }
            let chunk = &mut work.chunk;
            chunk.after += 1;
            let ts = columns.ts(row);
            if self.inside(ts) {
                let event = columns.event(row).unwrap_or("");
                let identity = match asked.identity {
                    Identity::User => columns.user_id(row),
                    Identity::Session => columns.session_id(row),
                    Identity::Anon => columns.anon_id(row),
                };
                for (present, read) in chunk.present.iter_mut().zip(&self.read) {
                    *present |= !read;
                }
                chunk.present[asked.at.0] |= identity.is_some();
                chunk.present[asked.at.1] = true;
                let mut steps = 0;
                for (j, name) in asked.events.iter().enumerate() {
                    steps |= u32::from(event == *name) << j;
                }
                let to = chunk.steps.get_or_insert_default();
                match identity {
                    None => to.skipped += 1,
                    Some(identity) if steps != 0 || asked.others => {
                        let writer = columns.writer_id(row).unwrap_or("");
                        let seq = (columns.ingest_seq(row), chunk.after);
                        to.push((ts, steps), identity, writer, seq);
                        chunk.bytes += 64 + identity.len() as u64;
                    }
                    Some(_) => {}
                }
            }
            work.row_done();
        }
        Ok(())
    }

    fn columns_row(
        &self,
        columns: &Columns,
        row: usize,
        parser: &NdjsonParser,
        (keys, picked): (&[&str], &mut [Value]),
        work: &mut Work,
    ) -> Result<(), Error> {
        let props = columns.props(row).unwrap_or("{}");
        let mut parsed = false;
        let mut pick = |picked: &mut [Value]| {
            if parsed || keys.is_empty() {
                return Ok(());
            }
            parsed = true;
            parquet::props_pick(props, keys, picked)
                .then_some(())
                .ok_or_else(damaged)
        };
        // The money policy reads every row, but only a row that can hold a money field.
        if self.may_hold_money(props) {
            pick(picked)?;
            if !self.admit_money(parser, (keys, picked), &mut work.chunk.stats)? {
                return Ok(());
            }
        }
        let offset = columns.offset(row);
        let ts_value = || -> Result<Timestamp, Error> { columns.timestamp(row) };
        // What the field `name` holds, once any property it needs has been picked.
        let value = |name: &str, picked: &[Value]| -> Result<Value, Error> {
            let mut segments = name.split('.');
            let head = segments.next().unwrap_or("");
            let text = |v: Option<&str>| v.map(|v| Value::String(v.to_owned()));
            let column = match head {
                "ts" => Some(Some(Value::String(ts_value()?.to_string()))),
                "event" => Some(text(columns.event(row))),
                "user_id" => Some(text(columns.user_id(row))),
                "session_id" => Some(text(columns.session_id(row))),
                "anon_id" => Some(text(columns.anon_id(row))),
                "writer_id" => Some(text(columns.writer_id(row))),
                "ingest_seq" => Some(columns.ingest_seq(row).map(Value::from)),
                _ => None,
            };
            Ok(match column {
                Some(value) => match segments.next() {
                    None => value.unwrap_or(Value::Null),
                    Some(_) => Value::Null,
                },
                None => {
                    let mut value = keys
                        .iter()
                        .position(|k| *k == head)
                        .and_then(|i| picked.get(i))
                        .unwrap_or(&Value::Null);
                    for segment in segments {
                        value = value.get(segment).unwrap_or(&Value::Null);
                    }
                    value.clone()
                }
            })
        };
        let time_bytes;
        let ts = if self.native_time {
            time_bytes = 25 + u64::from(offset.is_some());
            Some(columns.ts(row))
        } else {
            let time = self.plan.time_field.as_str();
            pick(picked)?;
            let value = value(time, picked)?;
            let text = value.as_str();
            time_bytes = text.map_or(0, |s| s.len() as u64);
            text.and_then(|s| Timestamp::parse(s).ok())
                .map(|t| t.micros())
        };
        let Some(ts) = ts.filter(|ts| self.inside(*ts)) else {
            work.outside += 1;
            return Ok(());
        };
        // A row the event list leaves out is only needed for what it says about the fields.
        let query = &self.plan.spec.query;
        let listed = match query {
            Query::Aggregate(a) => a.events.as_ref(),
            Query::Threshold(t) => t.events.as_ref(),
            _ => None,
        };
        if let Some(events) = listed
            && query_filter(query).is_none()
            && work
                .had
                .iter()
                .zip(&self.read)
                .all(|(had, read)| *had || !read)
            && !events
                .iter()
                .any(|e| columns.event(row) == Some(e.as_str()))
        {
            let bytes = 256 + self.names.len() as u64 * 272;
            for (present, read) in work.chunk.present.iter_mut().zip(&self.read) {
                *present |= !read;
            }
            work.chunk.bytes += bytes;
            work.chunk.rows.push(Row {
                before: std::mem::take(&mut work.outside),
                bytes,
                record: None,
                unnumbered: false,
            });
            return Ok(());
        }
        pick(picked)?;
        let mut values = Vec::with_capacity(self.names.len());
        for (name, read) in self.names.iter().zip(&self.read) {
            values.push(if *read {
                value(name, picked)?
            } else {
                Value::Null
            });
        }
        let writer = columns.writer_id(row).unwrap_or("");
        let seq = columns.ingest_seq(row);
        self.row(work, ts, time_bytes, (writer, seq), values);
        Ok(())
    }

    /// Makes the chunks of one task and gives them to `emit`, the last marked as such.
    fn chunks(&self, task: Task<'_>, emit: &mut dyn FnMut(Chunk) -> bool) {
        let mut work = Work {
            chunk: Chunk {
                present: vec![false; self.names.len()],
                ..Chunk::default()
            },
            d: Diagnostics::default(),
            outside: 0,
            out: Vec::new(),
            had: vec![false; self.names.len()],
            names: self.names.iter().cloned().collect(),
            emit,
            gone: false,
        };
        let done = match task {
            Task::Lines(bytes, parser) => self.lines(&parser, &bytes, &mut work),
            Task::TooLong => {
                too_long(&mut work.chunk.stats);
                Ok(())
            }
            Task::Part(dir, part, parser) => self.part(&dir, part, &parser, &mut work),
            Task::Fail(error) => Err(error),
        };
        if !work.gone {
            work.chunk.error = done.err();
            work.chunk.after += work.outside;
            work.chunk.last = true;
            work.send();
        }
    }

    /// What a task's input is reserved as, before it is handed out.
    fn input_bytes(&self, task: &Task<'_>) -> u64 {
        match task {
            Task::Lines(bytes, _) if bytes.len() > SHORT_LINES => (bytes.len() as u64) * 4,
            // The file, its columns and, when read whole, a record per row.
            Task::Part(dir, part, _) => {
                let file = dir
                    .open_file(&part.name)
                    .ok()
                    .and_then(|f| f.into_file().metadata().ok())
                    .map_or(0, |m| m.len());
                let rows = part.rows.min(store::MAX_PART_ROWS);
                file.saturating_mul(5)
                    .saturating_add(rows.saturating_mul(1024))
            }
            _ => 0,
        }
    }
}

fn damaged() -> Error {
    store::failed(IoKind::InvalidData)
}

fn too_long(stats: &mut ParseStats) {
    stats.skipped_lines += 1;
    stats.oversize_lines += 1;
}

/// A raw file cut into runs of whole lines.
struct Lines {
    /// Looks at the deadline and the token on every read: see [`Watched`].
    file: Watched<File>,
    max: usize,
    target: usize,
    held: Vec<u8>,
    /// Inside a line that was too long: what follows is thrown away up to its end.
    discarding: bool,
    done: bool,
    /// The bytes at the start of `held` known to have no newline.
    searched: usize,
}
impl Lines {
    /// The next run, or `None` for a discarded over-long line, then nothing.
    fn next(&mut self) -> std::io::Result<Option<Option<Vec<u8>>>> {
        loop {
            if self.discarding {
                if let Some(at) = memchr::memchr(b'\n', &self.held) {
                    self.held.drain(..=at);
                    self.discarding = false;
                    return Ok(Some(None));
                }
                self.held.clear();
                if self.done {
                    self.discarding = false;
                    return Ok(Some(None));
                }
            } else {
                if self.held.len() >= self.target || self.done {
                    // Only what is new: searching a long line again after every read would
                    // cost the square of its length.
                    if let Some(at) = memchr::memrchr(b'\n', &self.held[self.searched..]) {
                        let rest = self.held.split_off(self.searched + at + 1);
                        self.searched = 0;
                        let run = std::mem::replace(&mut self.held, rest);
                        return Ok(Some(Some(fitted(run))));
                    }
                    self.searched = self.held.len();
                    if self.done {
                        self.searched = 0;
                        let last = std::mem::take(&mut self.held);
                        return Ok((!last.is_empty()).then(|| Some(fitted(last))));
                    }
                    // One unterminated line: over the cap it is streamed away.
                    if self.held.len() > self.max {
                        self.held = Vec::new();
                        self.searched = 0;
                        self.discarding = true;
                        continue;
                    }
                }
            }
            let wanted = self.target as u64;
            let read = Read::take(&mut self.file, wanted).read_to_end(&mut self.held)?;
            self.done = read == 0;
        }
    }
}

/// A long line's buffer has grown by doubling; what is handed on holds no more than it has.
fn fitted(mut run: Vec<u8>) -> Vec<u8> {
    if run.capacity() > run.len() + run.len() / 4 {
        run.shrink_to_fit();
    }
    run
}

/// The bytes of raw lines the reading thread has handed on and the query's thread has not yet
/// reserved. The reading thread waits while they would come to more than [`READ_BYTES`].
#[derive(Default)]
struct ReadCredit {
    /// (bytes held, the query has ended)
    state: Mutex<(u64, bool)>,
    freed: Condvar,
}
impl ReadCredit {
    fn locked(&self) -> std::sync::MutexGuard<'_, (u64, bool)> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    /// Waits for room for `bytes`; a run of lines larger than the whole bound is let through
    /// alone. `false` when the query has ended.
    fn take(&self, bytes: u64) -> bool {
        let mut state = self.locked();
        while !state.1 && state.0 > 0 && state.0.saturating_add(bytes) > READ_BYTES {
            state = self
                .freed
                .wait(state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        state.0 = state.0.saturating_add(bytes);
        !state.1
    }
    fn give(&self, bytes: u64) {
        self.locked().0 -= bytes;
        self.freed.notify_one();
    }
    /// Nothing waits here any more.
    fn end(&self) {
        self.locked().1 = true;
        self.freed.notify_one();
    }
}

/// Stops the reading thread however the query's thread leaves the scan.
struct EndReading<'a>(&'a ReadCredit, Watch);
impl Drop for EndReading<'_> {
    fn drop(&mut self) {
        self.0.end();
        self.1.end();
    }
}

fn line_bytes(task: &Task<'_>) -> u64 {
    match task {
        Task::Lines(bytes, _) => bytes.capacity() as u64,
        _ => 0,
    }
}

/// What the reading thread can hold past [`READ_BYTES`] where `max_record_bytes` allows a long
/// run of lines: one such run handed on and one in hand.
fn long_lines(limits: &crate::limits::Limits) -> u64 {
    if limits.max_record_bytes > SHORT_LINES as u64 {
        limits.max_record_bytes.saturating_mul(2)
    } else {
        0
    }
}

/// The tasks of a plan, in scan order. An error is the last task.
struct Tasks<'a> {
    plan: &'a Plan,
    watch: Watch,
    target: usize,
    partition: usize,
    file: usize,
    part_dir: Option<Arc<SourceDir>>,
    /// Tasks already known.
    ready: VecDeque<Task<'a>>,
    lines: Option<(Lines, Arc<Parser>)>,
    over: bool,
}
impl<'a> Tasks<'a> {
    fn new(plan: &'a Plan, target: usize, watch: Watch) -> Self {
        Self {
            plan,
            watch,
            target,
            partition: 0,
            file: 0,
            part_dir: None,
            ready: VecDeque::new(),
            lines: None,
            over: false,
        }
    }

    fn next(&mut self) -> Option<Task<'a>> {
        loop {
            if self.over {
                return None;
            }
            if let Some(task) = self.ready.pop_front() {
                self.over = matches!(task, Task::Fail(_));
                return Some(task);
            }
            if let Some((lines, parser)) = &mut self.lines {
                match lines.next() {
                    Ok(Some(Some(bytes))) => {
                        return Some(Task::Lines(bytes, Arc::clone(parser)));
                    }
                    Ok(Some(None)) => return Some(Task::TooLong),
                    Ok(None) => self.lines = None,
                    Err(e) => {
                        let error = if self.watch.stopped() {
                            Error::Timeout
                        } else {
                            self.io(&e)
                        };
                        self.ready.push_back(Task::Fail(error));
                        self.lines = None;
                    }
                }
                continue;
            }
            let plan = self.plan;
            let partition = plan.partitions.get(self.partition)?;
            let Some(file) = partition.files.get(self.file) else {
                self.partition += 1;
                self.file = 0;
                self.part_dir = None;
                continue;
            };
            let first = self.file == 0;
            self.file += 1;
            if let Err(error) = self.open(partition, file, first) {
                self.ready.push_back(Task::Fail(error));
            }
        }
    }

    fn io(&self, e: &std::io::Error) -> Error {
        Error::IoError {
            source: self.plan.source.clone(),
            kind: e.kind().into(),
        }
    }

    /// Queues the parts of one raw file and opens what is left of the file itself.
    fn open(
        &mut self,
        partition: &'a super::Partition,
        file: &'a RawFile,
        first: bool,
    ) -> Result<(), Error> {
        let plan = self.plan;
        if first
            && let Some(store) = &plan.store
            && partition.files.iter().any(|f| !f.parts.is_empty())
        {
            self.part_dir = Some(Arc::new(store.part_dir(&partition.dt)?));
        }
        let parser = Arc::new(Parser::new(&plan.source_config)?);
        if let Some(dir) = &self.part_dir {
            for part in &file.parts {
                self.ready
                    .push_back(Task::Part(Arc::clone(dir), part, Arc::clone(&parser)));
            }
        }
        let Some(dir) = partition.dir.as_ref().filter(|_| file.listed) else {
            return Ok(());
        };
        let consumed: Option<(&Store, &str, &str)> = match (&plan.store, &file.writer) {
            (Some(store), Some(writer)) => Some((store, writer.as_str(), partition.dt.as_str())),
            _ => None,
        };
        // One descriptor for the fingerprint and the tail, so both see the same file.
        let mut opened = match dir.open_file(&file.name) {
            Ok(opened) => opened.into_file(),
            // Removed by a prune, which only removes what was consumed to the end.
            Err(Error::IoError {
                kind: IoKind::NotFound,
                ..
            }) if consumed
                .is_some_and(|(store, writer, dt)| store.manifest.was_deleted(writer, dt)) =>
            {
                return Ok(());
            }
            Err(e) => return Err(e),
        };
        if let Some((store, writer, dt)) = consumed {
            let offset = store
                .manifest
                .resume_offset_edges(writer, dt, &mut opened)?;
            opened
                .seek(SeekFrom::Start(offset))
                .map_err(|e| self.io(&e))?;
        }
        let lines = Lines {
            file: Watched {
                inner: opened,
                watch: self.watch.clone(),
            },
            max: usize::try_from(plan.limits.max_record_bytes).unwrap_or(usize::MAX),
            target: self.target,
            held: Vec::new(),
            searched: 0,
            discarding: false,
            done: false,
        };
        // Read after the parts, which are queued ahead of it.
        self.lines = Some((lines, parser));
        Ok(())
    }
}

type Sink<'a> = dyn FnMut(Rows, &mut Budget, &mut Diagnostics) -> Result<(), Error> + 'a;

/// The ordered half of the scan: whatever depends on the rows that came before.
struct Fold<'a, 'b> {
    plan: &'a Plan,
    names: Arc<[String]>,
    budget: &'a mut Budget,
    d: &'a mut Diagnostics,
    sink: &'a mut Sink<'b>,
    stats: ParseStats,
    /// The selected records of the batch being filled.
    batch: Vec<Record>,
    batch_rows: usize,
    batch_bytes: u64,
}
impl Fold<'_, '_> {
    fn scanned(&mut self, n: u64) -> Result<(), Error> {
        if n > 0 {
            self.stats.rows_scanned += n;
            self.budget.rows(self.stats.rows_scanned)?;
        }
        Ok(())
    }

    /// Takes the next chunk; `reserved` is what its task holds.
    fn take(&mut self, chunk: Chunk, reserved: &mut u64) -> Result<(), Error> {
        self.budget.check()?;
        if let Some(held) = chunk.held
            && held > *reserved
        {
            self.budget.reserve(held - *reserved)?;
            *reserved = held;
        }
        let s = &mut self.stats;
        s.skipped_lines = s.skipped_lines.saturating_add(chunk.stats.skipped_lines);
        s.money_skipped += chunk.stats.money_skipped;
        s.money_nulled += chunk.stats.money_nulled;
        s.oversize_lines += chunk.stats.oversize_lines;
        for (field, count) in chunk.mismatches {
            *self.d.mismatches.entry(field).or_default() += count;
        }
        for (name, present) in self.names.iter().zip(&chunk.present) {
            if *present {
                self.d.missing.remove(name);
            }
        }
        for (i, row) in chunk.rows.into_iter().enumerate() {
            if i % BATCH_ROWS == 0 {
                self.budget.check()?;
            }
            self.scanned(row.before)?;
            self.scanned(1)?;
            // Reserve the batch and what an analysis builds from it.
            let bytes = row.bytes.saturating_mul(4);
            self.budget.reserve(bytes)?;
            self.batch_bytes += bytes;
            self.batch_rows += 1;
            if let Some(mut record) = row.record {
                if row.unnumbered {
                    record.ingest_seq = self.stats.rows_scanned;
                }
                self.batch.push(record);
            }
            if self.batch_rows == BATCH_ROWS || self.batch_bytes >= 1_048_576 {
                self.flush()?;
            }
        }
        if let Some(mut steps) = chunk.steps {
            steps.number(self.stats.rows_scanned);
            let bytes = steps.bytes();
            self.budget.reserve(bytes)?;
            (self.sink)(Rows::Steps(steps), self.budget, &mut Diagnostics::default())?;
            self.budget.release(bytes);
        }
        self.scanned(chunk.after)?;
        match chunk.error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    fn flush(&mut self) -> Result<(), Error> {
        self.budget.check()?;
        let out = std::mem::take(&mut self.batch);
        // Declare column types from what the analysis actually received, so a result with no
        // rows (e.g. a threshold with no breach) still types its dimension and measure columns.
        let query = &self.plan.spec.query;
        let typed = dimensions(query)
            .iter()
            .map(|dim| &dim.field)
            .chain(measures(query).into_iter().filter_map(measure_field));
        for field in typed {
            for row in &out {
                self.d.observe(field.as_str(), row.get(field.as_str()));
            }
        }
        (self.sink)(Rows::Records(out), self.budget, &mut Diagnostics::default())?;
        self.budget.check()?;
        self.budget.release(self.batch_bytes);
        self.batch_rows = 0;
        self.batch_bytes = 0;
        Ok(())
    }
}

/// How many threads make chunks: one means the caller's own.
fn workers(plan: &Plan, budget: &Budget) -> usize {
    let wanted = plan.workers.unwrap_or_else(|| {
        std::thread::available_parallelism()
            .map_or(1, std::num::NonZero::get)
            .min(MAX_WORKERS)
    });
    // Not under a memory limit the threads themselves would take a good part of.
    let room = budget.limits.max_memory_mb.saturating_mul(1024 * 1024) / 4;
    let ahead = (wanted as u64)
        .saturating_add(1)
        .saturating_mul(LANE_BYTES)
        .saturating_add(long_lines(&budget.limits));
    if budget.exact || ahead > room {
        1
    } else {
        wanted
    }
}

/// The next task with what it is to be reserved as.
fn next<'a>(
    shape: &Shape<'_>,
    tasks: &mut Tasks<'a>,
    budget: &mut Budget,
) -> Option<(Task<'a>, u64)> {
    let task = tasks.next()?;
    budget.approximate |= matches!(task, Task::Part(..)) && !shape.exact;
    let bytes = shape.input_bytes(&task);
    Some((task, bytes))
}

/// Brings a part into the file cache, ahead of the thread that will decode it. A failure is that
/// thread's to report.
fn read_ahead(task: &Task<'_>) {
    if let Task::Part(dir, part, _) = task
        && let Ok(file) = dir.open_file(&part.name)
    {
        let _ = std::io::copy(&mut file.into_file(), &mut std::io::sink());
    }
}

/// Runs `work` on a thread of the scan's, with the refused names still going where the caller of
/// the query sends them.
fn observed(observer: Option<RefusalObserver>, work: impl FnOnce()) {
    match observer {
        Some(observer) => with_refusal_observer(observer, work),
        None => work(),
    }
}

/// Makes and takes the chunks on the query's thread.
fn serial(shape: &Shape<'_>, mut tasks: Tasks<'_>, fold: &mut Fold<'_, '_>) -> Result<(), Error> {
    while let Some((task, mut reserved)) = next(shape, &mut tasks, fold.budget) {
        fold.budget.reserve(reserved)?;
        let mut taken = Ok(());
        shape.chunks(task, &mut |chunk| {
            taken = fold.take(chunk, &mut reserved);
            taken.is_ok()
        });
        taken?;
        fold.budget.release(reserved);
    }
    Ok(())
}

/// Makes the chunks on `n` threads and takes them on the query's thread, in task order.
fn parallel<'a>(
    shape: &Shape<'a>,
    tasks: impl Fn() -> Tasks<'a> + Sync,
    watch: Watch,
    n: usize,
    queue: u64,
    fold: &mut Fold<'_, '_>,
) -> Result<(), Error> {
    let observer = refusal_observer();
    let credit = &ReadCredit::default();
    std::thread::scope(|scope| {
        // Task `i` goes to thread `i % n`, so reading the threads in turn keeps the order.
        let mut lanes = Vec::new();
        for _ in 0..n {
            let (give, take) = mpsc::sync_channel::<Task<'_>>(2);
            let (made, ready) = mpsc::sync_channel::<Chunk>(2);
            let observer = observer.clone();
            let spawned = std::thread::Builder::new().spawn_scoped(scope, move || {
                observed(observer, || {
                    for task in take {
                        let mut wanted = true;
                        shape.chunks(task, &mut |chunk| {
                            wanted = made.send(chunk).is_ok();
                            wanted
                        });
                        if !wanted {
                            break;
                        }
                    }
                });
            });
            match spawned {
                Ok(_) => lanes.push((give, ready)),
                Err(_) => break,
            }
        }
        let (read, ready_tasks) = mpsc::sync_channel::<(Task<'a>, u64)>(READ_AHEAD);
        let tasks = &tasks;
        let reader = std::thread::Builder::new().spawn_scoped(scope, move || {
            observed(observer, || {
                let mut tasks = tasks();
                while let Some(task) = tasks.next() {
                    let bytes = shape.input_bytes(&task);
                    read_ahead(&task);
                    // Both fail once the query has ended.
                    if !credit.take(line_bytes(&task)) || read.send((task, bytes)).is_err() {
                        break;
                    }
                }
            });
        });
        if lanes.is_empty() || reader.is_err() {
            // The reading thread may be waiting for room that nobody would give back. Not
            // `EndReading`: the watch also serves the tasks read here.
            credit.end();
            drop((lanes, ready_tasks));
            return serial(shape, tasks(), fold);
        }
        // Dropped before the scope joins the threads, on every way out.
        let _end = EndReading(credit, watch);
        let lost = || Error::EngineUnavailable;
        let (mut given, mut taken) = (0, 0);
        // What each task that is out has reserved, oldest first, and one that did not fit yet.
        let mut out = VecDeque::new();
        let mut waiting = None;
        loop {
            while out.len() < 2 * lanes.len() {
                let Some((task, bytes)) = waiting.take().or_else(|| ready_tasks.recv().ok()) else {
                    break;
                };
                fold.budget.approximate |= matches!(task, Task::Part(..)) && !shape.exact;
                if let Err(error) = fold.budget.reserve(bytes) {
                    // Room is made by taking what is out; with nothing out, there is none.
                    if out.is_empty() {
                        return Err(error);
                    }
                    waiting = Some((task, bytes));
                    break;
                }
                // It is reserved now, and no longer the reading thread's.
                credit.give(line_bytes(&task));
                lanes[given % lanes.len()]
                    .0
                    .send(task)
                    .map_err(|_| lost())?;
                out.push_back(bytes);
                given += 1;
            }
            let Some(mut reserved) = out.pop_front() else {
                return Ok(());
            };
            loop {
                // Returning drops the channels, which ends the threads before the scope does.
                let chunk = lanes[taken % lanes.len()].1.recv().map_err(|_| lost())?;
                let last = chunk.last;
                fold.budget.ahead = queue + out.iter().sum::<u64>();
                fold.take(chunk, &mut reserved)?;
                if last {
                    break;
                }
            }
            fold.budget.release(reserved);
            taken += 1;
        }
    })
}

pub(super) fn run(
    plan: &Plan,
    read_by_query: &BTreeSet<Ident>,
    budget: &mut Budget,
    d: &mut Diagnostics,
    sink: &mut Sink<'_>,
) -> Result<ParseStats, Error> {
    let shape = Shape::new(plan, read_by_query, budget.exact);
    d.missing = shape.names.iter().cloned().collect();
    let n = workers(plan, budget);
    // The last is the reading thread's.
    let queue = if n > 1 {
        (n as u64 + 1) * LANE_BYTES + long_lines(&budget.limits)
    } else {
        0
    };
    budget.reserve(queue)?;
    budget.ahead = queue;
    let watch = budget.watch();
    let mut fold = Fold {
        plan,
        names: Arc::clone(&shape.names),
        budget,
        d,
        sink,
        stats: ParseStats::default(),
        batch: Vec::new(),
        batch_rows: 0,
        batch_bytes: 0,
    };
    let tasks = {
        let watch = watch.clone();
        move || Tasks::new(plan, plan.chunk_bytes.unwrap_or(CHUNK_BYTES), watch.clone())
    };
    if n > 1 {
        parallel(&shape, tasks, watch, n, queue, &mut fold)?;
    } else {
        serial(&shape, tasks(), &mut fold)?;
    }
    if fold.batch_rows > 0 {
        fold.flush()?;
    }
    fold.budget.check()?;
    fold.budget.release(queue);
    fold.budget.ahead = 0;
    Ok(fold.stats)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn only_a_buffer_a_quarter_over_its_line_is_cut_down() {
        for (capacity, cut) in [(1250, false), (1251, true), (2000, true)] {
            let mut run = Vec::with_capacity(capacity);
            run.resize(1000, b'a');
            let expected = if cut { 1000 } else { capacity };
            assert_eq!(fitted(run).capacity(), expected, "{capacity}");
        }
    }

    /// Takes `bytes` on a thread of its own, so that a wait that never ends fails the test.
    fn taker(credit: &Arc<ReadCredit>, bytes: u64) -> mpsc::Receiver<bool> {
        let credit = Arc::clone(credit);
        let (done, answer) = mpsc::channel();
        std::thread::spawn(move || done.send(credit.take(bytes)));
        answer
    }

    fn answered(answer: &mpsc::Receiver<bool>) -> Option<bool> {
        answer.recv_timeout(Duration::from_secs(10)).ok()
    }

    fn waits(answer: &mpsc::Receiver<bool>) -> bool {
        answer.recv_timeout(Duration::from_millis(200)).is_err()
    }

    #[test]
    fn the_reader_waits_over_the_bound_until_room_is_given_or_the_query_ends() {
        let credit = Arc::new(ReadCredit::default());
        // Larger than the whole bound: alone, it passes.
        assert_eq!(answered(&taker(&credit, 2 * READ_BYTES)), Some(true));
        let next = taker(&credit, 1);
        assert!(waits(&next));
        credit.give(2 * READ_BYTES);
        assert_eq!(answered(&next), Some(true));
        // Up to the bound itself there is room.
        assert_eq!(answered(&taker(&credit, READ_BYTES - 1)), Some(true));
        let over = taker(&credit, 1);
        assert!(waits(&over));
        credit.end();
        assert_eq!(answered(&over), Some(false));
        assert_eq!(answered(&taker(&credit, 1)), Some(false));
    }
}
