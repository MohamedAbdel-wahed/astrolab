//! The compaction manifest: the single commit point for compacted data.
//!
//! `<storage.root>/checkpoints/compact.json` lists every committed Parquet part and, per raw file,
//! how far it has been consumed. Readers use **only** the listed parts plus the raw bytes after
//! each consumed offset. A compactor that dies after writing a part and before committing leaves
//! an orphan nobody reads, so nothing is ever counted twice.
//!
//! # Stored form
//!
//! ```json
//! {"version":1,
//!  "parts":[{"dt":"2026-12-04","name":"<name>.parquet","writer_id":"web-1","rows":10,
//!            "skipped_lines":0,"oversize_lines":0}],
//!  "raw":[{"writer_id":"web-1","dt":"2026-12-04","offset":812,"sha256":"<64 hex>",
//!          "edges_sha256":"<64 hex>"}],
//!  "first_seen":{"name":"first_seen-<hex>.parquet","rows":10},
//!  "deletions":2,"deleted":[{"writer_id":"web-1","dt":"2025-01-01"}],"pruned_before":"2025-01-01"}
//! ```
//!
//! A part's `name` is a single file name inside `events/parquet/dt=<dt>/`; `(dt, name)` is unique.
//! `writer_id` is the writer whose raw lines it holds, `skipped_lines` counts the malformed lines
//! consumed into it, `oversize_lines` (at most `skipped_lines`) those among them that exceeded
//! `max_record_bytes`, and `rows` may be 0 (a part made only of such lines).
//!
//! **The order of `parts` is the commit order and readers rely on it**: within one `(dt,
//! writer_id)` they read the parts in this order, then the raw tail, which is the order the lines
//! were written in. A compactor appends and never reorders.
//! `first_seen` is `null` or names the index in `indexes/` that covers exactly what the parts
//! consumed (see [`crate::compact::first_seen`]); it is committed in the same rename as they are.
//!
//! The last three are written by [prune](super::prune) and absent until it has deleted something.
//! `deletions` goes up in every commit that precedes a deletion, so a query can tell that what it
//! planned may be gone. `deleted` names the raw files the latest prune was removing: each was
//! consumed to its end, so finding one gone is finding nothing left to read. `pruned_before` is
//! the newest day whose parts have been removed.
//!
//! A raw entry stands for `events/raw/dt=<dt>/events-<writer_id>.ndjson`; `(writer_id, dt)` is
//! unique, `offset` is just after a newline, and `sha256` covers the bytes `[0, offset)`.
//!
//! # Two fingerprints
//!
//! `sha256` is what the compactor verifies ([`RawScan`], [`Manifest::resume_offset`]); it costs a
//! read of everything consumed. `edges_sha256` is what a reader verifies
//! ([`Manifest::resume_offset_edges`]); it costs at most 128 KiB. It is the SHA-256 of these bytes,
//! concatenated, where `E` is 65536 and `a = min(E, offset)`:
//!
//! 1. `offset` as 8 bytes, big-endian;
//! 2. the file's bytes `[0, a)`;
//! 3. the file's bytes `[max(a, offset - E), offset)`.
//!
//! So up to 128 KiB it covers the whole consumed range, each byte once. Beyond that a change in the
//! middle is **not** seen by it. That is enough for readers because every stored line carries its
//! `writer_id` and a never-repeated `ingest_seq`, so a rotated or rewritten log does not reproduce
//! both edges.
//!
//! # Rotation
//!
//! A raw file whose consumed prefix no longer has that fingerprint (rotation, `copytruncate`) is a
//! new file, read from offset 0. Parts already committed stay.
//!
//! # Commit
//!
//! Temp file, `fsync`, rename over the manifest, directory `fsync`; mode `0640`. A reader sees
//! the old manifest or the new one, never a mixture. An error from [`Compaction::commit`] does not
//! say which of the two is now visible (the rename may have happened): load it again.
//!
//! One compactor at a time holds [`Compaction`], an advisory lock on
//! `checkpoints/compact.lock`. Readers take no lock.
//!
//! A manifest that cannot be read or does not validate is an error. Only an absent one is empty.
use crate::{
    Error,
    error::{IoKind, PathRefusal},
    ingest::WriterId,
    paths::SourceDir,
    spec::Ident,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeSet, VecDeque},
    fmt,
    io::{self, Read, Seek, SeekFrom},
    path::Path,
};

