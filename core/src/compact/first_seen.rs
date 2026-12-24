//! The first-seen index: for every `(event, identity field, identity value)` that compaction has
//! consumed, the earliest timestamp, in microseconds. Retention cohorts are defined by an
//! identity's first-ever event, which stays true after the history is pruned.
//!
//! The index is one immutable file, `<storage.root>/indexes/first_seen-<fingerprint>.parquet`,
//! named by [`Manifest::first_seen`], so it is committed by the same rename as the parts it covers.
//! It is never edited: [`IndexBuilder::finish`] writes a new one, and files the manifest does not
//! name are [`orphans`]. Money policy and query filters play no part: an occurrence is a fact.
//!
//! # Layout
//!
//! A Parquet file with the columns `event`, `field` (`u32`, see [`IdentityField`]), `value` and
//! `ts` (`i64` microseconds, not a date: a date depends on the query's time zone). Rows are sorted
//! by `(event, field, value)` and each key occurs once. The last row group is a directory, three
//! rows per data row group: its first key, its last key, and `(value = SHA-256 of its bytes,
//! field = its rows, ts = its length)`. So a reader opens only the row groups that can hold an
//! asked-for key.
//!
//! # Integrity
//!
//! The footer holds where the directory is and its SHA-256, and a SHA-256 of everything after the
//! directory (the footer included), which is also the file's name. Every byte a reader uses is checked against that chain before it
//! is parsed, and a mismatch is an error, never an absent identity. Row groups that are not read
//! are not checked; [`IndexBuilder::finish`] reads, and so checks, all of them.
//!
//! # Errors
//!
//! A damaged index is [`IoKind::InvalidData`], a missing one [`IoKind::NotFound`], both as
//! [`Error::IoError`] for the source `events`. No error holds a path or an identity value.
use crate::{
    Error,
    compact::manifest::{FirstSeen, Manifest},
    error::IoKind,
    parsers::ndjson::EventRecord,
    paths::SourceDir,
    spec::Ident,
    timestamp::Timestamp,
};
use polars::prelude::{Column, DataFrame, NamedFrom, Series};
use polars_io::{
    SerReader,
    prelude::{
        KeyValueMetadata, ParallelStrategy, ParquetReader, ParquetWriter, StatisticsOptions,
    },
};
use sha2::{Digest, Sha256};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet, BinaryHeap, btree_map},
    fs::File,
    io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write},
    ops::Bound,
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
};

const DIR: &str = "indexes";
const PREFIX: &str = "first_seen-";
const SUFFIX: &str = ".parquet";
const TEMP_SUFFIX: &str = ".tmp";
/// Hex characters of the footer digest in a file name.
const NAME_HEX: usize = 32;
const DIGEST_LEN: usize = 64;
const NUMBER: usize = 20;
/// Footer marker of the directory's place: `start`, `length`, `rows` (20 digits each), SHA-256.
const DIR_MARKER: &str = "astrolab-fs1-dir:";
const DIR_VALUE: usize = 3 * NUMBER + DIGEST_LEN;
/// Footer marker of the footer's own SHA-256.
const SUM_MARKER: &str = "astrolab-fs1-sum:";
/// A row group is closed at this many rows, or once its keys reach this many bytes.
const GROUP_ROWS: usize = 8192;
const GROUP_BYTES: usize = 1024 * 1024;
/// What one buffered key costs besides its strings.
const ENTRY_OVERHEAD: usize = 112;
/// This many spilled runs are merged into one, which bounds the open files.
const MAX_RUNS: usize = 32;
const MAX_FOOTER: u64 = 64 * 1024 * 1024;

/// The identity fields the index covers. Any other field is not indexed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum IdentityField {
    /// `user_id`.
    UserId,
    /// `session_id`.
    SessionId,
    /// `anon_id`.
    AnonId,
}
impl IdentityField {
    const ALL: [Self; 3] = [Self::UserId, Self::SessionId, Self::AnonId];
    /// The field of that name, or `None` if it is not indexed.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|f| f.name() == name)
    }
    /// The column name.
    pub fn name(self) -> &'static str {
        match self {
            Self::UserId => "user_id",
            Self::SessionId => "session_id",
            Self::AnonId => "anon_id",
        }
    }
    fn stored(self) -> u32 {
        self as u32
    }
    fn from_stored(n: u32) -> Option<Self> {
        Self::ALL.into_iter().find(|f| f.stored() == n)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Key {
    event: String,
    field: IdentityField,
    value: String,
}
impl Key {
    fn bytes(&self) -> usize {
        self.event.len() + self.value.len()
    }
}

/// A step of [`IndexBuilder`]'s writing, so tests can fail before any of them. `Spill` is each
/// temporary run; the others happen once, in this order, in [`IndexBuilder::finish`], `WriteTemp`
/// before every row group.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Spill,
    CreateTemp,
    WriteTemp,
    SyncTemp,
    Rename,
    SyncDir,
}
type Hook<'a> = dyn FnMut(Step) -> io::Result<()> + 'a;

