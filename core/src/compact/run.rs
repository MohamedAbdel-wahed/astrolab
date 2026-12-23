//! The compactor: consumes the new lines of every raw event file into bounded Parquet parts and
//! commits them through the [manifest](super::manifest).
//!
//! # What one run does
//!
//! 1. Takes the compaction lock. A second compactor gets `compaction_locked`; it does not wait.
//! 2. Deletes orphans: files in `events/parquet/dt=*/` that are named like a part (or its temp
//!    file) and are not in the manifest. Nothing else is deleted and no symlink is followed.
//! 3. Walks `events/raw/dt=*/*.ndjson` through the same path containment as a query, in the same
//!    order, so a symlink or non-regular file a query refuses is refused here too. Only files
//!    named `events-<writer_id>.ndjson` in a `dt=YYYY-MM-DD` directory are compacted; any other
//!    file stays raw and is read by queries as before.
//! 4. For each file: one pass over one descriptor ([`RawScan`]). Whole lines after the checkpoint
//!    are classified by the query reader's own [`LineReader`] and [`NdjsonParser`], with **no
//!    money policy**, so money is stored as written and checked when read. A torn final line
//!    stays raw. Parts are written durably, **then** the manifest is committed, once per raw file.
//!
//! An interrupted run (crash, error, cancellation) therefore keeps every raw file it had
//! finished; the file it was in is compacted again from its old checkpoint, and the parts left
//! behind are orphans. A file is only read up to the length it had when it was opened, so a
//! busy writer cannot keep a run going for ever. Ingest is never locked or waited for.
//!
//! # Part bounds
//!
//! A part holds at most [`MAX_PART_ROWS`] rows and [`MAX_PART_BYTES`] of raw input. A single line
//! longer than the byte bound cannot be split: it makes the range of its part longer. Such a line
//! is either a row of its own part, or (over `max_record_bytes`) a counted line with no row.
use super::manifest::{Compaction, Manifest, Part, RawCheckpoint, RawScan};
use super::manifest::Step as CommitStep;
use super::parquet;
use crate::{
    Error,
    config::Config,
    error::{IoKind, PathRefusal},
    ingest::WriterId,
    limits::CancellationToken,
    parsers::{Line, LineParser, LineReader, MoneyPolicy, ParseStats, ndjson},
    paths::SourceDir,
    spec::Ident,
};
use chrono::NaiveDate;
use serde::Serialize;
use std::{
    collections::BTreeSet,
    io::{self, Read, Seek},
    path::Path,
};

/// The most rows in one part.
pub const MAX_PART_ROWS: usize = 65_536;
/// The most raw input in one part, unless a single line is longer.
pub const MAX_PART_BYTES: u64 = 16 * 1024 * 1024;
/// How much of a raw file is buffered at a time (more only for a longer, still valid, line).
const WINDOW: usize = 1024 * 1024;

/// What a run committed. It holds counts only.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct CompactReport {
    /// Raw files from which new lines were committed.
    pub raw_files: u64,
    /// Parts added to the manifest.
    pub parts_written: u64,
    /// Rows in those parts.
    pub rows: u64,
    /// Lines in those parts that were not events (malformed, blank or over-long).
    pub skipped_lines: u64,
    /// New raw bytes committed (the verified old prefix is not counted).
    pub bytes_read: u64,
    /// Orphaned parts and temp files deleted.
    pub orphans_removed: u64,
    /// Raw files that no longer began with what had been consumed (rotation, `copytruncate`) and
    /// were read from the start. Their committed parts stay.
    pub restarted_files: u64,
}

/// A point in a run, in order of occurrence. Named so tests can fail or act just before it.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    RemoveOrphan,
    RawFile,
    CreateTemp,
    WriteTemp,
    SyncTemp,
    Rename,
    SyncDir,
    Commit(CommitStep),
    Committed,
}

type Hook<'a> = dyn FnMut(Step) -> io::Result<()> + 'a;

