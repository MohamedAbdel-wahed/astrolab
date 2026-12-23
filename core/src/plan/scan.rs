//! One pass over a plan's rows.
//!
//! The work is cut into tasks in scan order: a run of whole lines of a raw file, or one part. A
//! task is turned into a [`Chunk`] without any state of the query (parsed, projected to the
//! query's fields, filtered), so chunks can be made on several threads. One thread then takes the
//! chunks **in task order** and does everything that depends on what came before: row numbers and
//! limits, memory, batches, and the analysis itself. So an answer, or the first error, does not
//! depend on the number of threads.
use super::{
    Parser, Plan, RawFile, Record, dimensions, measure_field, measure_filter, measures, predicate,
    query_filter, record,
    store::{self, Store},
};
use crate::{
    Error,
    error::{IoKind, LimitName},
    limits::runtime::Budget,
    parsers::{LineParser, ParseStats, nginx::NarrowNginx, text_line},
    paths::SourceDir,
    spec::{Ident, Query},
    timestamp::Timestamp,
};
use predicate::Diagnostics;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fs::File,
    io::{Read, Seek, SeekFrom},
    sync::{Arc, mpsc},
};

/// The selected records handed to an analysis at a time.
pub const BATCH_ROWS: usize = 256;
/// Raw bytes in one task, unless a line is longer.
const CHUNK_BYTES: usize = 256 * 1024;
/// The most threads one query uses to make chunks.
const MAX_WORKERS: usize = 4;
/// What one queued chunk is reserved as.
const SLOT_BYTES: u64 = 2 * 1024 * 1024;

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
}

enum Task<'a> {
    /// Whole lines; the last may be unterminated.
    Lines(Vec<u8>, Arc<Parser>),
    /// A line over `max_record_bytes`, already discarded.
    TooLong,
    Part(
        Arc<SourceDir>,
        &'a crate::compact::manifest::Part,
        Arc<Parser>,
    ),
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

/// What one task came to.
#[derive(Default)]
struct Chunk {
    /// The memory a part needs before it is read and while its rows are held.
    part_bytes: Option<(u64, u64)>,
    rows: Vec<Row>,
    /// Records outside the window after the last row.
    after: u64,
    /// Skipped lines and money counts. `rows_scanned` is not used.
    stats: ParseStats,
    mismatches: BTreeMap<String, u64>,
    /// Names that had a value in some row.
    present: Vec<bool>,
    /// What ends the scan after the rows.
    error: Option<Error>,
}

/// A chunk being made.
#[derive(Default)]
struct Work {
    chunk: Chunk,
    d: Diagnostics,
    /// Records outside the window since the last row.
    outside: u64,
    /// Where the narrow nginx parser writes, from line to line.
    out: Vec<Value>,
}