fn source() -> Result<Ident, Error> {
    Ident::new("events")
}
fn fail(kind: IoKind) -> Error {
    match source() {
        Ok(source) => Error::IoError { source, kind },
        Err(e) => e,
    }
}
fn damaged() -> Error {
    fail(IoKind::InvalidData)
}
fn os(e: io::Error) -> Error {
    fail(e.kind().into())
}

/// The contained `indexes/` directory, `None` if it does not exist.
fn indexes(root: &Path) -> Result<Option<SourceDir>, Error> {
    match SourceDir::open_dir(source()?, root, "*").and_then(|d| d.child(DIR, "*")) {
        Ok(dir) => Ok(Some(dir)),
        Err(Error::IoError {
            kind: IoKind::NotFound,
            ..
        }) => Ok(None),
        Err(e) => Err(e),
    }
}

fn open_index_file(root: &Path, name: &str) -> Result<File, Error> {
    let dir = indexes(root)?.ok_or_else(|| fail(IoKind::NotFound))?;
    Ok(dir.open_file(name)?.into_file())
}

/// The names in `indexes/` that are ours (index files and temporary files) and that `manifest`
/// does not name. Call it, and delete them, only while holding the compaction lock: a running
/// builder's temporary files are among them.
pub fn orphans(root: &Path, manifest: &Manifest) -> Result<Vec<String>, Error> {
    let Some(dir) = indexes(root)? else {
        return Ok(Vec::new());
    };
    let listed = manifest.first_seen.as_ref().map(|i| i.name.as_str());
    Ok(dir
        .list()?
        .into_iter()
        .filter(|n| {
            n.strip_prefix(PREFIX)
                .is_some_and(|rest| rest.ends_with(SUFFIX) || rest.ends_with(TEMP_SUFFIX))
                && Some(n.as_str()) != listed
        })
        .collect())
}

fn hex(hash: Sha256) -> String {
    hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// What [`lookup`] found, and how much of the index it read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lookup<'a> {
    /// The earliest occurrence of each asked-for value that the index holds.
    pub found: BTreeMap<&'a str, Timestamp>,
    /// Data row groups in the index.
    pub row_groups: usize,
    /// Data row groups that were read.
    pub row_groups_read: usize,
}

/// The earliest occurrence of `event` for each of `values` under `field`. Values the index does not
/// hold are absent from the result. `check` runs before every row group; its error ends the lookup
/// (pass the query's cancellation and timeout check).
///
/// Only the row groups whose key range holds an asked-for value are read, so memory is bounded by
/// `values` plus one row group. `index` is the manifest's entry.
pub fn lookup<'a>(
    root: &Path,
    index: &FirstSeen,
    event: &str,
    field: IdentityField,
    values: &'a BTreeSet<String>,
    check: &mut dyn FnMut() -> Result<(), Error>,
) -> Result<Lookup<'a>, Error> {
    check()?;
    Index::open(root, index)?.lookup(event, field, values, check)
}

fn each_row(
    frame: &DataFrame,
    mut row: impl FnMut(&str, u32, &str, i64) -> Result<(), Error>,
) -> Result<(), Error> {
    let series = |name: &str| frame.column(name).map(Column::as_materialized_series);
    let columns = (|| {
        Ok::<_, polars::prelude::PolarsError>((
            series("event")?.str()?,
            series("field")?.u32()?,
            series("value")?.str()?,
            series("ts")?.i64()?,
        ))
    })();
    let (event, field, value, ts) = columns.map_err(|_| damaged())?;
    for (((e, f), v), t) in event
        .iter()
        .zip(field.iter())
        .zip(value.iter())
        .zip(ts.iter())
    {
        match (e, f, v, t) {
            (Some(e), Some(f), Some(v), Some(t)) => row(e, f, v, t)?,
            _ => return Err(damaged()),
        }
    }
    Ok(())
}

struct Group {
    first: Key,
    last: Key,
    start: u64,
    len: u64,
    rows: usize,
    /// Rows in the groups before this one.
    offset: usize,
    sha256: String,
}

/// An open index whose footer and directory have been verified. It keeps its descriptor, so it
/// stays readable if a compaction removes the file.
pub(crate) struct Index {
    file: File,
    metadata: Metadata,
    groups: Vec<Group>,
}
type Metadata = Arc<polars_io::parquet::read::FileMetadata>;

/// Whether the file's bytes `[start, start + len)` have this digest.
fn range_matches(file: &mut File, start: u64, len: u64, sha256: &str) -> Result<bool, Error> {
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
    let mut left = len;
    file.seek(SeekFrom::Start(start)).map_err(os)?;
    while left > 0 {
        let want = buffer
            .len()
            .min(usize::try_from(left).unwrap_or(usize::MAX));
        let got = file.read(&mut buffer[..want]).map_err(os)?;
        if got == 0 {
            return Ok(false);
        }
        hash.update(&buffer[..got]);
        left -= got as u64;
    }
    Ok(hex(hash) == sha256)
}

