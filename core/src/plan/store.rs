//! What an events store holds besides its raw files: the compaction manifest and its parts.
//!
//! # One query, one snapshot: why no line is counted twice or lost
//!
//! A query loads the manifest **once** and reads exactly what that copy says: for every
//! `(dt, writer_id)` the parts it lists, in its order, then the raw file from the offset it records.
//! The parts hold the bytes before that offset and the tail holds the bytes from it, so the two
//! never overlap and nothing lies between them.
//!
//! A compaction may commit while the query runs. It only adds parts and moves offsets forward in a
//! *new* manifest; it never changes or deletes a listed part and never touches a raw file. The
//! query keeps its own copy, so it does not read the new parts and it reads their lines from the raw
//! file, once.
//!
//! The raw files are listed **before** the manifest is loaded. A raw file that is gone at listing
//! time was removed only after the commit that consumed it, so the manifest loaded afterwards lists
//! its parts. A file that is listed and then disappears is an error when it is opened, never a
//! shorter answer.
//!
//! A raw file whose consumed range no longer matches the manifest's fingerprint (rotation,
//! `copytruncate`) is a new file and is read from the start; the parts taken from the old one stay.
//!
//! # What is decided when
//!
//! Whether a line is malformed or longer than `max_record_bytes` is decided once, by the
//! compactor, under the limit configured then. Everything else, the money policy included, is
//! applied when a part is read, exactly as to a raw line.
use crate::{
    Error,
    compact::{
        first_seen::Index,
        manifest::{Manifest, Part},
        parquet,
    },
    error::IoKind,
    limits::runtime::Budget,
    parsers::ndjson::EventRecord,
    paths::SourceDir,
    spec::Ident,
};
use serde_json::{Map, Value};
use std::{
    io::Read,
    path::{Path, PathBuf},
    sync::Mutex,
};

/// The bound a part is written under, so that a damaged row count cannot inflate a reservation.
pub(super) const MAX_PART_ROWS: u64 = 65_536;

/// Loads of the manifest repeated because a compaction replaced the index it named.
const INDEX_ATTEMPTS: u32 = 16;

/// The committed state one query reads.
pub(super) struct Store {
    root: PathBuf,
    pub manifest: Manifest,
    /// The manifest's first-seen index, opened if the query can use it.
    pub index: Option<Mutex<Index>>,
    /// Whether the query can use an index at all.
    pub indexed: bool,
}

impl Store {
    /// With `indexed`, also opens the index the manifest names. It is opened now and held,
    /// because a compaction removes the index it replaces.
    pub fn load(root: &Path, indexed: bool) -> Result<Self, Error> {
        let mut manifest = Manifest::load(root)?;
        let mut attempt = 1;
        let index = loop {
            let Some(entry) = manifest.first_seen.as_ref().filter(|_| indexed) else {
                break None;
            };
            match Index::open(root, entry) {
                Ok(index) => break Some(Mutex::new(index)),
                Err(error) => {
                    // Replaced since the manifest was read: take the new snapshot whole.
                    let newer = Manifest::load(root)?;
                    if newer.first_seen == manifest.first_seen || attempt == INDEX_ATTEMPTS {
                        return Err(error);
                    }
                    attempt += 1;
                    manifest = newer;
                }
            }
        };
        Ok(Self {
            root: root.to_owned(),
            manifest,
            index,
            indexed,
        })
    }

    /// The contained directory holding the parts of one day.
    pub fn part_dir(&self, dt: &str) -> Result<SourceDir, Error> {
        SourceDir::open_dir(events()?, &self.root, "*")?
            .child("events", "*")?
            .child("parquet", "*")?
            .child(&format!("dt={dt}"), "*")
    }
}

/// The `events` raw directory under `root`, or `None` if nothing has been ingested there.
///
/// Only absence counts: of `root` itself (ingest creates it), of `events/` or of `events/raw/`.
/// A symlink, a non-directory, a refused permission and every other failure stay errors.
pub(super) fn raw_root(source: &Ident, root: &Path) -> Result<Option<SourceDir>, Error> {
    let absent = |e: &Error| {
        matches!(
            e,
            Error::IoError {
                kind: IoKind::NotFound,
                ..
            }
        )
    };
    let base = match SourceDir::open_dir(source.clone(), root, "*") {
        Ok(base) => base,
        // A dangling symlink also opens as "not found": the entry itself must be absent.
        Err(e)
            if absent(&e)
                && !root.as_os_str().is_empty()
                && std::fs::symlink_metadata(root)
                    .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
        {
            return Ok(None);
        }
        Err(e) => return Err(e),
    };
    match base
        .child("events", "*")
        .and_then(|events| events.child("raw", "dt=*"))
    {
        Ok(raw) => Ok(Some(raw)),
        Err(e) if absent(&e) => Ok(None),
        Err(e) => Err(e),
    }
}

