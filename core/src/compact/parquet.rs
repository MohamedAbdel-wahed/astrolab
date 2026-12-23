//! Lossless Parquet encoding of normalized events.
//!
//! Pure functions over bytes: no paths are resolved and no files are opened here.
//!
//! # Columns
//!
//! `ts` (`Datetime`, microseconds, UTC), `ts_offset` (nullable `i32`, seconds east of UTC),
//! `event`, `user_id`, `session_id`, `anon_id`, `writer_id` (nullable strings), `ingest_seq`
//! (nullable `u64`) and `props`, the event's properties as one JSON object. One JSON column is what keeps the round trip exact: a property may change type
//! from event to event, `null` differs from absent, and a number keeps its literal text.
//!
//! A timestamp is its instant in `ts` plus the offset it was written with in `ts_offset`, null for
//! `Z`. Queries see `ts` as text (group, filter, distinct), so `Z`, `+00:00` and `+02:00` must each
//! read back as written; otherwise compaction would change an answer.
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

/// Hex characters of the raw prefix fingerprint kept in a part name.
const NAME_FINGERPRINT: usize = 16;

/// The file name of the part holding one writer's raw bytes `start..end` for the date `dt`.
///
/// `prefix_sha256` is the raw checkpoint's fingerprint of the consumed bytes: 64 lowercase hex
/// characters, else `None`. The same input always gets the same name, so a repeated compaction
/// overwrites its own orphan. A rotated file restarts at offset 0 with other bytes, so it gets
/// another name and cannot overwrite a committed part.
pub fn part_name(
    dt: NaiveDate,
    writer: &WriterId,
    start: u64,
    end: u64,
    prefix_sha256: &str,
) -> Option<String> {
    let hex = |b: u8| matches!(b, b'0'..=b'9' | b'a'..=b'f');
    if prefix_sha256.len() != DIGEST_LEN || !prefix_sha256.bytes().all(hex) {
        return None;
    }
    Some(format!(
        "part-{dt}-{}-{start:020}-{end:020}-{}.parquet",
        writer.as_str(),
        &prefix_sha256[..NAME_FINGERPRINT]
    ))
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
    let offset = Series::new(
        "ts_offset".into(),
        rows.iter()
            .map(|r| r.ts.stored_offset())
            .collect::<Vec<_>>(),
    );
    let props = rows
        .iter()
        .map(|r| serde_json::to_string(&r.props))
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    let columns = vec![
        ts.into(),
        offset.into(),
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
    seal(frame(rows)?)
}

/// Writes `frame` as Parquet and fills in the footer digest.
fn seal(mut frame: DataFrame) -> Option<Vec<u8>> {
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
    let mut offset = series("ts_offset")?.i32()?.iter();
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
                ts: Timestamp::from_stored(ts.next()??, offset.next()?).ok()?,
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A part that is intact (its digest holds) and says its one row has this offset.
    fn part_with_offset(seconds: i32) -> Vec<u8> {
        let row = EventRecord {
            ts: Timestamp::parse("2026-11-04T09:15:00+02:00").unwrap(),
            event: "a".into(),
            user_id: None,
            session_id: None,
            anon_id: None,
            writer_id: None,
            ingest_seq: None,
            props: Map::new(),
        };
        let mut frame = frame(&[row]).unwrap();
        frame
            .with_column(Series::new("ts_offset".into(), [seconds]).into())
            .unwrap();
        seal(frame).unwrap()
    }

    #[test]
    fn an_impossible_stored_offset_is_invalid_data() {
        let source = Ident::new("app").unwrap();
        let back = decode(&source, &part_with_offset(-12_600)).unwrap();
        assert_eq!(back[0].ts.to_string(), "2026-11-04T03:45:00-03:30");
        for bad in [1, -90, 86_400, -86_400, i32::MAX, i32::MIN] {
            assert_eq!(
                decode(&source, &part_with_offset(bad)),
                Err(Error::IoError {
                    source: source.clone(),
                    kind: IoKind::InvalidData,
                }),
                "{bad}"
            );
        }
    }
}
