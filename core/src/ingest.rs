//! The buffered write path behind `track()` (`docs/architecture.md`, "Why `ingest` exists").
//!
//! [`Ingestor::ingest`] takes a batch of untrusted [`IncomingEvent`]s, redacts and limits each with
//! [`Redactor::prepare`] **before anything is written**, assigns `ingest_seq`, and appends NDJSON.
//! No raw PII can reach disk because nothing but a [`PreparedEvent`] is ever serialised.
//!
//! # Stored form
//!
//! One flat JSON object per line, keys sorted, in
//! `<storage.root>/events/raw/dt=YYYY-MM-DD/events-<writer_id>.ndjson` (the date is the event's UTC
//! date): `ts` (RFC 3339, `Z`), `event`, the identity columns when present, `writer_id`,
//! `ingest_seq`, then every property at the top level. The ndjson reader
//! ([`crate::parsers::ndjson`]) reads it back. The architecture document names the file
//! `events-<host>-<pid>.ndjson`; the writer id here replaces `<host>-<pid>` for the reason below.
//!
//! # `ingest_seq` and its restart behaviour (decision D9, semantics section 15)
//!
//! `ingest_seq` is a `u64` starting at 1, monotonic **per writer id**, and `(ts, writer_id,
//! ingest_seq)` is the total order. For it to mean anything it must never repeat or go backwards for
//! one writer id, across restarts and across concurrent processes. A `host-pid` writer id cannot
//! promise that: a container restart reuses pid 1 and would restart the counter under the same id.
//! So the counter is **persisted**:
//!
//! * The high-water mark lives in `<storage.root>/events/writers/<writer_id>.seq`: exactly 20
//!   zero-padded decimal digits and a newline.
//! * Every flush takes an exclusive advisory lock on that file, reads the mark, **writes the
//!   advanced mark first**, and only then appends the events, all under the one lock. A crash after
//!   the mark is written and before the data lands leaves a *gap* in the sequence, never a repeat.
//!   Two processes using one writer id serialise on that lock, so their sequences interleave in
//!   append order without collision.
//! * A missing file starts at 0. A file that is present but not exactly that shape is treated as
//!   **corrupt and the flush fails with `io_error` (`invalid_data`) without writing anything**,
//!   rather than silently restarting at 1 and reusing numbers. An operator recovers by choosing a
//!   new `writer_id` (the safe option) or by setting the file to a value above any `ingest_seq`
//!   already on disk.
//! * What this does **not** survive: an operating-system crash or power loss can lose the mark's
//!   page-cache write while the data survives, which would reuse numbers. [`Ingestor::durable`]
//!   fsyncs the mark before the data is appended and closes that window, at the cost of an fsync
//!   per flush. It is off by default because an analytics flush must stay cheap.
//! * Restoring `storage/` from a backup rewinds mark and data together, so they stay consistent.
//!
//! Distinct writer ids never conflict: a different id is a different sequence, ordered after or
//! before by string comparison, which is arbitrary but identical everywhere the data is read.
//!
//! # Files, locks, permissions
//!
//! Data files are `0640` and directories the ingest layer creates are `0750` (section 7).
//! Rather than call `umask(2)` (process-global, and this crate is linked in-process into a host
//! application whose other threads would see it change), every file and directory is created with
//! the explicit mode **and then `chmod`-ed to it**, so the result does not depend on the inherited
//! umask. A umask can only remove bits, so the create-time mode is never wider than requested even
//! before the `chmod`. Pre-existing files and directories are not touched. Opens use `O_NOFOLLOW`
//! and the opened object must be a regular file. Locks are `flock`-style advisory locks via
//! [`std::fs::File::try_lock`], retried for about two seconds and then failed with
//! `io_error` rather than blocking a web request indefinitely. Advisory locks bind only
//! cooperating processes; they are not a security control.
//!
//! A write failing part-way (disk full) can leave a torn final line. The next flush notices a
//! missing trailing newline and starts a new line, and the reader skips the torn fragment and
//! counts it.
use crate::{
    Error,
    clock::Clock,
    config::Config,
    error::{IoKind, SpecIssue},
    parsers::{Line, LineReader},
    redact::{IncomingEvent, PreparedEvent, Redactor, WarningKind},
    spec::Ident,
};
use serde_json::{Map, Value};
use std::{
    collections::BTreeMap,
    fs::{File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

const FILE_MODE: u32 = 0o640;
const DIR_MODE: u32 = 0o750;
const LOCK_ATTEMPTS: u32 = 400;
const LOCK_PAUSE: std::time::Duration = std::time::Duration::from_millis(5);
/// Width of the persisted high-water mark: `u64::MAX` has 20 digits.
const SEQ_DIGITS: usize = 20;

/// An identifier for one logical writer: `[A-Za-z0-9_-]{1,64}`. It becomes part of a file name,
/// so nothing else is accepted.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct WriterId(String);
impl WriterId {
    /// Validates a writer id.
    pub fn new(id: &str) -> Result<Self, Error> {
        let ok = !id.is_empty()
            && id.len() <= 64
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
        if ok {
            Ok(Self(id.to_owned()))
        } else {
            Err(Error::SpecInvalid {
                issue: SpecIssue::Configuration,
            })
        }
    }
    /// A stable id for this host: its hostname with unsupported characters replaced by `-`, or
    /// `local` when the hostname cannot be read. Stable across restarts by construction.
    pub fn for_host() -> Self {
        let raw = std::fs::read_to_string("/proc/sys/kernel/hostname")
            .ok()
            .or_else(|| std::env::var("HOSTNAME").ok())
            .unwrap_or_default();
        let cleaned: String = raw
            .trim()
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' {
                    c
                } else {
                    '-'
                }
            })
            .take(64)
            .collect();
        Self(if cleaned.is_empty() {
            "local".into()
        } else {
            cleaned
        })
    }
    /// The id text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// One event the batch refused, and why.