/// Everything after the last row group (Parquet's offset index and footer), and where the two
/// values are in it.
struct Footer {
    bytes: Vec<u8>,
    /// Offset of `bytes` in the file.
    start: u64,
    directory: usize,
    sum: usize,
}
impl Footer {
    /// `from` is where the last row group ends; `None` takes it from the stored directory place,
    /// which the digest then has to confirm.
    fn read(file: &mut File, from: Option<u64>) -> Result<Self, Error> {
        let len = file.seek(SeekFrom::End(0)).map_err(os)?;
        let mut tail = [0; 8];
        let tail_at = len.checked_sub(8).ok_or_else(damaged)?;
        file.seek(SeekFrom::Start(tail_at)).map_err(os)?;
        file.read_exact(&mut tail).map_err(os)?;
        let size = u64::from(u32::from_le_bytes([tail[0], tail[1], tail[2], tail[3]]));
        let start = tail_at
            .checked_sub(size)
            .filter(|_| &tail[4..] == b"PAR1" && size <= MAX_FOOTER)
            .ok_or_else(damaged)?;
        let mut bytes = Vec::new();
        file.seek(SeekFrom::Start(start)).map_err(os)?;
        file.take(len - start).read_to_end(&mut bytes).map_err(os)?;
        let find = |marker: &str, value: usize| {
            bytes
                .windows(marker.len())
                .rposition(|w| w == marker.as_bytes())
                .map(|at| at + marker.len())
                .filter(|at| bytes.len() - at >= value)
                .ok_or_else(damaged)
        };
        let mut directory = find(DIR_MARKER, DIR_VALUE)?;
        let mut sum = find(SUM_MARKER, DIGEST_LEN)?;
        let from = match from {
            Some(from) => from,
            None => {
                let number = |at: usize| {
                    std::str::from_utf8(&bytes[at..at + NUMBER])
                        .ok()
                        .and_then(|text| text.parse::<u64>().ok())
                        .ok_or_else(damaged)
                };
                number(directory)?
                    .checked_add(number(directory + NUMBER)?)
                    .ok_or_else(damaged)?
            }
        };
        let before = start
            .checked_sub(from)
            .filter(|n| *n <= MAX_FOOTER)
            .ok_or_else(damaged)?;
        let mut all = Vec::new();
        file.seek(SeekFrom::Start(from)).map_err(os)?;
        file.take(before).read_to_end(&mut all).map_err(os)?;
        directory += all.len();
        sum += all.len();
        all.extend_from_slice(&bytes);
        let (bytes, start) = (all, from);
        Ok(Self {
            bytes,
            start,
            directory,
            sum,
        })
    }
    fn digest(&self) -> String {
        let mut hash = Sha256::new();
        hash.update(&self.bytes[..self.sum]);
        hash.update([b'0'; DIGEST_LEN]);
        hash.update(&self.bytes[self.sum + DIGEST_LEN..]);
        hex(hash)
    }
    fn text(&self, at: usize, len: usize) -> Result<&str, Error> {
        std::str::from_utf8(&self.bytes[at..at + len]).map_err(|_| damaged())
    }
}

impl Index {
    pub(crate) fn open(root: &Path, entry: &FirstSeen) -> Result<Self, Error> {
        let mut file = open_index_file(root, &entry.name)?;
        let footer = Footer::read(&mut file, None)?;
        let digest = footer.digest();
        if footer.text(footer.sum, DIGEST_LEN)? != digest || entry.name != file_name(&digest) {
            return Err(damaged());
        }
        let number = |i: usize| {
            footer
                .text(footer.directory + i * NUMBER, NUMBER)?
                .parse::<u64>()
                .map_err(|_| damaged())
        };
        let (start, len, rows) = (number(0)?, number(1)?, number(2)?);
        let sha256 = footer.text(footer.directory + 3 * NUMBER, DIGEST_LEN)?;
        if start.checked_add(len) != Some(footer.start)
            || !range_matches(&mut file, start, len, sha256)?
        {
            return Err(damaged());
        }
        let metadata = catch_unwind(AssertUnwindSafe(|| {
            let mut reader = ParquetReader::new(file.try_clone().ok()?);
            reader.get_metadata().ok().cloned()
        }))
        .ok()
        .flatten()
        .ok_or_else(damaged)?;
        let mut index = Self {
            file,
            metadata,
            groups: Vec::new(),
        };
        let rows = usize::try_from(rows).map_err(|_| damaged())?;
        let data_rows = index
            .metadata
            .num_rows
            .checked_sub(rows)
            .filter(|n| *n as u64 == entry.rows)
            .ok_or_else(damaged)?;
        index.groups = directory(&index.decode(data_rows, rows)?, start)?;
        if index.groups.iter().map(|g| g.rows).sum::<usize>() != data_rows {
            return Err(damaged());
        }
        Ok(index)
    }