/// The largest manifest that is read or written.
pub const MAX_MANIFEST_BYTES: u64 = 64 * 1024 * 1024;
const VERSION: u64 = 1;
/// The bytes of each end of a consumed range that `edges_sha256` covers.
const EDGE: usize = 64 * 1024;
const DIR: &str = "checkpoints";
const FILE: &str = "compact.json";
/// Reads that lose a race with a committing compactor are repeated this many times.
const LOAD_ATTEMPTS: u32 = 16;

/// Why the manifest could not be read, locked or committed. No path, data or OS message is kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManifestError {
    /// Another compactor holds the lock.
    Locked,
    /// The stored manifest is not a valid manifest.
    Corrupt,
    /// The stored manifest is of a version this build does not know.
    VersionUnsupported,
    /// The manifest exceeds [`MAX_MANIFEST_BYTES`].
    TooLarge,
    /// The manifest offered to [`Compaction::commit`] does not validate; nothing was written.
    Invalid,
    /// A checkpoint offset is not just after a newline inside the file.
    NotLineBoundary,
    /// Path containment refused a file or directory.
    Refused(PathRefusal),
    /// A filesystem operation failed.
    Io(IoKind),
}
impl ManifestError {
    /// The stable machine-readable code.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Locked => "compaction_locked",
            Self::Corrupt => "manifest_corrupt",
            Self::VersionUnsupported => "manifest_version_unsupported",
            Self::TooLarge => "manifest_too_large",
            Self::Invalid => "manifest_invalid",
            Self::NotLineBoundary => "offset_not_line_boundary",
            Self::Refused(_) => "path_refused",
            Self::Io(_) => "io_error",
        }
    }
}
impl fmt::Display for ManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Locked => "another compaction is running",
            Self::Corrupt => "compaction manifest is corrupt",
            Self::VersionUnsupported => "compaction manifest version is unsupported",
            Self::TooLarge => "compaction manifest is too large",
            Self::Invalid => "refused to commit an invalid compaction manifest",
            Self::NotLineBoundary => "checkpoint offset is not at a line boundary",
            Self::Refused(_) => "compaction path refused",
            Self::Io(_) => "compaction IO failure",
        })
    }
}
impl std::error::Error for ManifestError {}
impl From<io::Error> for ManifestError {
    fn from(e: io::Error) -> Self {
        Self::Io(e.kind().into())
    }
}
impl From<Error> for ManifestError {
    fn from(e: Error) -> Self {
        match e {
            Error::PathRefused { reason, .. } => Self::Refused(reason),
            Error::IoError { kind, .. } => Self::Io(kind),
            _ => Self::Io(IoKind::Other),
        }
    }
}

/// One committed Parquet part. Their order in [`Manifest::parts`] is the commit order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Part {
    /// The partition date, `YYYY-MM-DD`.
    pub dt: String,
    /// File name inside that partition: `[A-Za-z0-9._-]`, ending `.parquet`, not starting `.`.
    pub name: String,
    /// The writer whose raw lines the part holds.
    pub writer_id: String,
    /// Rows in the part; may be 0.
    pub rows: u64,
    /// Malformed raw lines consumed into the part.
    pub skipped_lines: u64,
    /// Those of [`Part::skipped_lines`] that exceeded `max_record_bytes`, so that the query
    /// warning counting them survives compaction. Never more than `skipped_lines`.
    pub oversize_lines: u64,
}

/// The committed first-seen index.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FirstSeen {
    /// File name inside `indexes/`, held to the same rule as [`Part::name`].
    pub name: String,
    /// Keys in the index.
    pub rows: u64,
}

/// `null` or an entry, but never absent.
fn present<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<FirstSeen>, D::Error> {
    Option::deserialize(d)
}