#[derive(Debug, Clone, PartialEq)]
pub struct Rejection {
    /// Position of the event in the batch (or the line number for NDJSON input, from 0).
    pub index: usize,
    /// The reason, as a stable error.
    pub error: Error,
}

/// What a flush did.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct IngestReport {
    /// Events written.
    pub accepted: u64,
    /// Events refused for a contract violation (reserved property name, bad money value, invalid
    /// event name or timestamp). Valid events in the same batch are still written.
    pub rejected: Vec<Rejection>,
    /// Events dropped by `on_invalid_money = "skip_record"`.
    pub money_skipped: u64,
    /// NDJSON input lines that were not an event object at all, or exceeded `max_record_bytes`.
    pub skipped_lines: u64,
    /// Counted observations (drops, truncations, redactions), as `meta.warnings` text.
    pub warnings: Vec<String>,
    /// First and last `ingest_seq` assigned, if anything was written.
    pub seq_range: Option<(u64, u64)>,
}

/// The writer: configuration plus a redactor. Holds no file handles; each flush opens, locks,
/// writes and closes.
#[derive(Debug)]
pub struct Ingestor {
    source: Ident,
    root: PathBuf,
    writer: WriterId,
    redactor: Redactor,
    max_event_bytes: usize,
    max_record_bytes: u64,
    durable: bool,
}

impl Ingestor {
    /// An ingestor for the events source `source`, writing under `config.storage.root`.
    pub fn open(
        config: &Config,
        source: &str,
        writer: WriterId,
        redactor: Redactor,
    ) -> Result<Self, Error> {
        let name = Ident::new(source)?;
        if !matches!(
            config.sources.get(&name),
            Some(crate::config::SourceConfig::Events { .. })
        ) {
            return Err(Error::SourceUnknown { source: name });
        }
        Ok(Self {
            source: name,
            root: PathBuf::from(&config.storage.root),
            writer,
            max_event_bytes: redactor.limits().max_event_bytes,
            redactor,
            max_record_bytes: config.limits.max_record_bytes,
            durable: false,
        })
    }