    /// The rows `[offset, offset + rows)`, whose bytes the caller has verified.
    fn decode(&self, offset: usize, rows: usize) -> Result<DataFrame, Error> {
        catch_unwind(AssertUnwindSafe(|| {
            let mut reader = ParquetReader::new(self.file.try_clone().ok()?);
            reader.set_metadata(self.metadata.clone());
            reader
                .with_slice(Some((offset, rows)))
                .read_parallel(ParallelStrategy::None)
                .finish()
                .ok()
        }))
        .ok()
        .flatten()
        .filter(|frame| frame.height() == rows)
        .ok_or_else(damaged)
    }

    /// See [`lookup`].
    pub(crate) fn lookup<'a>(
        &mut self,
        event: &str,
        field: IdentityField,
        values: &'a BTreeSet<String>,
        check: &mut dyn FnMut() -> Result<(), Error>,
    ) -> Result<Lookup<'a>, Error> {
        let mut out = Lookup {
            found: BTreeMap::new(),
            row_groups: self.groups.len(),
            row_groups_read: 0,
        };
        for i in 0..self.groups.len() {
            check()?;
            let group = &self.groups[i];
            let target = (event, field);
            let first = (group.first.event.as_str(), group.first.field);
            let last = (group.last.event.as_str(), group.last.field);
            if target < first || target > last {
                continue;
            }
            let low = if first == target {
                Bound::Included(group.first.value.as_str())
            } else {
                Bound::Unbounded
            };
            let high = if last == target {
                Bound::Included(group.last.value.as_str())
            } else {
                Bound::Unbounded
            };
            if values.range::<str, _>((low, high)).next().is_none() {
                continue;
            }
            out.row_groups_read += 1;
            let frame = self.read_group(i)?;
            each_row(&frame, |e, f, value, ts| {
                if e == event
                    && f == field.stored()
                    && let Some(asked) = values.get(value)
                {
                    let ts = Timestamp::from_stored(ts, None).map_err(|_| damaged())?;
                    out.found.insert(asked.as_str(), ts);
                }
                Ok(())
            })?;
        }
        Ok(out)
    }

    fn read_group(&mut self, i: usize) -> Result<DataFrame, Error> {
        let group = &self.groups[i];
        if !range_matches(&mut self.file, group.start, group.len, &group.sha256)? {
            return Err(damaged());
        }
        self.decode(group.offset, group.rows)
    }
}

/// The groups a directory describes. They must fill the file up to `end`, where it begins.
fn directory(frame: &DataFrame, end: u64) -> Result<Vec<Group>, Error> {
    let mut rows = Vec::new();
    each_row(frame, |event, field, value, ts| {
        rows.push((event.to_owned(), field, value.to_owned(), ts));
        Ok(())
    })?;
    if rows.len() % 3 != 0 {
        return Err(damaged());
    }
    let key = |row: &(String, u32, String, i64)| {
        Ok::<_, Error>(Key {
            event: row.0.clone(),
            field: IdentityField::from_stored(row.1).ok_or_else(damaged)?,
            value: row.2.clone(),
        })
    };
    let mut groups = Vec::new();
    let (mut start, mut offset) = (0u64, 0usize);
    for chunk in rows.as_chunks::<3>().0 {
        let (_, count, sha256, len) = &chunk[2];
        let group = Group {
            first: key(&chunk[0])?,
            last: key(&chunk[1])?,
            start,
            len: u64::try_from(*len).map_err(|_| damaged())?,
            rows: *count as usize,
            offset,
            sha256: sha256.clone(),
        };
        if group.first > group.last {
            return Err(damaged());
        }
        start = start.checked_add(group.len).ok_or_else(damaged)?;
        offset = offset.checked_add(group.rows).ok_or_else(damaged)?;
        groups.push(group);
    }
    if start != end {
        return Err(damaged());
    }
    Ok(groups)
}

fn file_name(digest: &str) -> String {
    format!("{PREFIX}{}{SUFFIX}", &digest[..NAME_HEX])
}

/// A sorted stream of keys: one of the builder's inputs.
enum Input {
    Memory(btree_map::IntoIter<Key, i64>),
    Run(BufReader<File>),
    Previous {
        index: Box<Index>,
        group: usize,
        rows: std::vec::IntoIter<(Key, i64)>,
    },
}
impl Input {
    fn next(&mut self) -> Result<Option<(Key, i64)>, Error> {
        match self {
            Self::Memory(rows) => Ok(rows.next()),
            Self::Run(run) => read_record(run).map_err(os),
            Self::Previous { index, group, rows } => loop {
                if let Some(row) = rows.next() {
                    return Ok(Some(row));
                }
                if *group == index.groups.len() {
                    return Ok(None);
                }
                let frame = index.read_group(*group)?;
                *group += 1;
                let mut next = Vec::with_capacity(frame.height());
                each_row(&frame, |event, field, value, ts| {
                    let key = Key {
                        event: event.to_owned(),
                        field: IdentityField::from_stored(field).ok_or_else(damaged)?,
                        value: value.to_owned(),
                    };
                    next.push((key, ts));
                    Ok(())
                })?;
                *rows = next.into_iter();
            },
        }
    }
}