impl<'a> Shape<'a> {
    fn new(plan: &'a Plan, read_by_query: &BTreeSet<Ident>) -> Self {
        let native = match &plan.source_config {
            crate::config::SourceConfig::Logs {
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
        Self {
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
            }
        }
        let record = Record {
            timestamp: ts,
            writer_id: writer_id.to_owned(),
            ingest_seq: ingest_seq.unwrap_or(0),
            names: Arc::clone(&self.names),
            values,
            bytes,
        };
        let selected = self.select(&record, &mut work.d);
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
        for (&i, held) in at.iter().zip(&work.out) {
            // A matched rule is not written to its slot.
            values[i] = match rule {
                Some(rule) if self.names[i] == "endpoint" => narrow
                    .rule_names()
                    .get(rule)
                    .map_or(Value::Null, |r| Value::String(r.as_ref().to_owned())),
                _ => held.clone(),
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
            let line = bytes.get(start..end).unwrap_or(&[]);
            start = end + 1;
            if line.len() > max {
                too_long(&mut work.chunk.stats);
            } else {
                let line = line.strip_suffix(b"\r").unwrap_or(line);
                self.line(parser, line, work)?;
            }
        }
        Ok(())
    }

    /// Reads one part. Its lines were classified when they were compacted, all but the money
    /// policy, which is applied here.
    fn part(
        &self,
        dir: &SourceDir,
        part: &crate::compact::manifest::Part,
        parser: &Parser,
        work: &mut Work,
    ) -> Result<(), Error> {
        let Parser::Events(parser) = parser else {
            return Err(Error::AnalysisUnsupported);
        };
        let (rows, bytes) = store::decode_part(dir, part)?;
        work.chunk.part_bytes = Some(bytes);
        let rows = rows?;
        // The lines no row was made of, counted once per part.
        work.chunk.stats.skipped_lines = work
            .chunk
            .stats
            .skipped_lines
            .saturating_add(part.skipped_lines);
        work.chunk.stats.oversize_lines = work
            .chunk
            .stats
            .oversize_lines
            .saturating_add(part.oversize_lines);
        for row in rows {
            match parser.admit(row, &mut work.chunk.stats)? {
                Some(event) => self.event_row(&event, work),
                None => work.chunk.stats.skipped_lines += 1,
            }
        }
        Ok(())
    }

    fn chunk(&self, task: Task<'_>) -> Chunk {
        let mut work = Work::default();
        work.chunk.present = vec![false; self.names.len()];
        let done = match task {
            Task::Lines(bytes, parser) => self.lines(&parser, &bytes, &mut work),
            Task::TooLong => {
                too_long(&mut work.chunk.stats);
                Ok(())
            }
            Task::Part(dir, part, parser) => self.part(&dir, part, &parser, &mut work),
            Task::Fail(error) => Err(error),
        };
        work.chunk.error = done.err();
        work.chunk.after = work.outside;
        work.chunk.mismatches = work.d.mismatches;
        work.chunk
    }
}

fn too_long(stats: &mut ParseStats) {
    stats.skipped_lines += 1;
    stats.oversize_lines += 1;
}

/// A raw file cut into runs of whole lines.
struct Lines {
    file: File,
    max: usize,
    target: usize,
    held: Vec<u8>,
    /// Inside a line that was too long: what follows is thrown away up to its end.
    discarding: bool,
    done: bool,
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
                    if let Some(at) = memchr::memrchr(b'\n', &self.held) {
                        let rest = self.held.split_off(at + 1);
                        return Ok(Some(Some(std::mem::replace(&mut self.held, rest))));
                    }
                    if self.done {
                        let last = std::mem::take(&mut self.held);
                        return Ok((!last.is_empty()).then_some(Some(last)));
                    }
                    // One unterminated line: over the cap it is streamed away.
                    if self.held.len() > self.max {
                        self.held = Vec::new();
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

/// The tasks of a plan, in scan order. An error is the last task.
struct Tasks<'a> {
    plan: &'a Plan,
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
    fn new(plan: &'a Plan, target: usize) -> Self {
        Self {
            plan,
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
                        let error = self.io(&e);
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
            file: opened,
            max: usize::try_from(plan.limits.max_record_bytes).unwrap_or(usize::MAX),
            target: self.target,
            held: Vec::new(),
            discarding: false,
            done: false,
        };
        // Read after the parts, which are queued ahead of it.
        self.lines = Some((lines, parser));
        Ok(())
    }
}

type Sink<'a> = dyn FnMut(Vec<Record>, &mut Budget, &mut Diagnostics) -> Result<(), Error> + 'a;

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

    fn take(&mut self, chunk: Chunk) -> Result<(), Error> {
        self.budget.check()?;
        let mut part = 0;
        if let Some((first, held)) = chunk.part_bytes {
            self.budget.reserve(first)?;
            self.budget.reserve(held.saturating_sub(first))?;
            part = held.max(first);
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
        self.scanned(chunk.after)?;
        self.budget.release(part);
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
        (self.sink)(out, self.budget, &mut Diagnostics::default())?;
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
    // Not under a memory limit the queue itself would take a good part of.
    let room = budget.limits.max_memory_mb.saturating_mul(1024 * 1024) / 4;
    if budget.serial || (wanted as u64).saturating_mul(2 * SLOT_BYTES) > room {
        1
    } else {
        wanted
    }
}

/// Makes the chunks on `n` threads and hands them to `fold` in task order.
fn parallel(
    shape: &Shape<'_>,
    mut tasks: Tasks<'_>,
    n: usize,
    fold: &mut Fold<'_, '_>,
) -> Result<(), Error> {
    std::thread::scope(|scope| {
        // Task `i` goes to thread `i % n`, so reading the threads in turn keeps the order.
        let mut lanes = Vec::new();
        for _ in 0..n {
            let (give, take) = mpsc::sync_channel::<Task<'_>>(2);
            let (made, ready) = mpsc::sync_channel::<Chunk>(2);
            let spawned = std::thread::Builder::new().spawn_scoped(scope, move || {
                for task in take {
                    if made.send(shape.chunk(task)).is_err() {
                        break;
                    }
                }
            });
            match spawned {
                Ok(_) => lanes.push((give, ready)),
                Err(_) => break,
            }
        }
        if lanes.is_empty() {
            while let Some(task) = tasks.next() {
                fold.take(shape.chunk(task))?;
            }
            return Ok(());
        }
        let lost = || Error::EngineUnavailable;
        let (mut given, mut taken) = (0, 0);
        loop {
            while given - taken < 2 * lanes.len() {
                let Some(task) = tasks.next() else { break };
                lanes[given % lanes.len()]
                    .0
                    .send(task)
                    .map_err(|_| lost())?;
                given += 1;
            }
            if taken == given {
                return Ok(());
            }
            let chunk = lanes[taken % lanes.len()].1.recv().map_err(|_| lost())?;
            taken += 1;
            // Returning drops the channels, which ends the threads before the scope does.
            fold.take(chunk)?;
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
    let shape = Shape::new(plan, read_by_query);
    d.missing = shape.names.iter().cloned().collect();
    let n = workers(plan, budget);
    let queue = if n > 1 { n as u64 * 2 * SLOT_BYTES } else { 0 };
    budget.reserve(queue)?;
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
    let mut tasks = Tasks::new(plan, plan.chunk_bytes.unwrap_or(CHUNK_BYTES));
    if n > 1 {
        parallel(&shape, tasks, n, &mut fold)?;
    } else {
        while let Some(task) = tasks.next() {
            fold.take(shape.chunk(task))?;
        }
    }
    if fold.batch_rows > 0 {
        fold.flush()?;
    }
    fold.budget.check()?;
    fold.budget.release(queue);
    Ok(fold.stats)
}

/// Whether `error` may have come from the queue's own share of the memory limit.
pub(crate) fn may_be_the_queue(error: &Error) -> bool {
    matches!(
        error,
        Error::LimitExceeded {
            limit: LimitName::MaxMemoryMb,
            ..
        }
    )
}