/// Compacts `config.storage.root`. Cancelling `token` stops the run at the next safe point with
/// [`Error::Timeout`]; what was committed stays. The query `timeout_ms` does not apply.
pub fn run(config: &Config, token: &CancellationToken) -> Result<CompactReport, Error> {
    run_with_hook(config, token, MAX_PART_ROWS, &mut |_| Ok(()))
}

/// Test seam: `before` runs ahead of each [`Step`] and its error abandons the run there, leaving
/// on disk what a crash at that point would leave. `part_rows` lowers the row bound.
#[doc(hidden)]
pub fn run_with_hook(
    config: &Config,
    token: &CancellationToken,
    part_rows: usize,
    before: &mut dyn FnMut(Step) -> io::Result<()>,
) -> Result<CompactReport, Error> {
    #[cfg(unix)]
    {
        compact(config, token, part_rows.clamp(1, MAX_PART_ROWS), before)
    }
    #[cfg(not(unix))]
    {
        let _ = (config, token, part_rows, before);
        Err(refused(PathRefusal::PlatformUnsupported))
    }
}

/// Errors of the compaction itself belong to the events store.
fn events() -> Result<Ident, Error> {
    Ident::new("events")
}
fn refused(reason: PathRefusal) -> Error {
    events().map_or_else(|e| e, |source| Error::PathRefused { source, reason })
}
fn io_error(error: io::Error) -> Error {
    let kind = IoKind::from(error.kind());
    events().map_or_else(|e| e, |source| Error::IoError { source, kind })
}
fn check(token: &CancellationToken) -> Result<(), Error> {
    if token.is_cancelled() {
        Err(Error::Timeout)
    } else {
        Ok(())
    }
}

/// A `YYYY-MM-DD` date written exactly as ingest and the query planner write it.
fn date(text: &str) -> Option<NaiveDate> {
    let date = NaiveDate::parse_from_str(text, "%Y-%m-%d").ok()?;
    (date.to_string() == text).then_some(date)
}

#[cfg(unix)]
fn compact(
    config: &Config,
    token: &CancellationToken,
    part_rows: usize,
    before: &mut Hook<'_>,
) -> Result<CompactReport, Error> {
    check(token)?;
    let root = Path::new(&config.storage.root);
    let lock = Compaction::begin(root)?;
    let mut manifest = lock.load()?;
    let store = store::Store::open(root)?;
    let mut run = Run {
        lock,
        listed: manifest
            .parts
            .iter()
            .map(|p| (p.dt.clone(), p.name.clone()))
            .collect(),
        store,
        max_record_bytes: config.limits.max_record_bytes,
        part_rows,
        token,
        report: CompactReport::default(),
    };
    run.report.orphans_removed = run.store.remove_orphans(&run.listed, token, before)?;

    let raw = SourceDir::open_dir(events()?, root, "*")
        .and_then(|dir| dir.child("events", "*"))
        .and_then(|dir| dir.child("raw", "dt=*"));
    let raw = match raw {
        Ok(raw) => raw,
        Err(Error::IoError {
            kind: IoKind::NotFound,
            ..
        }) => return Ok(run.report),
        Err(e) => return Err(e),
    };
    for partition in raw.list()? {
        let Some((dt, day)) = partition
            .strip_prefix("dt=")
            .and_then(|dt| Some((dt, date(dt)?)))
        else {
            continue;
        };
        let dir = raw.child(&partition, "*.ndjson")?;
        for name in dir.list()? {
            check(token)?;
            before(Step::RawFile).map_err(io_error)?;
            // Opened whatever its name is, so that what a query refuses is refused here.
            let file = dir.open_file(&name)?.into_file();
            let writer = name
                .strip_prefix("events-")
                .and_then(|n| n.strip_suffix(".ndjson"))
                .and_then(|id| WriterId::new(id).ok());
            if let Some(writer) = writer {
                run.file(&mut manifest, &file, &writer, dt, day, before)?;
            }
        }
    }
    Ok(run.report)
}