/// Hands `emit` every key of the sorted inputs once, in order, with its earliest timestamp.
fn merge(
    mut inputs: Vec<Input>,
    mut emit: impl FnMut(Key, i64) -> Result<(), Error>,
) -> Result<(), Error> {
    let mut heads = BinaryHeap::new();
    for (i, input) in inputs.iter_mut().enumerate() {
        if let Some((key, ts)) = input.next()? {
            heads.push(Reverse((key, ts, i)));
        }
    }
    let mut pending: Option<(Key, i64)> = None;
    while let Some(Reverse((key, ts, i))) = heads.pop() {
        if let Some((key, ts)) = inputs[i].next()? {
            heads.push(Reverse((key, ts, i)));
        }
        match &mut pending {
            Some((held, min)) if *held == key => *min = (*min).min(ts),
            _ => {
                if let Some((key, ts)) = pending.replace((key, ts)) {
                    emit(key, ts)?;
                }
            }
        }
    }
    match pending {
        Some((key, ts)) => emit(key, ts),
        None => Ok(()),
    }
}

/// A run record: field byte, then event and value each as a length and bytes, then the timestamp.
fn write_record(out: &mut impl Write, key: &Key, ts: i64) -> io::Result<()> {
    out.write_all(&[key.field as u8])?;
    for text in [&key.event, &key.value] {
        out.write_all(&(text.len() as u64).to_le_bytes())?;
        out.write_all(text.as_bytes())?;
    }
    out.write_all(&ts.to_le_bytes())
}

fn read_record(run: &mut BufReader<File>) -> io::Result<Option<(Key, i64)>> {
    fn bad() -> io::Error {
        io::ErrorKind::InvalidData.into()
    }
    fn number(run: &mut impl Read) -> io::Result<[u8; 8]> {
        let mut n = [0; 8];
        run.read_exact(&mut n)?;
        Ok(n)
    }
    fn text(run: &mut impl Read) -> io::Result<String> {
        let len = u64::from_le_bytes(number(run)?);
        let mut bytes = Vec::new();
        run.take(len).read_to_end(&mut bytes)?;
        if bytes.len() as u64 != len {
            return Err(bad());
        }
        String::from_utf8(bytes).map_err(|_| bad())
    }
    let mut field = [0];
    if run.read(&mut field)? == 0 {
        return Ok(None);
    }
    let field = IdentityField::from_stored(field[0].into()).ok_or_else(bad)?;
    let event = text(run)?;
    let value = text(run)?;
    let ts = i64::from_le_bytes(number(run)?);
    Ok(Some((
        Key {
            event,
            field,
            value,
        },
        ts,
    )))
}

/// Builds the next index from records in any order, keeping the earliest timestamp per key.
///
/// Use it only while holding the compaction lock. Feed every consumed record to
/// [`add`](Self::add), then [`finish`](Self::finish) and commit the returned entry in the manifest
/// together with the parts. Nothing the current manifest names is touched.
pub struct IndexBuilder {
    root: PathBuf,
    previous: Option<FirstSeen>,
    limit: usize,
    keys: BTreeMap<Key, i64>,
    used: usize,
    /// Names of the spilled runs.
    runs: Vec<String>,
    /// Set when a test hook "crashes" the builder, which must then leave its files.
    abandoned: bool,
    /// The error of a failed spill: keys may be lost, so nothing more is accepted or written.
    failed: Option<Error>,
}
impl std::fmt::Debug for IndexBuilder {
    // No identity values.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IndexBuilder")
            .field("keys", &self.keys.len())
            .field("runs", &self.runs.len())
            .finish_non_exhaustive()
    }
}
impl IndexBuilder {
    /// A builder that extends `previous`, the current manifest's entry, and buffers about
    /// `memory_limit` bytes of keys before spilling a sorted run into `indexes/`. `finish` needs a
    /// few row groups (about 1 MiB of keys each) on top. `root` is the storage root and must exist.
    pub fn new(root: &Path, previous: Option<&FirstSeen>, memory_limit: usize) -> Self {
        Self {
            root: root.to_owned(),
            previous: previous.cloned(),
            limit: memory_limit,
            keys: BTreeMap::new(),
            used: 0,
            runs: Vec::new(),
            abandoned: false,
            failed: None,
        }
    }