/// How far one raw file has been consumed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawCheckpoint {
    /// The writer whose file this is.
    pub writer_id: String,
    /// The partition date, `YYYY-MM-DD`.
    pub dt: String,
    /// Bytes consumed, always just after a newline.
    pub offset: u64,
    /// Lowercase hex SHA-256 of the consumed bytes.
    pub sha256: String,
    /// The reader's cheap fingerprint of the consumed bytes; see the module docs.
    pub edges_sha256: String,
}
impl RawCheckpoint {
    /// Fingerprints the first `offset` bytes of `raw`, which must end with a newline.
    pub fn compute<R: Read + Seek>(
        writer_id: &str,
        dt: &str,
        raw: &mut R,
        offset: u64,
    ) -> Result<Self, ManifestError> {
        let mut scan = RawScan::open(writer_id, dt, None, raw)?;
        if scan.advance(offset)? {
            scan.checkpoint()
        } else {
            Err(ManifestError::NotLineBoundary)
        }
    }
    /// The full check: whether `raw` still begins with the consumed bytes. Reads all of them.
    pub fn matches<R: Read + Seek>(&self, raw: &mut R) -> Result<bool, ManifestError> {
        Ok(!RawScan::open(&self.writer_id, &self.dt, Some(self), raw)?.restarted)
    }
    /// The reader's check, from `edges_sha256` alone: reads at most 128 KiB and does not see a
    /// change in the middle of a longer range.
    pub fn matches_edges<R: Read + Seek>(&self, raw: &mut R) -> Result<bool, ManifestError> {
        Ok(read_edges(raw, self.offset)?.is_some_and(|edges| edges == self.edges_sha256))
    }
    fn is_valid(&self) -> bool {
        WriterId::new(&self.writer_id).is_ok()
            && valid_dt(&self.dt)
            && self.offset > 0
            && valid_sha256(&self.sha256)
            && valid_sha256(&self.edges_sha256)
    }
}