    /// fsync the sequence mark before appending data, so an OS crash cannot reuse numbers. See the
    /// module docs.
    pub fn durable(mut self) -> Self {
        self.durable = true;
        self
    }

    /// This ingestor's writer id.
    pub fn writer(&self) -> &WriterId {
        &self.writer
    }

    /// Redacts, sequences and appends a batch. A size problem never fails the call; a contract
    /// violation rejects only that event. `Err` means the storage could not be written.
    pub fn ingest(
        &self,
        events: Vec<IncomingEvent>,
        clock: &dyn Clock,
    ) -> Result<IngestReport, Error> {
        let mut report = IngestReport::default();
        let mut warnings: BTreeMap<(String, WarningKind), u64> = BTreeMap::new();
        let mut prepared: Vec<PreparedEvent> = Vec::new();
        for (index, event) in events.into_iter().enumerate() {
            self.stage(
                index,
                event,
                clock,
                &mut report,
                &mut warnings,
                &mut prepared,
            );
        }
        self.flush(prepared, &mut report)?;
        report.warnings.extend(render_warnings(&warnings));
        Ok(report)
    }

    /// As [`Ingestor::ingest`] for the CLI fallback: NDJSON on a reader (stdin), one
    /// [`IncomingEvent`] per line. Lines are read through the bounded [`LineReader`], so a hostile
    /// stream cannot exhaust memory: a line over `max_record_bytes` is skipped and counted.
    pub fn ingest_ndjson<R: Read>(
        &self,
        reader: R,
        clock: &dyn Clock,
    ) -> Result<IngestReport, Error> {
        let mut report = IngestReport::default();
        let mut warnings: BTreeMap<(String, WarningKind), u64> = BTreeMap::new();
        let mut prepared: Vec<PreparedEvent> = Vec::new();
        let mut lines = LineReader::new(reader, self.max_record_bytes);
        let mut index = 0usize;
        loop {
            let next = lines.next_line().map_err(|e| Error::IoError {
                source: self.source.clone(),
                kind: IoKind::from(e.kind()),
            })?;
            let event = match next {
                None => break,
                Some(Line::TooLong) => {
                    report.skipped_lines += 1;
                    index += 1;
                    continue;
                }
                Some(Line::Text(text)) => parse_incoming(text),
            };
            match event {
                Some(Ok(event)) => {
                    self.stage(
                        index,
                        event,
                        clock,
                        &mut report,
                        &mut warnings,
                        &mut prepared,
                    );
                }
                Some(Err(error)) => report.rejected.push(Rejection { index, error }),
                None => report.skipped_lines += 1,
            }
            index += 1;
        }
        self.flush(prepared, &mut report)?;
        report.warnings.extend(render_warnings(&warnings));
        Ok(report)
    }

    fn stage(
        &self,
        index: usize,
        event: IncomingEvent,
        clock: &dyn Clock,
        report: &mut IngestReport,
        warnings: &mut BTreeMap<(String, WarningKind), u64>,
        prepared: &mut Vec<PreparedEvent>,
    ) {
        match self.redactor.prepare(event, clock) {
            Ok(Some(p)) => {
                for (kind, n) in &p.warnings {
                    *warnings
                        .entry((p.event.as_str().to_owned(), *kind))
                        .or_insert(0) += n;
                }
                prepared.push(p);
            }
            Ok(None) => report.money_skipped += 1,
            Err(error) => report.rejected.push(Rejection { index, error }),
        }
    }

    fn io_err(&self, e: &std::io::Error) -> Error {
        Error::IoError {
            source: self.source.clone(),
            kind: IoKind::from(e.kind()),
        }
    }