pub(super) fn events() -> Result<Ident, Error> {
    Ident::new("events")
}

pub(super) fn failed(kind: IoKind) -> Error {
    match events() {
        Ok(source) => Error::IoError { source, kind },
        Err(e) => e,
    }
}

/// Decodes one listed part, with its memory reserved. The caller releases the returned bytes when
/// it has dropped the rows.
///
/// Anything but exactly the listed rows is an error.
pub(super) fn read_part(
    dir: &SourceDir,
    part: &Part,
    budget: &mut Budget,
) -> Result<(Vec<EventRecord>, u64), Error> {
    budget.check()?;
    let (rows, (first, held)) = decode_part(dir, part)?;
    budget.reserve(first)?;
    budget.reserve(held.saturating_sub(first))?;
    budget.check()?;
    Ok((rows?, held.max(first)))
}

/// The rows of a part or what is wrong with them, and the bytes they need: before reading, held.
pub(super) type Decoded = (Result<Vec<EventRecord>, Error>, (u64, u64));

/// A listed part's file.
pub(super) fn read_bytes(dir: &SourceDir, part: &Part) -> Result<Vec<u8>, Error> {
    let file = dir.open_file(&part.name)?.into_file();
    let length = file.metadata().map_err(|e| failed(e.kind().into()))?.len();
    let mut bytes = Vec::new();
    file.take(length)
        .read_to_end(&mut bytes)
        .map_err(|e| failed(e.kind().into()))?;
    Ok(bytes)
}

/// A part's rows, or what is wrong with them, and the memory they need: before reading and while
/// held. Nothing is reserved here, so that parts can be decoded away from the query's budget; a
/// failure to open or read is an error before any reservation.
pub(super) fn decode_part(dir: &SourceDir, part: &Part) -> Result<Decoded, Error> {
    let bytes = read_bytes(dir, part)?;
    let length = bytes.len() as u64;
    // Before reading: the file, its decompressed columns, and the rows built from them.
    let listed = part.rows.min(MAX_PART_ROWS);
    let first = length
        .saturating_mul(5)
        .saturating_add(listed.saturating_mul(1024));
    let rows = parquet::decode(&events()?, &bytes).and_then(|rows| {
        if rows.len() as u64 == part.rows {
            Ok(rows)
        } else {
            Err(failed(IoKind::InvalidData))
        }
    });
    drop(bytes);
    // Compressible data holds far more than its file size suggests: account for what is held,
    // and for the file and columns that were alive beside the rows while they were built.
    let held = rows.as_ref().map_or(0, |rows| {
        rows.iter()
            .map(held_bytes)
            .sum::<u64>()
            .saturating_add(length)
            .saturating_add(listed.saturating_mul(256))
    });
    Ok((rows, (first, held)))
}

fn held_bytes(row: &EventRecord) -> u64 {
    let text = |s: &Option<String>| s.as_ref().map_or(0, |s| s.len() as u64);
    size_of::<EventRecord>() as u64
        + row.event.len() as u64
        + text(&row.user_id)
        + text(&row.session_id)
        + text(&row.anon_id)
        + text(&row.writer_id)
        + map_bytes(&row.props)
}

/// A `BTreeMap` holds its entries in nodes of eleven slots, allocated whole and, filled in key
/// order, about half full.
fn map_bytes(map: &Map<String, Value>) -> u64 {
    let node = 11 * size_of::<(String, Value)>() as u64 + 16;
    let nodes = (map.len() as u64).div_ceil(6).saturating_mul(node);
    let heap: u64 = map
        .iter()
        .map(|(k, v)| k.len() as u64 + value_heap(v))
        .sum();
    nodes + heap
}

/// What a value owns beyond its own slot.
fn value_heap(value: &Value) -> u64 {
    match value {
        Value::String(s) => s.len() as u64,
        Value::Number(_) => 16,
        Value::Array(a) => a
            .iter()
            .map(|v| size_of::<Value>() as u64 + value_heap(v))
            .sum(),
        Value::Object(m) => map_bytes(m),
        _ => 0,
    }
}