    /// Takes in one record. A null identity is ignored.
    pub fn add(&mut self, record: &EventRecord) -> Result<(), Error> {
        self.add_with_hook(record, &mut |_| Ok(()))
    }
    /// Test seam for [`add`](Self::add); see [`finish_with_hook`](Self::finish_with_hook).
    #[doc(hidden)]
    pub fn add_with_hook(
        &mut self,
        record: &EventRecord,
        before: &mut Hook<'_>,
    ) -> Result<(), Error> {
        if let Some(e) = &self.failed {
            return Err(e.clone());
        }
        let ts = record.ts.micros();
        for (field, value) in [
            (IdentityField::UserId, &record.user_id),
            (IdentityField::SessionId, &record.session_id),
            (IdentityField::AnonId, &record.anon_id),
        ] {
            let Some(value) = value else { continue };
            let key = Key {
                event: record.event.clone(),
                field,
                value: value.clone(),
            };
            let cost = key.bytes() + ENTRY_OVERHEAD;
            match self.keys.entry(key) {
                btree_map::Entry::Occupied(mut held) => {
                    *held.get_mut() = (*held.get()).min(ts);
                }
                btree_map::Entry::Vacant(free) => {
                    free.insert(ts);
                    self.used += cost;
                }
            }
        }
        if self.used >= self.limit
            && !self.keys.is_empty()
            && let Err(e) = self.spill(before)
        {
            self.failed = Some(e.clone());
            return Err(e);
        }
        Ok(())
    }

    /// Writes the new index and returns its manifest entry. With nothing added it writes nothing
    /// and returns the previous entry; so it does when the result would be the previous file.
    pub fn finish(self) -> Result<Option<FirstSeen>, Error> {
        self.finish_with_hook(&mut |_| Ok(()))
    }
    /// Test seam: `before` runs ahead of each [`Step`] and its error abandons the build there,
    /// leaving on disk what a crash at that point would leave.
    #[doc(hidden)]
    pub fn finish_with_hook(mut self, before: &mut Hook<'_>) -> Result<Option<FirstSeen>, Error> {
        if let Some(e) = &self.failed {
            return Err(e.clone());
        }
        if self.keys.is_empty() && self.runs.is_empty() {
            return Ok(self.previous.take());
        }
        let mut inputs = self.open_runs()?;
        inputs.push(Input::Memory(std::mem::take(&mut self.keys).into_iter()));
        if let Some(previous) = &self.previous {
            inputs.push(Input::Previous {
                index: Box::new(Index::open(&self.root, previous)?),
                group: 0,
                rows: Vec::new().into_iter(),
            });
        }
        self.write_index(inputs, before).map(Some)
    }

    fn step(&mut self, before: &mut Hook<'_>, step: Step) -> Result<(), Error> {
        before(step).map_err(|e| {
            self.abandoned = true;
            os(e)
        })
    }

    fn open_runs(&self) -> Result<Vec<Input>, Error> {
        self.runs
            .iter()
            .map(|name| {
                let file = open_index_file(&self.root, name)?;
                Ok(Input::Run(BufReader::new(file)))
            })
            .collect()
    }

    fn spill(&mut self, before: &mut Hook<'_>) -> Result<(), Error> {
        self.step(before, Step::Spill)?;
        let dir = disk::Dir::create(&self.root)?;
        let (name, file) = dir.temp()?;
        self.runs.push(name);
        let mut out = BufWriter::new(file);
        for (key, ts) in std::mem::take(&mut self.keys) {
            write_record(&mut out, &key, ts).map_err(os)?;
        }
        out.flush().map_err(os)?;
        self.used = 0;
        if self.runs.len() < MAX_RUNS {
            return Ok(());
        }
        let inputs = self.open_runs()?;
        let (name, file) = dir.temp()?;
        let old = std::mem::replace(&mut self.runs, vec![name]);
        let mut out = BufWriter::new(file);
        let merged = merge(inputs, |key, ts| {
            write_record(&mut out, &key, ts).map_err(os)
        })
        .and_then(|()| out.flush().map_err(os));
        for name in old {
            dir.remove(&name);
        }
        merged
    }

    fn write_index(
        &mut self,
        inputs: Vec<Input>,
        before: &mut Hook<'_>,
    ) -> Result<FirstSeen, Error> {
        self.step(before, Step::CreateTemp)?;
        let dir = disk::Dir::create(&self.root)?;
        let (temp, mut file) = dir.temp()?;
        let written = self.write_file(inputs, &mut file, before);
        let (digest, rows) = match written {
            Ok(done) => done,
            Err(e) => {
                if !self.abandoned {
                    dir.remove(&temp);
                }
                return Err(e);
            }
        };
        let entry = FirstSeen {
            name: file_name(&digest),
            rows,
        };
        if self.previous.as_ref() == Some(&entry) {
            dir.remove(&temp);
            return Ok(entry);
        }
        self.step(before, Step::SyncTemp)?;
        file.sync_all().map_err(os)?;
        self.step(before, Step::Rename)?;
        dir.rename(&temp, &entry.name)?;
        self.step(before, Step::SyncDir)?;
        dir.sync()?;
        Ok(entry)
    }