    /// Assigns sequence numbers and appends, all under the writer's lock.
    fn flush(&self, prepared: Vec<PreparedEvent>, report: &mut IngestReport) -> Result<(), Error> {
        if prepared.is_empty() {
            return Ok(());
        }
        let count = prepared.len() as u64;
        let writers = self.root.join("events").join("writers");
        let raw = self.root.join("events").join("raw");
        ensure_dir(&writers).map_err(|e| self.io_err(&e))?;
        ensure_dir(&raw).map_err(|e| self.io_err(&e))?;

        let state_path = writers.join(state_name(&self.writer));
        let mut state = open_file(&state_path, true).map_err(|e| self.io_err(&e))?;
        lock(&state).map_err(|e| self.io_err(&e))?;
        let last = read_mark(&mut state).map_err(|e| self.io_err(&e))?;
        let high = last.checked_add(count).ok_or_else(|| Error::IoError {
            source: self.source.clone(),
            kind: IoKind::InvalidData,
        })?;
        write_mark(&mut state, high, self.durable).map_err(|e| self.io_err(&e))?;

        // Group by UTC date, keeping input order, and number events in input order.
        let mut seq = last;
        let mut groups: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        for event in prepared {
            seq += 1;
            let dt = date_of(event.ts.micros());
            let (line, dropped) = self.serialize(event, seq);
            if dropped > 0 {
                report.warnings.push(format!(
                    "ingest: {dropped} properties dropped to fit max_event_bytes at serialisation"
                ));
            }
            let buf = groups.entry(dt).or_default();
            buf.extend_from_slice(&line);
            buf.push(b'\n');
        }
        for (dt, buf) in groups {
            let dir = raw.join(format!("dt={dt}"));
            ensure_dir(&dir).map_err(|e| self.io_err(&e))?;
            let path = dir.join(format!("events-{}.ndjson", self.writer.as_str()));
            append_locked(&path, &buf).map_err(|e| self.io_err(&e))?;
        }
        report.accepted += count;
        report.seq_range = Some((last + 1, high));
        Ok(())
    }

    /// The stored line for one event, trimmed to `max_event_bytes` exactly. Returns the line and
    /// how many members had to be dropped to fit (zero in practice: [`Redactor::prepare`] already
    /// fits the event, this is the exact check behind its estimate).
    fn serialize(&self, mut event: PreparedEvent, seq: u64) -> (Vec<u8>, u64) {
        let mut dropped = 0u64;
        loop {
            let line = encode(&event, self.writer.as_str(), seq);
            if line.len() <= self.max_event_bytes {
                return (line, dropped);
            }
            let last_key = event.properties.keys().next_back().cloned();
            match last_key {
                Some(key) => {
                    event.properties.remove(&key);
                }
                None => {
                    if event.session_id.take().is_none()
                        && event.anon_id.take().is_none()
                        && event.user_id.take().is_none()
                    {
                        return (line, dropped);
                    }
                }
            }
            dropped += 1;
        }
    }
}

/// The file in `events/writers/` that holds a writer's mark, and whose lock every flush holds.
fn state_name(writer: &WriterId) -> String {
    format!("{}.seq", writer.as_str())
}

/// Takes a writer's ingest lock without waiting, so that nothing is appended under this writer
/// id until the returned file is dropped. `None` if a flush holds it. With `create`, a writer
/// with no mark gets an empty one (which reads as 0) so that its first flush is held off too.
pub(crate) fn try_lock_writer(
    root: &Path,
    writer: &WriterId,
    create: bool,
) -> std::io::Result<Option<Option<File>>> {
    let writers = root.join("events").join("writers");
    let path = writers.join(state_name(writer));
    let file = if create {
        ensure_dir(&writers)?;
        open_file(&path, true)?
    } else {
        match std::fs::symlink_metadata(&path) {
            Ok(m) if m.is_file() => File::open(&path)?,
            Ok(_) => return Err(std::io::ErrorKind::InvalidData.into()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Some(None)),
            Err(e) => return Err(e),
        }
    };
    match file.try_lock() {
        Ok(()) => Ok(Some(Some(file))),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(e)) => Err(e),
    }
}

fn parse_incoming(line: &[u8]) -> Option<Result<IncomingEvent, Error>> {
    if line.contains(&0) {
        return None;
    }
    let value: Value = serde_json::from_slice(line).ok()?;
    if !value.is_object() {
        return None;
    }
    Some(
        serde_json::from_value::<IncomingEvent>(value).map_err(|_| Error::SpecInvalid {
            issue: SpecIssue::Shape,
        }),
    )
}