fn valid_sha256(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn hex(hash: Sha256) -> String {
    hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// The edge digest of `offset` consumed bytes, given the two ranges the module docs name.
fn edges_digest(offset: u64, first: &[u8], last: [&[u8]; 2]) -> String {
    let mut hash = Sha256::new();
    hash.update(offset.to_be_bytes());
    hash.update(first);
    for bytes in last {
        hash.update(bytes);
    }
    hex(hash)
}

/// The edge digest read from a file, or `None` if it is shorter than `offset`.
fn read_edges<R: Read + Seek>(raw: &mut R, offset: u64) -> io::Result<Option<String>> {
    fn range<R: Read + Seek>(raw: &mut R, from: u64, to: u64) -> io::Result<Option<Vec<u8>>> {
        let mut bytes = Vec::new();
        raw.seek(SeekFrom::Start(from))?;
        raw.take(to - from).read_to_end(&mut bytes)?;
        Ok((bytes.len() as u64 == to - from).then_some(bytes))
    }
    let a = offset.min(EDGE as u64);
    let b = a.max(offset.saturating_sub(EDGE as u64));
    let Some(first) = range(raw, 0, a)? else {
        return Ok(None);
    };
    let Some(last) = range(raw, b, offset)? else {
        return Ok(None);
    };
    Ok(Some(edges_digest(offset, &first, [&last, &[]])))
}

/// What both fingerprints need of the bytes consumed so far.
#[derive(Debug, Default)]
struct Consumed {
    len: u64,
    hash: Sha256,
    /// The first [`EDGE`] bytes.
    head: Vec<u8>,
    /// The last [`EDGE`] bytes.
    tail: VecDeque<u8>,
}
impl Consumed {
    fn push(&mut self, bytes: &[u8]) {
        self.hash.update(bytes);
        self.len += bytes.len() as u64;
        let room = EDGE - self.head.len();
        self.head.extend_from_slice(&bytes[..room.min(bytes.len())]);
        let keep = &bytes[bytes.len().saturating_sub(EDGE)..];
        let excess = (self.tail.len() + keep.len()).saturating_sub(EDGE);
        self.tail.drain(..excess);
        self.tail.extend(keep);
    }
    fn sha256(&self) -> String {
        hex(self.hash.clone())
    }
    fn edges(&self) -> String {
        let after_head = self.len - self.head.len() as u64;
        // At most `tail.len()`, which is `min(len, EDGE)`.
        let skip = self.tail.len() - after_head.min(EDGE as u64) as usize;
        let (x, y) = self.tail.as_slices();
        let last = [&x[skip.min(x.len())..], &y[skip.saturating_sub(x.len())..]];
        edges_digest(self.len, &self.head, last)
    }
}

fn valid_dt(dt: &str) -> bool {
    dt.len() == 10
        && dt.bytes().enumerate().all(|(i, b)| match i {
            4 | 7 => b == b'-',
            _ => b.is_ascii_digit(),
        })
        && chrono::NaiveDate::parse_from_str(dt, "%Y-%m-%d").is_ok()
}

fn valid_part_name(name: &str) -> bool {
    name.len() <= 255
        && !name.starts_with('.')
        && name.ends_with(".parquet")
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// One pass over one open raw file: verifies what was committed, then hands out the bytes after it
/// while continuing the same hash, so that what is fingerprinted is exactly what was parsed.
///
/// Ask for a window with [`fill`](Self::fill), parse whole lines out of it, then
/// [`consume`](Self::consume) exactly the bytes parsed and take the [`checkpoint`](Self::checkpoint).
/// Bytes not consumed are offered again by the next `fill`. A line longer than the window may be
/// consumed in pieces; a checkpoint can only be taken just after a newline.
#[derive(Debug)]
pub struct RawScan<R> {
    raw: R,
    writer_id: String,
    dt: String,
    consumed: Consumed,
    /// Bytes read; those before `start` are already consumed.
    buffer: Vec<u8>,
    start: usize,
    restarted: bool,
}
impl<R: Read + Seek> RawScan<R> {
    /// Verifies `previous` (the manifest's checkpoint for this raw file, if it has one) against the
    /// whole prefix of `raw` and positions after it. If the file no longer begins with those bytes,
    /// the scan starts at offset 0 instead and [`restarted`](Self::restarted) is true.
    pub fn open(
        writer_id: &str,
        dt: &str,
        previous: Option<&RawCheckpoint>,
        raw: R,
    ) -> Result<Self, ManifestError> {
        let mut scan = Self {
            raw,
            writer_id: writer_id.to_owned(),
            dt: dt.to_owned(),
            consumed: Consumed::default(),
            buffer: Vec::new(),
            start: 0,
            restarted: false,
        };
        scan.raw.seek(SeekFrom::Start(0))?;
        if let Some(previous) = previous
            && !(scan.advance(previous.offset)? && scan.consumed.sha256() == previous.sha256)
        {
            scan.raw.seek(SeekFrom::Start(0))?;
            scan.consumed = Consumed::default();
            scan.buffer.clear();
            scan.start = 0;
            scan.restarted = true;
        }
        Ok(scan)
    }
    /// Bytes consumed, counted from the start of the file. Right after `open` this is where new
    /// input begins.
    pub fn position(&self) -> u64 {
        self.consumed.len
    }
    /// Whether the previous checkpoint did not match, so that the file is being read from 0.
    pub fn restarted(&self) -> bool {
        self.restarted
    }
    /// The unconsumed bytes from [`position`](Self::position), reading until there are at least
    /// `want` of them or the file ends. Empty only at the end of the file (or for `want == 0`).
    pub fn fill(&mut self, want: usize) -> Result<&[u8], ManifestError> {
        // Move the remainder down only once it is the smaller part, so small steps stay linear.
        if self.start >= self.buffer.len() - self.start {
            self.buffer.drain(..self.start);
            self.start = 0;
        }
        let more = want.saturating_sub(self.buffer.len() - self.start);
        if more > 0 {
            (&mut self.raw)
                .take(more as u64)
                .read_to_end(&mut self.buffer)?;
        }
        Ok(&self.buffer[self.start..])
    }
    /// Takes the first `len` bytes of the window into the fingerprints (at most what is buffered).
    pub fn consume(&mut self, len: usize) {
        let end = self.start + len.min(self.buffer.len() - self.start);
        self.consumed.push(&self.buffer[self.start..end]);
        self.start = end;
    }
    /// The checkpoint for everything consumed. [`ManifestError::NotLineBoundary`] unless the last
    /// consumed byte is a newline.
    pub fn checkpoint(&self) -> Result<RawCheckpoint, ManifestError> {
        if self.consumed.tail.back() != Some(&b'\n') {
            return Err(ManifestError::NotLineBoundary);
        }
        Ok(RawCheckpoint {
            writer_id: self.writer_id.clone(),
            dt: self.dt.clone(),
            offset: self.consumed.len,
            sha256: self.consumed.sha256(),
            edges_sha256: self.consumed.edges(),
        })
    }
    /// Consumes up to `offset`; false if the file ends first.
    fn advance(&mut self, offset: u64) -> Result<bool, ManifestError> {
        while self.consumed.len < offset {
            let step = (offset - self.consumed.len).min(EDGE as u64) as usize;
            let got = self.fill(step)?.len().min(step);
            if got == 0 {
                return Ok(false);
            }
            self.consume(got);
        }
        Ok(true)
    }
}

/// A raw file, by the pair its name and directory are made of.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawId {
    /// The writer whose file this is.
    pub writer_id: String,
    /// The partition date, `YYYY-MM-DD`.
    pub dt: String,
}

fn zero(n: &u64) -> bool {
    *n == 0
}

/// The committed state. [`Manifest::default`] is the empty one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    version: u64,
    /// Every committed part.
    pub parts: Vec<Part>,
    /// One checkpoint per consumed raw file.
    pub raw: Vec<RawCheckpoint>,
    /// The first-seen index, if anything has been indexed.
    #[serde(deserialize_with = "present")]
    pub first_seen: Option<FirstSeen>,
    /// How many commits have preceded a deletion.
    #[serde(default, skip_serializing_if = "zero")]
    pub deletions: u64,
    /// The raw files the latest prune was removing.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deleted: Vec<RawId>,
    /// The newest day whose parts have been pruned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pruned_before: Option<String>,
}
impl Default for Manifest {
    fn default() -> Self {
        Self {
            version: VERSION,
            parts: Vec::new(),
            raw: Vec::new(),
            first_seen: None,
            deletions: 0,
            deleted: Vec::new(),
            pruned_before: None,
        }
    }
}
impl Manifest {
    /// The checkpoint of one raw file.
    pub fn checkpoint(&self, writer_id: &str, dt: &str) -> Option<&RawCheckpoint> {
        self.raw
            .iter()
            .find(|c| c.writer_id == writer_id && c.dt == dt)
    }
    /// Whether the latest prune was removing this raw file.
    pub fn was_deleted(&self, writer_id: &str, dt: &str) -> bool {
        self.deleted
            .iter()
            .any(|d| d.writer_id == writer_id && d.dt == dt)
    }
    /// Adds a checkpoint, replacing any for the same raw file.
    pub fn set_raw(&mut self, checkpoint: RawCheckpoint) {
        // The file exists again.
        self.deleted
            .retain(|d| d.writer_id != checkpoint.writer_id || d.dt != checkpoint.dt);
        self.raw
            .retain(|c| c.writer_id != checkpoint.writer_id || c.dt != checkpoint.dt);
        self.raw.push(checkpoint);
    }
    /// Where to start reading a raw file: the consumed offset if the file still begins with the
    /// consumed bytes, otherwise 0. This is the full check, over everything consumed; readers use
    /// [`Manifest::resume_offset_edges`].
    pub fn resume_offset<R: Read + Seek>(
        &self,
        writer_id: &str,
        dt: &str,
        raw: &mut R,
    ) -> Result<u64, ManifestError> {
        match self.checkpoint(writer_id, dt) {
            Some(c) if c.matches(raw)? => Ok(c.offset),
            _ => Ok(0),
        }
    }

    /// As [`Manifest::resume_offset`], for readers: checks only `edges_sha256`, reading at most
    /// 128 KiB.
    pub fn resume_offset_edges<R: Read + Seek>(
        &self,
        writer_id: &str,
        dt: &str,
        raw: &mut R,
    ) -> Result<u64, ManifestError> {
        match self.checkpoint(writer_id, dt) {
            Some(c) if c.matches_edges(raw)? => Ok(c.offset),
            _ => Ok(0),
        }
    }

    /// Reads the committed manifest under `root`. Takes no lock; an absent manifest is empty.
    pub fn load(root: &Path) -> Result<Self, ManifestError> {
        Self::load_with_hook(root, &mut || {})
    }
    /// Test seam: runs `between` after containment has identified the file and before it opens it.
    #[doc(hidden)]
    pub fn load_with_hook(root: &Path, between: &mut dyn FnMut()) -> Result<Self, ManifestError> {
        let mut attempt = 1;
        loop {
            // A commit renames a new file over the old one, which containment rightly reports as
            // a changed identity. Look again.
            match read(root, between) {
                Err(ManifestError::Refused(PathRefusal::IdentityChanged))
                    if attempt < LOAD_ATTEMPTS =>
                {
                    attempt += 1;
                }
                other => return other,
            }
        }
    }

    fn is_valid(&self) -> bool {
        let mut parts = BTreeSet::new();
        let mut raw = BTreeSet::new();
        self.version == VERSION
            && self
                .first_seen
                .as_ref()
                .is_none_or(|i| valid_part_name(&i.name))
            && self.parts.iter().all(|p| {
                valid_dt(&p.dt)
                    && valid_part_name(&p.name)
                    && WriterId::new(&p.writer_id).is_ok()
                    && p.oversize_lines <= p.skipped_lines
                    && parts.insert((&p.dt, &p.name))
            })
            && self
                .raw
                .iter()
                .all(|c| c.is_valid() && raw.insert((&c.writer_id, &c.dt)))
            && self
                .deleted
                .iter()
                .all(|d| valid_dt(&d.dt) && WriterId::new(&d.writer_id).is_ok())
            && self.pruned_before.as_deref().is_none_or(valid_dt)
    }

    fn parse(bytes: &[u8]) -> Result<Self, ManifestError> {
        #[derive(Deserialize)]
        struct Version {
            version: u64,
        }
        // The version first, so that a newer format is not reported as damage.
        let probe: Version = serde_json::from_slice(bytes).map_err(|_| ManifestError::Corrupt)?;
        if probe.version != VERSION {
            return Err(ManifestError::VersionUnsupported);
        }
        let manifest: Self = serde_json::from_slice(bytes).map_err(|_| ManifestError::Corrupt)?;
        if manifest.is_valid() {
            Ok(manifest)
        } else {
            Err(ManifestError::Corrupt)
        }
    }
}

/// The storage root as a contained directory.
fn contained(root: &Path) -> Result<SourceDir, Error> {
    SourceDir::open_dir(Ident::new("events")?, root, "*")
}

fn read(root: &Path, between: &mut dyn FnMut()) -> Result<Manifest, ManifestError> {
    let opened = contained(root)
        .and_then(|dir| dir.child(DIR, "*"))
        .and_then(|dir| dir.open_file_with_hook(FILE, between));
    let file = match opened {
        Ok(file) => file.into_file(),
        Err(Error::IoError {
            kind: IoKind::NotFound,
            ..
        }) => return Ok(Manifest::default()),
        Err(e) => return Err(e.into()),
    };
    let mut bytes = Vec::new();
    file.take(MAX_MANIFEST_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_MANIFEST_BYTES {
        return Err(ManifestError::TooLarge);
    }
    Manifest::parse(&bytes)
}

/// A step of [`Compaction::commit`], in order. Named so tests can fail before any of them.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    CreateTemp,
    WriteTemp,
    SyncTemp,
    Rename,
    SyncDir,
}

/// The exclusive right to compact, held until dropped.
#[derive(Debug)]
pub struct Compaction {
    #[cfg(unix)]
    held: imp::Held,
    root: std::path::PathBuf,
}
impl Compaction {
    /// Takes the compaction lock under `root`, creating `checkpoints/` if needed. Does not wait:
    /// a second compactor gets [`ManifestError::Locked`].
    pub fn begin(root: &Path) -> Result<Self, ManifestError> {
        #[cfg(unix)]
        {
            Ok(Self {
                held: imp::Held::lock(root)?,
                root: root.to_owned(),
            })
        }
        #[cfg(not(unix))]
        {
            let _ = root;
            Err(ManifestError::Refused(PathRefusal::PlatformUnsupported))
        }
    }
    /// As [`Compaction::begin`], but creates nothing: `None` where no compaction has ever run,
    /// and so there is no lock to take.
    pub(crate) fn peek(root: &Path) -> Result<Option<Self>, ManifestError> {
        #[cfg(unix)]
        {
            Ok(imp::Held::peek(root)?.map(|held| Self {
                held,
                root: root.to_owned(),
            }))
        }
        #[cfg(not(unix))]
        {
            let _ = root;
            Err(ManifestError::Refused(PathRefusal::PlatformUnsupported))
        }
    }
    /// Reads the committed manifest.
    pub fn load(&self) -> Result<Manifest, ManifestError> {
        Manifest::load(&self.root)
    }
    /// Atomically replaces the manifest.
    pub fn commit(&self, manifest: &Manifest) -> Result<(), ManifestError> {
        self.commit_with_hook(manifest, &mut |_| Ok(()))
    }
    /// Test seam: `before` runs ahead of each step and its error abandons the commit there,
    /// leaving on disk what a crash at that point would leave.
    #[doc(hidden)]
    pub fn commit_with_hook(
        &self,
        manifest: &Manifest,
        before: &mut dyn FnMut(Step) -> io::Result<()>,
    ) -> Result<(), ManifestError> {
        if !manifest.is_valid() {
            return Err(ManifestError::Invalid);
        }
        let bytes = serde_json::to_vec(manifest).map_err(|_| ManifestError::Invalid)?;
        if bytes.len() as u64 > MAX_MANIFEST_BYTES {
            return Err(ManifestError::TooLarge);
        }
        #[cfg(unix)]
        {
            self.held.replace(&bytes, before)
        }
        #[cfg(not(unix))]
        {
            let _ = before;
            Err(ManifestError::Refused(PathRefusal::PlatformUnsupported))
        }
    }
}

#[cfg(unix)]
mod imp {
    use super::{DIR, FILE, ManifestError, Step, contained, io};
    use crate::error::PathRefusal;
    use rustix::{
        fs::{AtFlags, Mode, OFlags, chmodat, fchmod, fsync, mkdirat, openat, renameat, unlinkat},
        io::Errno,
    };
    use std::{
        fs::File,
        io::Write,
        os::{
            fd::OwnedFd,
            unix::fs::{DirBuilderExt, PermissionsExt},
        },
        path::Path,
    };

    const TEMP: &str = "compact.json.tmp";
    const LOCK: &str = "compact.lock";

    fn file_mode() -> Mode {
        Mode::from_raw_mode(0o640)
    }
    fn dir_mode() -> Mode {
        Mode::from_raw_mode(0o750)
    }
    fn os(e: Errno) -> ManifestError {
        match e {
            Errno::LOOP => ManifestError::Refused(PathRefusal::Symlink),
            e => io::Error::from(e).into(),
        }
    }

    /// The `checkpoints` directory, held by descriptor, and the lock inside it.
    #[derive(Debug)]
    pub struct Held {
        dir: OwnedFd,
        _lock: File,
    }
    impl Held {
        pub fn lock(root: &Path) -> Result<Self, ManifestError> {
            create_root(root)?;
            let checked = contained(root)?;
            let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            let base = std::fs::canonicalize(root)?;
            let base = rustix::fs::open(&base, flags, Mode::empty()).map_err(os)?;
            match mkdirat(&base, DIR, dir_mode()) {
                Ok(()) => {
                    // The umask may have removed bits.
                    chmodat(&base, DIR, dir_mode(), AtFlags::empty()).map_err(os)?;
                    fsync(&base).map_err(os)?;
                }
                Err(Errno::EXIST) => {}
                Err(e) => return Err(os(e)),
            }
            // Containment names the refusal (a symlink, a non-directory) before we open it.
            checked.child(DIR, "*")?;
            let dir = openat(&base, DIR, flags, Mode::empty()).map_err(os)?;
            let lock = open_lock(&dir)?;
            Self::take(dir, lock)
        }

        pub fn peek(root: &Path) -> Result<Option<Self>, ManifestError> {
            let checked = contained(root)?;
            match checked.child(DIR, "*") {
                Ok(_) => {}
                Err(crate::Error::IoError {
                    kind: crate::error::IoKind::NotFound,
                    ..
                }) => return Ok(None),
                Err(e) => return Err(e.into()),
            }
            let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            let base = std::fs::canonicalize(root)?;
            let base = rustix::fs::open(&base, flags, Mode::empty()).map_err(os)?;
            let dir = openat(&base, DIR, flags, Mode::empty()).map_err(os)?;
            // NONBLOCK: a FIFO planted here cannot hang the open.
            let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
            match openat(&dir, LOCK, flags, Mode::empty()) {
                Ok(fd) => Self::take(dir, File::from(fd)).map(Some),
                Err(Errno::NOENT) => Ok(None),
                Err(e) => Err(os(e)),
            }
        }

        fn take(dir: OwnedFd, lock: File) -> Result<Self, ManifestError> {
            match lock.try_lock() {
                Ok(()) => Ok(Self { dir, _lock: lock }),
                Err(std::fs::TryLockError::WouldBlock) => Err(ManifestError::Locked),
                Err(std::fs::TryLockError::Error(e)) => Err(e.into()),
            }
        }

        pub fn replace(
            &self,
            bytes: &[u8],
            before: &mut dyn FnMut(Step) -> io::Result<()>,
        ) -> Result<(), ManifestError> {
            before(Step::CreateTemp)?;
            // Left by a crash, or planted: removed, never written through. The lock makes the
            // fixed name ours.
            match unlinkat(&self.dir, TEMP, AtFlags::empty()) {
                Ok(()) | Err(Errno::NOENT) => {}
                Err(e) => return Err(os(e)),
            }
            let flags =
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            let mut temp = File::from(openat(&self.dir, TEMP, flags, file_mode()).map_err(os)?);
            fchmod(&temp, file_mode()).map_err(os)?;
            before(Step::WriteTemp)?;
            temp.write_all(bytes)?;
            before(Step::SyncTemp)?;
            temp.sync_all()?;
            before(Step::Rename)?;
            renameat(&self.dir, TEMP, &self.dir, FILE).map_err(os)?;
            before(Step::SyncDir)?;
            fsync(&self.dir).map_err(os)
        }
    }

    /// Creates the storage root (and parents) at `0750` if it is absent.
    fn create_root(path: &Path) -> io::Result<()> {
        if path.is_dir() {
            return Ok(());
        }
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            create_root(parent)?;
        }
        match std::fs::DirBuilder::new().mode(0o750).create(path) {
            Ok(()) => std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o750)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
            Err(e) => Err(e),
        }
    }

    fn open_lock(dir: &OwnedFd) -> Result<File, ManifestError> {
        // NONBLOCK: a FIFO planted here cannot hang the open.
        let flags = OFlags::RDWR | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let file = match openat(
            dir,
            LOCK,
            flags | OFlags::CREATE | OFlags::EXCL,
            file_mode(),
        ) {
            Ok(fd) => {
                fchmod(&fd, file_mode()).map_err(os)?;
                fd
            }
            Err(Errno::EXIST) => openat(dir, LOCK, flags, Mode::empty()).map_err(os)?,
            Err(e) => return Err(os(e)),
        };
        let file = File::from(file);
        if file.metadata()?.is_file() {
            Ok(file)
        } else {
            Err(ManifestError::Refused(PathRefusal::NotRegularFile))
        }
    }
}