/// The lines read for the next part.
#[derive(Default)]
struct Pending {
    /// Raw offset of the first line.
    start: u64,
    rows: Vec<ndjson::EventRecord>,
    skipped: u64,
    oversize: u64,
    bytes: u64,
}
impl Pending {
    fn at(start: u64) -> Self {
        Self {
            start,
            ..Self::default()
        }
    }
    /// Whether a line of `len` bytes belongs in the next part instead.
    fn is_full_for(&self, len: usize, part_rows: usize) -> bool {
        self.bytes > 0
            && (self.rows.len() >= part_rows
                || self.bytes.saturating_add(len as u64) > MAX_PART_BYTES)
    }
}

/// The parts and checkpoint of one raw file, not yet committed.
struct Staged<'a> {
    writer: &'a WriterId,
    dt: &'a str,
    day: NaiveDate,
    parts: Vec<Part>,
    checkpoint: Option<RawCheckpoint>,
}

#[cfg(unix)]
struct Run<'a> {
    lock: Compaction,
    /// `(dt, name)` of every part in the manifest.
    listed: BTreeSet<(String, String)>,
    store: store::Store,
    max_record_bytes: u64,
    part_rows: usize,
    token: &'a CancellationToken,
    report: CompactReport,
}

#[cfg(unix)]
impl Run<'_> {
    fn file(
        &mut self,
        manifest: &mut Manifest,
        file: &std::fs::File,
        writer: &WriterId,
        dt: &str,
        day: NaiveDate,
        before: &mut Hook<'_>,
    ) -> Result<(), Error> {
        // Lines that start beyond this are the next run's.
        let end = file.metadata().map_err(io_error)?.len();
        let previous = manifest.checkpoint(writer.as_str(), dt);
        let mut scan = RawScan::open(writer.as_str(), dt, previous, file)?;
        self.report.restarted_files += u64::from(scan.restarted());
        let start = scan.position();
        let mut staged = Staged {
            writer,
            dt,
            day,
            parts: Vec::new(),
            checkpoint: None,
        };
        self.scan(&mut scan, end, &mut staged, before)?;
        let Some(checkpoint) = staged.checkpoint else {
            return Ok(());
        };
        // The consumed bytes must not be lost after the manifest says they are in parts: a raw
        // file that came back shorter would be read again from the start.
        file.sync_data().map_err(io_error)?;
        let offset = checkpoint.offset;
        let parts = staged.parts.len() as u64;
        let rows: u64 = staged.parts.iter().map(|p| p.rows).sum();
        let skipped: u64 = staged.parts.iter().map(|p| p.skipped_lines).sum();
        manifest.parts.extend(staged.parts);
        manifest.set_raw(checkpoint);
        self.lock.commit_with_hook(manifest, &mut |step| {
            before(Step::Commit(step))
        })?;
        before(Step::Committed).map_err(io_error)?;
        self.report.raw_files += 1;
        self.report.parts_written += parts;
        self.report.rows += rows;
        self.report.skipped_lines += skipped;
        self.report.bytes_read += offset - start;
        Ok(())
    }

    /// Reads the new whole lines of one file into staged parts.
    fn scan<R: Read + Seek>(
        &mut self,
        scan: &mut RawScan<R>,
        end: u64,
        staged: &mut Staged<'_>,
        before: &mut Hook<'_>,
    ) -> Result<(), Error> {
        let parser = ndjson::NdjsonParser::new(MoneyPolicy::none());
        let max = usize::try_from(self.max_record_bytes).unwrap_or(usize::MAX);
        let mut pending = Pending::at(scan.position());
        let mut want = WINDOW;
        while scan.position() < end {
            check(self.token)?;
            let position = scan.position();
            let window = scan.fill(want)?;
            if let Some(last) = window.iter().rposition(|&b| b == b'\n') {
                let whole = &window[..=last];
                // Every line here is terminated, so lines and pieces correspond one to one.
                let mut lines = LineReader::new(whole, self.max_record_bytes);
                let mut used = 0;
                let mut full = false;
                for piece in whole.split_inclusive(|&b| b == b'\n') {
                    if position + used as u64 >= end {
                        break;
                    }
                    if pending.is_full_for(piece.len(), self.part_rows) {
                        full = true;
                        break;
                    }
                    let mut stats = ParseStats::default();
                    match lines.next_line().map_err(io_error)? {
                        Some(Line::Text(line)) => match parser.parse_line(line, &mut stats)? {
                            Some(record) => pending.rows.push(record),
                            None => pending.skipped += 1,
                        },
                        Some(Line::TooLong) => {
                            pending.skipped += 1;
                            pending.oversize += 1;
                        }
                        None => break,
                    }
                    used += piece.len();
                    pending.bytes += piece.len() as u64;
                }
                scan.consume(used);
                if full {
                    self.stage(&mut pending, scan.checkpoint()?, staged, before)?;
                }
                want = WINDOW;
            } else if window.len() < want {
                break; // A torn final line stays raw.
            } else if window.len() <= max {
                want = want.saturating_mul(2).min(max.saturating_add(1));
            } else {
                // Longer than a record may be: stream it through the hash, unbuffered. It may
                // still turn out to be torn, so remember where it began.
                if pending.is_full_for(window.len(), self.part_rows) {
                    self.stage(&mut pending, scan.checkpoint()?, staged, before)?;
                }
                let resume = match pending.bytes {
                    0 => None,
                    _ => Some(scan.checkpoint()?),
                };
                let Some(len) = self.discard_line(scan)? else {
                    if let Some(checkpoint) = resume {
                        self.stage(&mut pending, checkpoint, staged, before)?;
                    }
                    return Ok(());
                };
                pending.skipped += 1;
                pending.oversize += 1;
                pending.bytes += len;
                want = WINDOW;
            }
        }
        if pending.bytes > 0 {
            self.stage(&mut pending, scan.checkpoint()?, staged, before)?;
        }
        Ok(())
    }

    /// Consumes up to and including the next newline; `None` if the file ends first.
    fn discard_line<R: Read + Seek>(&self, scan: &mut RawScan<R>) -> Result<Option<u64>, Error> {
        let mut len = 0;
        loop {
            check(self.token)?;
            let window = scan.fill(WINDOW)?;
            if window.is_empty() {
                return Ok(None);
            }
            let newline = window.iter().position(|&b| b == b'\n');
            let take = newline.map_or(window.len(), |i| i + 1);
            scan.consume(take);
            len += take as u64;
            if newline.is_some() {
                return Ok(Some(len));
            }
        }
    }

    /// Writes the pending lines, which end at `checkpoint`, as one durable part.
    fn stage(
        &mut self,
        pending: &mut Pending,
        checkpoint: RawCheckpoint,
        staged: &mut Staged<'_>,
        before: &mut Hook<'_>,
    ) -> Result<(), Error> {
        check(self.token)?;
        let done = std::mem::replace(pending, Pending::at(checkpoint.offset));
        let name = parquet::part_name(
            staged.day,
            staged.writer,
            done.start,
            checkpoint.offset,
            &checkpoint.sha256,
        )
        .ok_or_else(|| io_error(io::ErrorKind::InvalidData.into()))?;
        // A name already listed holds these very bytes (a file cut back to an earlier length).
        // The committed part is never rewritten and must not be listed twice.
        if self.listed.insert((staged.dt.to_owned(), name.clone())) {
            let bytes = parquet::encode(&events()?, &done.rows)?;
            self.store.write_part(staged.dt, &name, &bytes, before)?;
            staged.parts.push(Part {
                dt: staged.dt.to_owned(),
                name,
                writer_id: staged.writer.as_str().to_owned(),
                rows: done.rows.len() as u64,
                skipped_lines: done.skipped,
                oversize_lines: done.oversize,
            });
        }
        staged.checkpoint = Some(checkpoint);
        Ok(())
    }
}

