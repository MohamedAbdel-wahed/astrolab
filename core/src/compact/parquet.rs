//! Lossless Parquet encoding of normalized events.
//!
//! Pure functions over bytes: no paths are resolved and no files are opened here.
//!
//! # Columns
//!
//! `ts` (`Datetime`, microseconds, UTC), `event`, `user_id`, `session_id`, `anon_id`, `writer_id`
//! (nullable strings), `ingest_seq` (nullable `u64`) and `props`, the event's properties as one
//! JSON object. One JSON column is what keeps the round trip exact: a property may change type
//! from event to event, `null` differs from absent, and a number keeps its literal text.
//!
//! A timestamp is stored as its instant; the offset it was written with is presentation and is not
//! kept, so a row always reads back in UTC.
//!
//! # Integrity
//!
//! The footer holds a SHA-256 of the whole file (computed with the digest's own characters as
//! zeros). [`decode`] verifies it before any Parquet parsing, so a truncated or corrupted part is
//! an error and never yields different rows. It detects damage, not deliberate forgery.
use crate::{
    Error, error::IoKind, ingest::WriterId, parsers::ndjson::EventRecord, spec::Ident,
    timestamp::Timestamp,
};
use chrono::NaiveDate;
use polars::prelude::{Column, DataFrame, DataType, NamedFrom, PolarsResult, Series, TimeUnit};
use polars_io::{
    SerReader,
    prelude::{KeyValueMetadata, ParquetReader, ParquetWriter},
};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::{io::Cursor, panic::catch_unwind};

/// Marks the digest in the footer and versions the part layout.
const MARKER: &[u8] = b"astrolab-part-v1-sha256:";
const DIGEST_LEN: usize = 64;

/// The file name of the part holding one writer's raw bytes `start..end` for the date `dt`. The
/// same input range always gets the same name, so a repeated compaction overwrites its own orphan.
pub fn part_name(dt: NaiveDate, writer: &WriterId, start: u64, end: u64) -> String {
    format!(
        "part-{dt}-{}-{start:020}-{end:020}.parquet",
        writer.as_str()
    )
}

/// Encodes `rows`, in order, as one Parquet file. `source` only labels errors.
pub fn encode(source: &Ident, rows: &[EventRecord]) -> Result<Vec<u8>, Error> {
    write(rows).ok_or_else(|| Error::IoError {
        source: source.clone(),
        kind: IoKind::Other,
    })
}

/// Decodes a part written by [`encode`]. Any other input, including a damaged part, is
/// [`IoKind::InvalidData`].
pub fn decode(source: &Ident, bytes: &[u8]) -> Result<Vec<EventRecord>, Error> {
    let rows = if intact(bytes) {
        // The digest has already rejected damage; this keeps a decoder bug from unwinding into
        // the host application.
        catch_unwind(|| read(bytes)).ok().flatten()
    } else {
        None
    };
    rows.ok_or_else(|| Error::IoError {
        source: source.clone(),
        kind: IoKind::InvalidData,
    })
}

/// Where the digest characters start: after the last marker, which is the footer's, because row
/// values (column statistics) precede the key-value metadata.
fn digest_offset(bytes: &[u8]) -> Option<usize> {
    let at = bytes.windows(MARKER.len()).rposition(|w| w == MARKER)? + MARKER.len();
    (bytes.len() - at >= DIGEST_LEN).then_some(at)
}

fn digest(bytes: &[u8], at: usize) -> String {
    let mut hash = Sha256::new();
    hash.update(&bytes[..at]);
    hash.update([b'0'; DIGEST_LEN]);
    hash.update(&bytes[at + DIGEST_LEN..]);
    hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn intact(bytes: &[u8]) -> bool {
    digest_offset(bytes)
        .is_some_and(|at| digest(bytes, at).as_bytes() == &bytes[at..at + DIGEST_LEN])
}

fn frame(rows: &[EventRecord]) -> Option<DataFrame> {
    fn text<'a>(
        name: &str,
        rows: &'a [EventRecord],
        get: impl Fn(&'a EventRecord) -> Option<&'a str>,
    ) -> Column {
        Series::new(name.into(), rows.iter().map(get).collect::<Vec<_>>()).into()
    }
    let ts = Series::new(
        "ts".into(),
        rows.iter().map(|r| r.ts.micros()).collect::<Vec<_>>(),
    )
    .cast(&DataType::Datetime(TimeUnit::Microseconds, None))
    .ok()?;
    let seq = Series::new(
        "ingest_seq".into(),
        rows.iter().map(|r| r.ingest_seq).collect::<Vec<_>>(),
    );
    let props = rows
        .iter()
        .map(|r| serde_json::to_string(&r.props))
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    let columns = vec![
        ts.into(),
        text("event", rows, |r| Some(&r.event)),
        text("user_id", rows, |r| r.user_id.as_deref()),
        text("session_id", rows, |r| r.session_id.as_deref()),
        text("anon_id", rows, |r| r.anon_id.as_deref()),
        text("writer_id", rows, |r| r.writer_id.as_deref()),
        seq.into(),
        Series::new("props".into(), props).into(),
    ];
    DataFrame::new(rows.len(), columns).ok()
}

fn write(rows: &[EventRecord]) -> Option<Vec<u8>> {
    let mut frame = frame(rows)?;
    let placeholder = [MARKER, &[b'0'; DIGEST_LEN]].concat();
    let metadata = KeyValueMetadata::from_static(vec![(
        "astrolab".to_owned(),
        String::from_utf8(placeholder).ok()?,
    )]);
    let mut bytes = Vec::new();
    ParquetWriter::new(&mut bytes)
        .with_key_value_metadata(Some(metadata))
        .finish(&mut frame)
        .ok()?;
    let at = digest_offset(&bytes)?;
    let hex = digest(&bytes, at);
    bytes[at..at + DIGEST_LEN].copy_from_slice(hex.as_bytes());
    Some(bytes)
}

fn read(bytes: &[u8]) -> Option<Vec<EventRecord>> {
    let frame = ParquetReader::new(Cursor::new(bytes)).finish().ok()?;
    records(&frame).ok().flatten()
}

/// `Err` for a missing or mistyped column, `Ok(None)` for a value no event can hold.
fn records(frame: &DataFrame) -> PolarsResult<Option<Vec<EventRecord>>> {
    let series = |name: &str| frame.column(name).map(Column::as_materialized_series);
    let mut ts = series("ts")?.datetime()?.physical().iter();
    let mut event = series("event")?.str()?.iter();
    let mut user_id = series("user_id")?.str()?.iter();
    let mut session_id = series("session_id")?.str()?.iter();
    let mut anon_id = series("anon_id")?.str()?.iter();
    let mut writer_id = series("writer_id")?.str()?.iter();
    let mut ingest_seq = series("ingest_seq")?.u64()?.iter();
    let mut props = series("props")?.str()?.iter();
    Ok((0..frame.height())
        .map(|_| {
            Some(EventRecord {
                ts: Timestamp::from_micros(ts.next()??).ok()?,
                event: event.next()??.to_owned(),
                user_id: user_id.next()?.map(str::to_owned),
                session_id: session_id.next()?.map(str::to_owned),
                anon_id: anon_id.next()?.map(str::to_owned),
                writer_id: writer_id.next()?.map(str::to_owned),
                ingest_seq: ingest_seq.next()?,
                props: serde_json::from_str::<Map<String, Value>>(props.next()??).ok()?,
            })
        })
        .collect())
}