fn render_warnings(warnings: &BTreeMap<(String, WarningKind), u64>) -> Vec<String> {
    warnings
        .iter()
        .map(|((event, kind), n)| format!("ingest: event {event}: {} ({n})", kind.label()))
        .collect()
}

fn encode(event: &PreparedEvent, writer: &str, seq: u64) -> Vec<u8> {
    let mut map: Map<String, Value> = event.properties.clone();
    map.insert("ts".into(), Value::String(event.ts.to_string()));
    map.insert(
        "event".into(),
        Value::String(event.event.as_str().to_owned()),
    );
    for (key, value) in [
        ("user_id", &event.user_id),
        ("session_id", &event.session_id),
        ("anon_id", &event.anon_id),
    ] {
        if let Some(v) = value {
            map.insert(key.into(), Value::String(v.clone()));
        }
    }
    map.insert("writer_id".into(), Value::String(writer.to_owned()));
    map.insert("ingest_seq".into(), Value::from(seq));
    serde_json::to_vec(&Value::Object(map)).unwrap_or_default()
}

/// `YYYY-MM-DD` of an instant, in UTC.
fn date_of(micros: i64) -> String {
    chrono::DateTime::from_timestamp_micros(micros)
        .map_or_else(|| "1970-01-01".into(), |d| d.format("%Y-%m-%d").to_string())
}

// ------------------------------------------------------------------------------ file system

fn ensure_dir(path: &Path) -> std::io::Result<()> {
    if path.is_dir() {
        return Ok(());
    }
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        ensure_dir(parent)?;
    }
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(DIR_MODE);
    }
    match builder.create(path) {
        Ok(()) => set_mode(path, DIR_MODE),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(e),
    }
}

fn set_mode(path: &Path, mode: u32) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
        Ok(())
    }
}

/// Opens (creating at `0640` if absent) a regular file for appending, never following a symlink at
/// the final component. `rw` also opens it for reading and in-place writing (the sequence mark).
fn open_file(path: &Path, rw: bool) -> std::io::Result<File> {
    let build = |create_new: bool| {
        let mut options = OpenOptions::new();
        options.read(true);
        if rw {
            options.write(true);
        } else {
            options.append(true);
        }
        if create_new {
            options.create_new(true);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(FILE_MODE);
            // NOFOLLOW: a symlink planted at the final component is refused. NONBLOCK: a FIFO
            // planted there cannot hang the open.
            options.custom_flags(
                i32::try_from((rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits())
                    .unwrap_or(0),
            );
        }
        options
    };
    let file = match build(true).open(path) {
        Ok(file) => {
            set_mode(path, FILE_MODE)?;
            file
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => build(false).open(path)?,
        Err(e) => return Err(e),
    };
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::from(std::io::ErrorKind::InvalidData));
    }
    Ok(file)
}

fn lock(file: &File) -> std::io::Result<()> {
    for _ in 0..LOCK_ATTEMPTS {
        match file.try_lock() {
            Ok(()) => return Ok(()),
            Err(std::fs::TryLockError::WouldBlock) => std::thread::sleep(LOCK_PAUSE),
            Err(std::fs::TryLockError::Error(e)) => return Err(e),
        }
    }
    Err(std::io::Error::from(std::io::ErrorKind::TimedOut))
}

fn read_mark(file: &mut File) -> std::io::Result<u64> {
    let invalid = || std::io::Error::from(std::io::ErrorKind::InvalidData);
    file.seek(SeekFrom::Start(0))?;
    let mut text = Vec::with_capacity(SEQ_DIGITS + 2);
    // Read at most one byte more than a valid mark, so a huge file cannot be slurped.
    file.take((SEQ_DIGITS + 2) as u64).read_to_end(&mut text)?;
    if text.is_empty() {
        return Ok(0);
    }
    let digits = text.strip_suffix(b"\n").ok_or_else(invalid)?;
    if digits.len() != SEQ_DIGITS || !digits.iter().all(u8::is_ascii_digit) {
        return Err(invalid());
    }
    std::str::from_utf8(digits)
        .map_err(|_| invalid())?
        .parse()
        .map_err(|_| invalid())
}