/// Whether `name` is a part, or the temp file of one, that a compactor writes for `dt`.
fn is_ours(name: &str, dt: &str) -> bool {
    let digits = |s: &str| s.len() == 20 && s.bytes().all(|b| b.is_ascii_digit());
    let fields = name
        .strip_suffix(".tmp")
        .unwrap_or(name)
        .strip_prefix("part-")
        .and_then(|n| n.strip_suffix(".parquet"))
        .and_then(|n| n.strip_prefix(dt))
        .and_then(|n| n.strip_prefix('-'));
    let Some(fields) = fields else {
        return false;
    };
    let mut fields = fields.rsplitn(4, '-');
    let (Some(hash), Some(end), Some(start), Some(writer)) =
        (fields.next(), fields.next(), fields.next(), fields.next())
    else {
        return false;
    };
    hash.len() == 16
        && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        && digits(end)
        && digits(start)
        && WriterId::new(writer).is_ok()
}

#[cfg(unix)]
mod store {
    //! `events/parquet/`, reached from a descriptor of the storage root one component at a time,
    //! never through a symlink.
    use super::{CancellationToken, Hook, Step, check, date, io_error, is_ours, refused};
    use crate::{Error, error::PathRefusal};
    use rustix::{
        fs::{
            AtFlags, Dir, FileType, Mode, OFlags, chmodat, fchmod, fsync, mkdirat, openat,
            renameat, statat, unlinkat,
        },
        io::Errno,
    };
    use std::{collections::BTreeSet, fs::File, io::Write, os::fd::OwnedFd, path::Path};