    /// Writes the merged inputs as an index into `file`; returns the footer digest and the keys.
    fn write_file(
        &mut self,
        inputs: Vec<Input>,
        file: &mut File,
        before: &mut Hook<'_>,
    ) -> Result<(String, u64), Error> {
        let mut out = Writer::new(file.try_clone().map_err(os)?)?;
        let mut group = Rows::default();
        let mut directory = Rows::default();
        let mut total = 0u64;
        let mut flush = |group: &mut Rows, directory: &mut Rows| -> Result<(), Error> {
            self.step(before, Step::WriteTemp)?;
            let rows = group.ts.len();
            let ends = [0, rows - 1];
            for i in ends {
                directory.push(&group.event[i], group.field[i], &group.value[i], 0);
            }
            let (_, len, sha256) = out.write(std::mem::take(group))?;
            directory.push("", rows as u32, &sha256, len as i64);
            Ok(())
        };
        merge(inputs, |key, ts| {
            group.bytes += key.bytes();
            group.push(&key.event, key.field.stored(), &key.value, ts);
            total += 1;
            if group.ts.len() >= GROUP_ROWS || group.bytes >= GROUP_BYTES {
                flush(&mut group, &mut directory)?;
            }
            Ok(())
        })?;
        if !group.ts.is_empty() {
            flush(&mut group, &mut directory)?;
        }
        let rows = directory.ts.len();
        let (start, len, sha256) = out.write(directory)?;
        out.finish()?;

        let mut footer = Footer::read(file, Some(start + len))?;
        let place = format!("{start:020}{len:020}{rows:020}{sha256}");
        footer.bytes[footer.directory..footer.directory + DIR_VALUE]
            .copy_from_slice(place.as_bytes());
        let digest = footer.digest();
        footer.bytes[footer.sum..footer.sum + DIGEST_LEN].copy_from_slice(digest.as_bytes());
        file.seek(SeekFrom::Start(footer.start)).map_err(os)?;
        file.write_all(&footer.bytes).map_err(os)?;
        Ok((digest, total))
    }
}
impl Drop for IndexBuilder {
    fn drop(&mut self) {
        // Best effort: whatever stays is an orphan.
        if !self.abandoned
            && !self.runs.is_empty()
            && let Ok(dir) = disk::Dir::create(&self.root)
        {
            for name in &self.runs {
                dir.remove(name);
            }
        }
    }
}

/// The columns of one row group.
#[derive(Default)]
struct Rows {
    event: Vec<String>,
    field: Vec<u32>,
    value: Vec<String>,
    ts: Vec<i64>,
    bytes: usize,
}
impl Rows {
    fn push(&mut self, event: &str, field: u32, value: &str, ts: i64) {
        self.event.push(event.to_owned());
        self.field.push(field);
        self.value.push(value.to_owned());
        self.ts.push(ts);
    }
    fn frame(self) -> Option<DataFrame> {
        let height = self.ts.len();
        let columns = vec![
            Series::new("event".into(), self.event).into(),
            Series::new("field".into(), self.field).into(),
            Series::new("value".into(), self.value).into(),
            Series::new("ts".into(), self.ts).into(),
        ];
        DataFrame::new(height, columns).ok()
    }
}

/// Where the writer is and the digest of what it wrote since the last row group began.
#[derive(Default)]
struct Written {
    position: u64,
    hash: Sha256,
}
struct Sink {
    file: File,
    written: Arc<Mutex<Written>>,
}
impl Write for Sink {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let n = self.file.write(bytes)?;
        let mut written = self.written.lock().unwrap_or_else(PoisonError::into_inner);
        written.position += n as u64;
        written.hash.update(&bytes[..n]);
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

/// A Parquet writer that reports the place and digest of every row group.
struct Writer {
    parquet: polars_io::parquet::write::BatchedWriter<Sink>,
    written: Arc<Mutex<Written>>,
    /// Where the next row group starts; the first one includes the leading magic.
    start: u64,
}
impl Writer {
    fn new(file: File) -> Result<Self, Error> {
        let written = Arc::new(Mutex::new(Written::default()));
        let placeholders = [
            ("astrolab.dir", DIR_MARKER, DIR_VALUE),
            ("astrolab.sum", SUM_MARKER, DIGEST_LEN),
        ]
        .map(|(key, marker, len)| (key.to_owned(), format!("{marker}{}", "0".repeat(len))));
        let schema = Rows::default()
            .frame()
            .ok_or_else(damaged)?
            .schema()
            .clone();
        let sink = Sink {
            file,
            written: written.clone(),
        };
        let parquet = ParquetWriter::new(sink)
            // Statistics would copy identity values into the footer; the directory has the ranges.
            .with_statistics(StatisticsOptions::empty())
            .with_key_value_metadata(Some(KeyValueMetadata::from_static(placeholders.into())))
            .batched(&schema)
            .map_err(|_| fail(IoKind::Other))?;
        Ok(Self {
            parquet,
            written,
            start: 0,
        })
    }
    /// Writes one row group and returns its start, length and SHA-256.
    fn write(&mut self, rows: Rows) -> Result<(u64, u64, String), Error> {
        let frame = rows.frame().ok_or_else(|| fail(IoKind::Other))?;
        self.parquet
            .write_batch(&frame)
            .map_err(|_| fail(IoKind::Other))?;
        let mut written = self.written.lock().unwrap_or_else(PoisonError::into_inner);
        let start = std::mem::replace(&mut self.start, written.position);
        let sha256 = hex(std::mem::take(&mut written.hash));
        Ok((start, written.position - start, sha256))
    }
    fn finish(self) -> Result<(), Error> {
        self.parquet.finish().map_err(|_| fail(IoKind::Other))?;
        Ok(())
    }
}

/// Distinguishes this process's temporary files.
static TEMPS: AtomicU64 = AtomicU64::new(0);
fn temp_name() -> String {
    let n = TEMPS.fetch_add(1, Ordering::Relaxed);
    format!("{PREFIX}{}-{n}{TEMP_SUFFIX}", std::process::id())
}

#[cfg(unix)]
mod disk {
    use super::{DIR, Error, File, Path, fail, indexes, io, os, temp_name};
    use crate::error::{IoKind, PathRefusal};
    use rustix::{
        fs::{AtFlags, Mode, OFlags, chmodat, fchmod, fsync, mkdirat, openat, renameat, unlinkat},
        io::Errno,
    };
    use std::os::fd::OwnedFd;