fn write_mark(file: &mut File, mark: u64, durable: bool) -> std::io::Result<()> {
    file.seek(SeekFrom::Start(0))?;
    file.write_all(format!("{mark:0width$}\n", width = SEQ_DIGITS).as_bytes())?;
    if durable {
        file.sync_data()?;
    }
    Ok(())
}

/// Appends `data` to `path` under an exclusive lock, starting a new line first if the file ends
/// in a torn fragment.
fn append_locked(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let mut file = open_file(path, false)?;
    lock(&file)?;
    let len = file.metadata()?.len();
    let mut out = Vec::with_capacity(data.len() + 1);
    if len > 0 {
        let mut last = [0u8; 1];
        file.seek(SeekFrom::End(-1))?;
        file.read_exact(&mut last)?;
        if last[0] != b'\n' {
            out.push(b'\n');
        }
    }
    out.extend_from_slice(data);
    // O_APPEND: the write lands at the end whatever the seek above did.
    file.write_all(&out)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{
        io::ErrorKind,
        os::unix::fs::{PermissionsExt, symlink},
    };

    fn root(tag: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("astrolab-ingest-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    fn kind<T>(result: std::io::Result<T>) -> Option<ErrorKind> {
        result.err().map(|e| e.kind())
    }

    #[test]
    fn the_writer_lock_says_absent_held_or_taken() {
        let root = root("lock");
        let writer = WriterId::new("w").unwrap();
        let mark = root.join("events/writers/w.seq");
        // No mark, and none asked for: nothing to hold, and nothing is created.
        assert!(matches!(
            try_lock_writer(&root, &writer, false),
            Ok(Some(None))
        ));
        assert!(!mark.exists());
        let held = try_lock_writer(&root, &writer, true).unwrap().unwrap();
        assert!(held.is_some() && mark.is_file());
        assert!(matches!(try_lock_writer(&root, &writer, false), Ok(None)));
        drop(held);
        let held = try_lock_writer(&root, &writer, false).unwrap().unwrap();
        assert!(held.is_some());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_mark_that_is_not_a_plain_file_is_refused() {
        let root = root("mark");
        let writer = WriterId::new("w").unwrap();
        let writers = root.join("events/writers");
        std::fs::create_dir_all(writers.join("w.seq")).unwrap();
        let locked = try_lock_writer(&root, &writer, false);
        assert_eq!(kind(locked), Some(ErrorKind::InvalidData));
        std::fs::remove_dir(writers.join("w.seq")).unwrap();
        std::fs::write(root.join("target"), "").unwrap();
        symlink(root.join("target"), writers.join("w.seq")).unwrap();
        let locked = try_lock_writer(&root, &writer, false);
        assert_eq!(kind(locked), Some(ErrorKind::InvalidData));
        // A mark that cannot even be looked at is an error, not an absent mark.
        std::fs::remove_dir_all(&writers).unwrap();
        std::fs::write(&writers, "").unwrap();
        let locked = try_lock_writer(&root, &writer, false);
        assert_eq!(kind(locked), Some(ErrorKind::NotADirectory));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn ensure_dir_accepts_what_already_exists_and_reports_other_failures() {
        let root = root("ensure");
        let file = root.join("file");
        std::fs::write(&file, "").unwrap();
        // The branch for a directory made meanwhile; the open that follows refuses a file.
        ensure_dir(&file).unwrap();
        let below = ensure_dir(&file.join("below"));
        assert_eq!(kind(below), Some(ErrorKind::NotADirectory));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_file_that_cannot_be_created_reports_why() {
        let root = root("denied");
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o500)).unwrap();
        let opened = open_file(&root.join("new"), false);
        // A privileged user may create it anyway, and then there is nothing to report.
        if let Err(error) = opened {
            assert_eq!(error.kind(), ErrorKind::PermissionDenied);
        }
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
    }
}