    fn file_mode() -> Mode {
        Mode::from_raw_mode(0o640)
    }
    fn dir_mode() -> Mode {
        Mode::from_raw_mode(0o750)
    }
    fn os(e: Errno) -> Error {
        match e {
            Errno::LOOP => refused(PathRefusal::Symlink),
            e => io_error(e.into()),
        }
    }
    const DIRECTORY: OFlags = OFlags::RDONLY
        .union(OFlags::DIRECTORY)
        .union(OFlags::NOFOLLOW)
        .union(OFlags::CLOEXEC);

    /// The type of the entry itself, `None` if there is none.
    fn kind(dir: &OwnedFd, name: &str) -> Result<Option<FileType>, Error> {
        match statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => Ok(Some(FileType::from_raw_mode(stat.st_mode))),
            Err(Errno::NOENT) => Ok(None),
            Err(e) => Err(os(e)),
        }
    }
    /// Refuses anything at `name` other than a regular file or nothing.
    fn regular_or_absent(dir: &OwnedFd, name: &str) -> Result<(), Error> {
        match kind(dir, name)? {
            None | Some(FileType::RegularFile) => Ok(()),
            Some(FileType::Symlink) => Err(refused(PathRefusal::Symlink)),
            Some(_) => Err(refused(PathRefusal::NotRegularFile)),
        }
    }
    /// The child directory, or `None` if it is absent.
    fn child(parent: &OwnedFd, name: &str) -> Result<Option<OwnedFd>, Error> {
        match kind(parent, name)? {
            None => Ok(None),
            Some(FileType::Directory) => openat(parent, name, DIRECTORY, Mode::empty())
                .map(Some)
                .map_err(os),
            Some(FileType::Symlink) => Err(refused(PathRefusal::Symlink)),
            Some(_) => Err(refused(PathRefusal::NotRegularFile)),
        }
    }
    /// The child directory, created durably at `0750` whatever the umask if it is absent.
    fn ensure(parent: &OwnedFd, name: &str) -> Result<OwnedFd, Error> {
        if let Some(dir) = child(parent, name)? {
            return Ok(dir);
        }
        match mkdirat(parent, name, dir_mode()) {
            Ok(()) => {
                chmodat(parent, name, dir_mode(), AtFlags::empty()).map_err(os)?;
                fsync(parent).map_err(os)?;
            }
            Err(Errno::EXIST) => {}
            Err(e) => return Err(os(e)),
        }
        child(parent, name)?.ok_or_else(|| refused(PathRefusal::IdentityChanged))
    }
    /// The UTF-8 names in a directory; nothing this compactor writes is named otherwise.
    fn names(dir: &OwnedFd) -> Result<Vec<String>, Error> {
        let mut names = Vec::new();
        for entry in Dir::read_from(dir).map_err(os)? {
            let entry = entry.map_err(os)?;
            if let Ok(name) = entry.file_name().to_str() {
                names.push(name.to_owned());
            }
        }
        names.sort();
        Ok(names)
    }

    pub struct Store {
        root: OwnedFd,
    }
    impl Store {
        pub fn open(root: &Path) -> Result<Self, Error> {
            let root = std::fs::canonicalize(root).map_err(io_error)?;
            let root = rustix::fs::open(&root, DIRECTORY, Mode::empty()).map_err(os)?;
            Ok(Self { root })
        }

        /// Deletes the parts and temp files that `listed` does not name.
        pub fn remove_orphans(
            &self,
            listed: &BTreeSet<(String, String)>,
            token: &CancellationToken,
            before: &mut Hook<'_>,
        ) -> Result<u64, Error> {
            let Some(events) = child(&self.root, "events")? else {
                return Ok(0);
            };
            let Some(parquet) = child(&events, "parquet")? else {
                return Ok(0);
            };
            let mut removed = 0;
            for partition in names(&parquet)? {
                let Some(dt) = partition.strip_prefix("dt=").filter(|d| date(d).is_some()) else {
                    continue;
                };
                let Some(dir) = child(&parquet, &partition)? else {
                    continue;
                };
                let mut here = 0;
                for name in names(&dir)? {
                    if !is_ours(&name, dt)
                        || listed.contains(&(dt.to_owned(), name.clone()))
                        || kind(&dir, &name)? != Some(FileType::RegularFile)
                    {
                        continue;
                    }
                    check(token)?;
                    before(Step::RemoveOrphan).map_err(io_error)?;
                    unlinkat(&dir, &name, AtFlags::empty()).map_err(os)?;
                    here += 1;
                }
                if here > 0 {
                    fsync(&dir).map_err(os)?;
                }
                removed += here;
            }
            Ok(removed)
        }

        /// Temp file, `fsync`, rename, directory `fsync`; mode `0640`. After an error the temp
        /// file is left, as after a crash: the next run removes it.
        pub fn write_part(
            &self,
            dt: &str,
            name: &str,
            bytes: &[u8],
            before: &mut Hook<'_>,
        ) -> Result<(), Error> {
            let events = ensure(&self.root, "events")?;
            let parquet = ensure(&events, "parquet")?;
            let dir = ensure(&parquet, &format!("dt={dt}"))?;
            let temp = format!("{name}.tmp");
            regular_or_absent(&dir, name)?;
            regular_or_absent(&dir, &temp)?;
            before(Step::CreateTemp).map_err(io_error)?;
            match unlinkat(&dir, &temp, AtFlags::empty()) {
                Ok(()) | Err(Errno::NOENT) => {}
                Err(e) => return Err(os(e)),
            }
            let flags =
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            let mut file = File::from(openat(&dir, &temp, flags, file_mode()).map_err(os)?);
            fchmod(&file, file_mode()).map_err(os)?;
            before(Step::WriteTemp).map_err(io_error)?;
            file.write_all(bytes).map_err(io_error)?;
            before(Step::SyncTemp).map_err(io_error)?;
            file.sync_all().map_err(io_error)?;
            before(Step::Rename).map_err(io_error)?;
            renameat(&dir, &temp, &dir, name).map_err(os)?;
            before(Step::SyncDir).map_err(io_error)?;
            fsync(&dir).map_err(os)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_compactor_names_are_ours() {
        let day = date("2026-12-04").unwrap();
        let writer = WriterId::new("web-1_a").unwrap();
        let name = parquet::part_name(day, &writer, 0, 77, &"ab".repeat(32)).unwrap();
        assert!(is_ours(&name, "2026-12-04"));
        assert!(is_ours(&format!("{name}.tmp"), "2026-12-04"));
        assert!(!is_ours(&name, "2026-12-05"));
        for other in [
            "part-0000.parquet",
            "notes.txt",
            "part-2026-12-04-web-1-0-77-abababababababab.parquet",
            "part-2026-12-04-00000000000000000000-00000000000000000077-abababababababab.parquet",
            &format!("x{name}"),
            &format!("{name}.bak"),
        ] {
            assert!(!is_ours(other, "2026-12-04"), "{other}");
        }
    }
}