/// What is held open cannot be seen from outside the crate: `peek` is for a dry-run prune.
#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use rustix::fs::OFlags;
    use std::fs;

    /// The open flags of every descriptor on something below `root`, with whether it is a
    /// directory.
    fn held(root: &Path) -> Vec<(bool, u32)> {
        fs::read_dir("/proc/self/fd")
            .unwrap()
            .filter_map(|entry| {
                let entry = entry.ok()?;
                let target = fs::read_link(entry.path()).ok()?;
                target.starts_with(root.join(DIR)).then_some(())?;
                let info = Path::new("/proc/self/fdinfo").join(entry.file_name());
                let info = fs::read_to_string(info).ok()?;
                let flags = info.lines().find_map(|l| l.strip_prefix("flags:"))?;
                let flags = u32::from_str_radix(flags.trim(), 8).ok()?;
                Some((target == root.join(DIR), flags))
            })
            .collect()
    }

    fn check(root: &Path, descriptors: usize) {
        let held = held(root);
        assert_eq!(held.len(), descriptors, "{held:?}");
        for (directory, flags) in held {
            let wanted = OFlags::NOFOLLOW | OFlags::CLOEXEC;
            let wanted = match directory {
                true => wanted | OFlags::DIRECTORY,
                false => wanted,
            };
            assert_eq!(flags & wanted.bits(), wanted.bits(), "{flags:o}");
        }
    }

    #[test]
    fn nothing_held_is_inherited_or_follows_a_symlink() {
        let root = std::env::temp_dir().join(format!("astrolab-held-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let root = fs::canonicalize(&root).unwrap();
        let nonblock = |root: &Path| {
            let lock = held(root).into_iter().find(|(directory, _)| !directory);
            lock.unwrap().1 & OFlags::NONBLOCK.bits()
        };

        let lock = Compaction::begin(&root).unwrap();
        check(&root, 2);
        assert_ne!(nonblock(&root), 0);
        lock.held
            .replace(b"{}", &mut |step| {
                if step == Step::WriteTemp {
                    // The directory, the lock and the temp file.
                    check(&root, 3);
                }
                Ok(())
            })
            .unwrap();
        drop(lock);

        let peeked = Compaction::peek(&root).unwrap().unwrap();
        check(&root, 2);
        assert_ne!(nonblock(&root), 0);
        drop(peeked);
        fs::remove_dir_all(&root).unwrap();
    }
}