    fn dir_mode() -> Mode {
        Mode::from_raw_mode(0o750)
    }
    fn errno(e: Errno) -> Error {
        match e {
            Errno::LOOP => match super::source() {
                Ok(source) => Error::PathRefused {
                    source,
                    reason: PathRefusal::Symlink,
                },
                Err(e) => e,
            },
            e => os(io::Error::from(e)),
        }
    }

    /// The `indexes` directory, held by descriptor, for writing. Reads go through `paths.rs`.
    pub struct Dir(OwnedFd);
    impl Dir {
        /// Opens it, creating it at `0750` whatever the umask.
        pub fn create(root: &Path) -> Result<Self, Error> {
            let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            let base = std::fs::canonicalize(root).map_err(os)?;
            let base = rustix::fs::open(&base, flags, Mode::empty()).map_err(errno)?;
            match mkdirat(&base, DIR, dir_mode()) {
                Ok(()) => {
                    chmodat(&base, DIR, dir_mode(), AtFlags::empty()).map_err(errno)?;
                    fsync(&base).map_err(errno)?;
                }
                Err(Errno::EXIST) => {}
                Err(e) => return Err(errno(e)),
            }
            // Containment names the refusal (a symlink, a non-directory) before we open it.
            indexes(root)?.ok_or_else(|| fail(IoKind::NotFound))?;
            openat(&base, DIR, flags, Mode::empty())
                .map(Self)
                .map_err(errno)
        }
        /// A new temporary file at `0640`, open for reading and writing.
        pub fn temp(&self) -> Result<(String, File), Error> {
            let mode = Mode::from_raw_mode(0o640);
            let flags =
                OFlags::RDWR | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            loop {
                let name = temp_name();
                match openat(&self.0, &name, flags, mode) {
                    Ok(fd) => {
                        fchmod(&fd, mode).map_err(errno)?;
                        return Ok((name, File::from(fd)));
                    }
                    // Left by an earlier process with this id.
                    Err(Errno::EXIST) => {}
                    Err(e) => return Err(errno(e)),
                }
            }
        }
        pub fn remove(&self, name: &str) {
            // Best effort: what stays is an orphan.
            let _ = unlinkat(&self.0, name, AtFlags::empty());
        }
        pub fn rename(&self, from: &str, to: &str) -> Result<(), Error> {
            renameat(&self.0, from, &self.0, to).map_err(errno)
        }
        pub fn sync(&self) -> Result<(), Error> {
            fsync(&self.0).map_err(errno)
        }
    }
}

#[cfg(not(unix))]
mod disk {
    use super::{Error, File, Path};

    /// Fails closed: without descriptor-relative opens there is no containment to offer.
    pub struct Dir;
    impl Dir {
        pub fn create(_root: &Path) -> Result<Self, Error> {
            Err(Error::EngineUnavailable)
        }
        pub fn temp(&self) -> Result<(String, File), Error> {
            Err(Error::EngineUnavailable)
        }
        pub fn remove(&self, _name: &str) {}
        pub fn rename(&self, _from: &str, _to: &str) -> Result<(), Error> {
            Err(Error::EngineUnavailable)
        }
        pub fn sync(&self) -> Result<(), Error> {
            Err(Error::EngineUnavailable)
        }
    }
}

#[cfg(test)]
mod tests {
    /// A footer grows with the number of row groups: a smaller ceiling refuses a large index.
    #[test]
    fn an_index_footer_may_be_64_mib() {
        assert_eq!(super::MAX_FOOTER, 64 << 20);
    }
}
