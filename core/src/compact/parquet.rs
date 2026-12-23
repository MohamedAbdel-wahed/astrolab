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
    Error,
    error::IoKind,
    ingest::WriterId,
    parsers::ndjson::EventRecord,
    spec::Ident,
    timestamp::{MAX_MICROS, MIN_MICROS, Timestamp},
};
use chrono::NaiveDate;
use polars::prelude::{
    Column, DataFrame, DataType, Int32Chunked, Int64Chunked, NamedFrom, PolarsResult, Series,
    StringChunked, TimeUnit, UInt64Chunked,
};
use polars_io::{
    SerReader,
    parquet::read::ParallelStrategy,
    prelude::{KeyValueMetadata, ParquetReader, ParquetWriter},
};
use serde::de::{DeserializeSeed, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::{fmt, io::Cursor, panic::catch_unwind};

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

/// Which columns [`decode_columns`] reads besides `ts`, which it always reads.
#[cfg_attr(not(test), allow(dead_code))] // the scan is the first caller
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Wanted {
    pub(crate) ts_offset: bool,
    pub(crate) event: bool,
    pub(crate) user_id: bool,
    pub(crate) session_id: bool,
    pub(crate) anon_id: bool,
    pub(crate) writer_id: bool,
    pub(crate) ingest_seq: bool,
    pub(crate) props: bool,
}

/// The wanted columns of one part, read by row without allocating. A column that was not asked for
/// reads as `None`. Rows are `0..len()`; a row outside that panics, like a slice index.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) struct Columns {
    len: usize,
    ts: Int64Chunked,
    ts_offset: Option<Int32Chunked>,
    event: Option<StringChunked>,
    user_id: Option<StringChunked>,
    session_id: Option<StringChunked>,
    anon_id: Option<StringChunked>,
    writer_id: Option<StringChunked>,
    ingest_seq: Option<UInt64Chunked>,
    props: Option<StringChunked>,
}

#[cfg_attr(not(test), allow(dead_code))]
impl Columns {
    pub(crate) fn len(&self) -> usize {
        self.len
    }
    /// Microseconds since the epoch, UTC.
    pub(crate) fn ts(&self, row: usize) -> i64 {
        // `decode_columns` refused nulls.
        self.ts.get(row).unwrap_or_default()
    }
    /// The written offset in seconds east of UTC; `None` is `Z` (or `ts_offset` was not read).
    pub(crate) fn offset(&self, row: usize) -> Option<i32> {
        self.ts_offset.as_ref().and_then(|c| c.get(row))
    }
    /// `ts` with its offset, as [`decode`] would give it. Without `ts_offset` it is in `Z`.
    pub(crate) fn timestamp(&self, row: usize) -> Result<Timestamp, Error> {
        Timestamp::from_stored(self.ts(row), self.offset(row))
    }
    /// Never `None` when asked for.
    pub(crate) fn event(&self, row: usize) -> Option<&str> {
        text(&self.event, row)
    }
    pub(crate) fn user_id(&self, row: usize) -> Option<&str> {
        text(&self.user_id, row)
    }
    pub(crate) fn session_id(&self, row: usize) -> Option<&str> {
        text(&self.session_id, row)
    }
    pub(crate) fn anon_id(&self, row: usize) -> Option<&str> {
        text(&self.anon_id, row)
    }
    pub(crate) fn writer_id(&self, row: usize) -> Option<&str> {
        text(&self.writer_id, row)
    }
    pub(crate) fn ingest_seq(&self, row: usize) -> Option<u64> {
        self.ingest_seq.as_ref().and_then(|c| c.get(row))
    }
    /// The properties as stored, one JSON object; never `None` when asked for. It has not been
    /// parsed: [`props_pick`] does that, and `false` from it is a damaged part.
    pub(crate) fn props(&self, row: usize) -> Option<&str> {
        text(&self.props, row)
    }
}

fn text(column: &Option<StringChunked>, row: usize) -> Option<&str> {
    column.as_ref().and_then(|c| c.get(row))
}

/// As [`decode`], but only `ts` and the `wanted` columns are decompressed and decoded, and
/// `props` is left as text. A column that is not read is not checked.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn decode_columns(
    source: &Ident,
    bytes: &[u8],
    wanted: Wanted,
) -> Result<Columns, Error> {
    let columns = if intact(bytes) {
        catch_unwind(|| read_columns(bytes, wanted)).ok().flatten()
    } else {
        None
    };
    columns.ok_or_else(|| Error::IoError {
        source: source.clone(),
        kind: IoKind::InvalidData,
    })
}

fn read_columns(bytes: &[u8], wanted: Wanted) -> Option<Columns> {
    let asked = [
        (true, "ts"),
        (wanted.ts_offset, "ts_offset"),
        (wanted.event, "event"),
        (wanted.user_id, "user_id"),
        (wanted.session_id, "session_id"),
        (wanted.anon_id, "anon_id"),
        (wanted.writer_id, "writer_id"),
        (wanted.ingest_seq, "ingest_seq"),
        (wanted.props, "props"),
    ];
    let names = asked
        .iter()
        .filter(|(on, _)| *on)
        .map(|(_, name)| (*name).to_owned())
        .collect();
    // No decoder threads of its own: the caller decides how parts are spread over CPUs.
    let frame = ParquetReader::new(Cursor::new(bytes))
        .with_columns(Some(names))
        .read_parallel(ParallelStrategy::None)
        .finish()
        .ok()?;
    let series = |name: &str| {
        let column = frame.column(name).ok()?;
        Some(column.as_materialized_series())
    };
    let strings = |on: bool, name: &str| -> Option<Option<StringChunked>> {
        match on {
            true => Some(Some(series(name)?.str().ok()?.rechunk().into_owned())),
            false => Some(None),
        }
    };
    let columns = Columns {
        len: frame.height(),
        ts: series("ts")?
            .datetime()
            .ok()?
            .physical()
            .rechunk()
            .into_owned(),
        ts_offset: match wanted.ts_offset {
            true => Some(series("ts_offset")?.i32().ok()?.rechunk().into_owned()),
            false => None,
        },
        event: strings(wanted.event, "event")?,
        user_id: strings(wanted.user_id, "user_id")?,
        session_id: strings(wanted.session_id, "session_id")?,
        anon_id: strings(wanted.anon_id, "anon_id")?,
        writer_id: strings(wanted.writer_id, "writer_id")?,
        ingest_seq: match wanted.ingest_seq {
            true => Some(series("ingest_seq")?.u64().ok()?.rechunk().into_owned()),
            false => None,
        },
        props: strings(wanted.props, "props")?,
    };
    valid(&columns).then_some(columns)
}

/// The checks [`decode`] makes per row, so that the accessors cannot fail.
fn valid(columns: &Columns) -> bool {
    let no_nulls = |c: &Option<StringChunked>| c.as_ref().is_none_or(|c| c.null_count() == 0);
    if columns.ts.null_count() != 0 || !no_nulls(&columns.event) || !no_nulls(&columns.props) {
        return false;
    }
    match &columns.ts_offset {
        Some(offsets) => columns
            .ts
            .iter()
            .zip(offsets.iter())
            .all(|(ts, offset)| ts.is_some_and(|ts| representable(ts, offset))),
        None => columns
            .ts
            .iter()
            .all(|ts| ts.is_some_and(|ts| (MIN_MICROS..=MAX_MICROS).contains(&ts))),
    }
}

/// Whether [`Timestamp::from_stored`] accepts the pair. A day inside the range no offset can move
/// the local time out of it, so only the edges need the calendar.
fn representable(ts: i64, offset: Option<i32>) -> bool {
    const DAY: i64 = 86_400_000_000;
    let whole_minutes = |s: i32| s % 60 == 0 && s.unsigned_abs() < 86_400;
    if (MIN_MICROS + DAY..=MAX_MICROS - DAY).contains(&ts) {
        offset.is_none_or(whole_minutes)
    } else {
        Timestamp::from_stored(ts, offset).is_ok()
    }
}

/// Reads a stored props object, building only the top-level `keys`: `out[i]` is what the full
/// parse has under `keys[i]`, or null. `false` exactly when `from_str::<Map<String, Value>>` would
/// refuse the text; `out` then holds nothing of use.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn props_pick(props: &str, keys: &[&str], out: &mut [Value]) -> bool {
    out.fill(Value::Null);
    let mut json = serde_json::Deserializer::from_str(props);
    json.deserialize_map(Pick { keys, out }).is_ok() && json.end().is_ok()
}

struct Pick<'a> {
    keys: &'a [&'a str],
    out: &'a mut [Value],
}

impl<'de> Visitor<'de> for Pick<'_> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        while let Some(found) = map.next_key_seed(Key(self.keys))? {
            let Some(first) = found else {
                map.next_value::<Skipped>()?;
                continue;
            };
            // A repeated key replaces, as in the map.
            let value: Value = map.next_value()?;
            for (key, slot) in self.keys.iter().zip(self.out.iter_mut()).skip(first + 1) {
                if *key == self.keys[first] {
                    *slot = value.clone();
                }
            }
            if let Some(slot) = self.out.get_mut(first) {
                *slot = value;
            }
        }
        Ok(())
    }
}

/// The position in `keys` of an object key, found without allocating.
struct Key<'a>(&'a [&'a str]);

impl<'de> DeserializeSeed<'de> for Key<'_> {
    type Value = Option<usize>;

    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
        d.deserialize_str(self)
    }
}

impl Visitor<'_> for Key<'_> {
    type Value = Option<usize>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a key")
    }

    fn visit_str<E>(self, key: &str) -> Result<Self::Value, E> {
        Ok(self.0.iter().position(|k| *k == key))
    }
}

/// The name under which `serde_json` (`arbitrary_precision`) hands a number to a visitor.
const NUMBER: &str = "$serde_json::private::Number";

/// A value read and dropped, refusing exactly what [`Value`] refuses. `serde`'s `IgnoredAny` does
/// not: it lets lone surrogates and any depth of nesting through.
struct Skipped;

impl<'de> serde::Deserialize<'de> for Skipped {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(Skip)
    }
}

struct Skip;

impl<'de> Visitor<'de> for Skip {
    type Value = Skipped;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON value")
    }

    fn visit_unit<E>(self) -> Result<Skipped, E> {
        Ok(Skipped)
    }
    fn visit_bool<E>(self, _: bool) -> Result<Skipped, E> {
        Ok(Skipped)
    }
    fn visit_i64<E>(self, _: i64) -> Result<Skipped, E> {
        Ok(Skipped)
    }
    fn visit_u64<E>(self, _: u64) -> Result<Skipped, E> {
        Ok(Skipped)
    }
    fn visit_f64<E>(self, _: f64) -> Result<Skipped, E> {
        Ok(Skipped)
    }
    fn visit_str<E>(self, _: &str) -> Result<Skipped, E> {
        Ok(Skipped)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Skipped, A::Error> {
        while seq.next_element::<Skipped>()?.is_some() {}
        Ok(Skipped)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Skipped, A::Error> {
        // As `Value`: an object whose first key is the number marker must be a number.
        match map.next_key_seed(Key(&[NUMBER]))? {
            None => return Ok(Skipped),
            Some(Some(_)) => {
                map.next_value_seed(NumberText)?;
                return Ok(Skipped);
            }
            Some(None) => {
                map.next_value::<Skipped>()?;
            }
        }
        while map.next_entry::<Skipped, Skipped>()?.is_some() {}
        Ok(Skipped)
    }
}

/// The text under the number marker.
struct NumberText;

impl<'de> DeserializeSeed<'de> for NumberText {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_str(self)
    }
}

impl Visitor<'_> for NumberText {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a number")
    }

    fn visit_str<E: serde::de::Error>(self, text: &str) -> Result<(), E> {
        match text.parse::<serde_json::Number>() {
            Ok(_) => Ok(()),
            Err(e) => Err(E::custom(e)),
        }
    }
    // Only `serde_json` itself passes an owned string: a number it has already checked.
    fn visit_string<E>(self, _: String) -> Result<(), E> {
        Ok(())
    }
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

    use proptest::prelude::*;
    use serde_json::json;

    fn source() -> Ident {
        Ident::new("app").unwrap()
    }

    fn invalid_data() -> Error {
        Error::IoError {
            source: source(),
            kind: IoKind::InvalidData,
        }
    }

    const ALL: Wanted = Wanted {
        ts_offset: true,
        event: true,
        user_id: true,
        session_id: true,
        anon_id: true,
        writer_id: true,
        ingest_seq: true,
        props: true,
    };

    fn wanted(bits: u8) -> Wanted {
        let on = |n: u8| bits & (1 << n) != 0;
        Wanted {
            ts_offset: on(0),
            event: on(1),
            user_id: on(2),
            session_id: on(3),
            anon_id: on(4),
            writer_id: on(5),
            ingest_seq: on(6),
            props: on(7),
        }
    }

    /// Every value `columns` gives must be the one `decode` gave, and nothing unasked for.
    fn agree(columns: &Columns, rows: &[EventRecord], want: Wanted) {
        assert_eq!(columns.len(), rows.len());
        for (i, row) in rows.iter().enumerate() {
            assert_eq!(columns.ts(i), row.ts.micros());
            if want.ts_offset {
                assert_eq!(columns.timestamp(i), Ok(row.ts));
            }
            let offset = row.ts.stored_offset().filter(|_| want.ts_offset);
            assert_eq!(columns.offset(i), offset);
            let text = |on: bool, value: Option<&str>| value.map(str::to_owned).filter(|_| on);
            let owned = |value: Option<&str>| value.map(str::to_owned);
            assert_eq!(owned(columns.event(i)), text(want.event, Some(&row.event)));
            assert_eq!(
                owned(columns.user_id(i)),
                text(want.user_id, row.user_id.as_deref())
            );
            assert_eq!(
                owned(columns.session_id(i)),
                text(want.session_id, row.session_id.as_deref())
            );
            assert_eq!(
                owned(columns.anon_id(i)),
                text(want.anon_id, row.anon_id.as_deref())
            );
            assert_eq!(
                owned(columns.writer_id(i)),
                text(want.writer_id, row.writer_id.as_deref())
            );
            assert_eq!(
                columns.ingest_seq(i),
                row.ingest_seq.filter(|_| want.ingest_seq)
            );
            let props = serde_json::to_string(&row.props).unwrap();
            assert_eq!(owned(columns.props(i)), text(want.props, Some(&props)));
        }
    }

    fn event_record() -> impl Strategy<Value = EventRecord> {
        let text = || prop::option::of("\\PC{0,6}");
        (
            (
                -1_000_000_000_000_000i64..4_000_000_000_000_000,
                prop::option::of(-1439i32..=1439),
                "\\PC{0,8}",
            ),
            (text(), text(), text(), text()),
            prop::option::of(any::<u64>()),
            prop::collection::btree_map("[a-c]{1,2}", any::<i64>(), 0..4),
        )
            .prop_map(|((micros, offset, event), ids, ingest_seq, props)| {
                let (user_id, session_id, anon_id, writer_id) = ids;
                EventRecord {
                    ts: Timestamp::from_stored(micros, offset.map(|m| m * 60)).unwrap(),
                    event,
                    user_id,
                    session_id,
                    anon_id,
                    writer_id,
                    ingest_seq,
                    props: props
                        .into_iter()
                        .map(|(k, v)| (k, Value::from(v)))
                        .collect(),
                }
            })
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            cases: 64,
            failure_persistence: None,
            ..ProptestConfig::default()
        })]

        #[test]
        fn projected_columns_agree_with_decode(
            rows in prop::collection::vec(event_record(), 0..20),
            bits in any::<u8>(),
        ) {
            let bytes = encode(&source(), &rows).unwrap();
            let all = decode(&source(), &bytes).unwrap();
            let columns = decode_columns(&source(), &bytes, wanted(bits)).unwrap();
            agree(&columns, &all, wanted(bits));
        }
    }

    fn one_row() -> EventRecord {
        EventRecord {
            ts: Timestamp::parse("2026-11-04T09:15:00+02:00").unwrap(),
            event: "a".into(),
            user_id: Some("u".into()),
            session_id: None,
            anon_id: None,
            writer_id: Some("w".into()),
            ingest_seq: Some(1),
            props: Map::new(),
        }
    }

    #[test]
    fn a_damaged_part_gives_no_columns() {
        let bytes = encode(&source(), &[one_row()]).unwrap();
        assert_eq!(
            decode_columns(&source(), &bytes, ALL).map(|c| c.len()),
            Ok(1)
        );
        let fails = |bytes: &[u8]| decode_columns(&source(), bytes, ALL).err();
        for len in 0..bytes.len() {
            assert_eq!(fails(&bytes[..len]), Some(invalid_data()), "length {len}");
        }
        for at in 0..bytes.len() {
            let mut damaged = bytes.clone();
            damaged[at] ^= 0x01;
            assert_eq!(fails(&damaged), Some(invalid_data()), "byte {at}");
        }
    }

    /// An intact part whose `column` was replaced.
    fn with_column(column: Column) -> Vec<u8> {
        let mut frame = frame(&[one_row()]).unwrap();
        frame.with_column(column).unwrap();
        seal(frame).unwrap()
    }

    #[test]
    fn a_bad_column_is_invalid_data_only_when_it_is_read() {
        let null = |name: &str| Series::new(name.into(), [None::<&str>]).into();
        let cases: [(Column, Wanted); 6] = [
            (
                Series::new("ts_offset".into(), [1i32]).into(),
                Wanted {
                    ts_offset: true,
                    ..Wanted::default()
                },
            ),
            (
                null("event"),
                Wanted {
                    event: true,
                    ..Wanted::default()
                },
            ),
            (
                null("props"),
                Wanted {
                    props: true,
                    ..Wanted::default()
                },
            ),
            (
                Series::new("user_id".into(), [1i64]).into(),
                Wanted {
                    user_id: true,
                    ..Wanted::default()
                },
            ),
            (
                Series::new("ingest_seq".into(), ["1"]).into(),
                Wanted {
                    ingest_seq: true,
                    ..Wanted::default()
                },
            ),
            (Series::new("ts".into(), [1i64]).into(), Wanted::default()),
        ];
        for (column, reads_it) in cases {
            let name = column.name().to_string();
            let bytes = with_column(column);
            assert_eq!(
                decode_columns(&source(), &bytes, reads_it).err(),
                Some(invalid_data()),
                "{name}"
            );
            if name != "ts" {
                assert!(
                    decode_columns(&source(), &bytes, Wanted::default()).is_ok(),
                    "{name}"
                );
            }
        }
    }

    #[test]
    fn the_quick_range_check_is_the_constructor() {
        const DAY: i64 = 86_400_000_000;
        let edges = [
            MIN_MICROS,
            MIN_MICROS + DAY,
            MAX_MICROS - DAY,
            MAX_MICROS,
            0,
        ];
        let offsets = [
            None,
            Some(0),
            Some(60),
            Some(-60),
            Some(86_340),
            Some(-86_340),
        ];
        let bad = [Some(1), Some(86_400), Some(-86_400), Some(i32::MIN)];
        for edge in edges {
            for ts in [
                edge - 60_000_000,
                edge - 1,
                edge,
                edge + 1,
                edge + 60_000_000,
            ] {
                for offset in offsets.into_iter().chain(bad) {
                    assert_eq!(
                        representable(ts, offset),
                        Timestamp::from_stored(ts, offset).is_ok(),
                        "{ts} {offset:?}"
                    );
                }
            }
        }
    }

    /// `props_pick` against the parse `decode` uses.
    fn check_pick(text: &str, keys: &[&str]) {
        let mut out = vec![json!("stale"); keys.len()];
        let accepted = props_pick(text, keys, &mut out);
        match serde_json::from_str::<Map<String, Value>>(text) {
            Ok(map) => {
                assert!(accepted, "refused {text:?}");
                for (key, got) in keys.iter().zip(&out) {
                    assert_eq!(
                        got,
                        map.get(*key).unwrap_or(&Value::Null),
                        "{key} in {text:?}"
                    );
                }
            }
            Err(_) => assert!(!accepted, "accepted {text:?}"),
        }
    }

    const KEYS: [&str; 5] = ["a", "b", "né", "a", "$serde_json::private::Number"];

    #[test]
    fn props_pick_refuses_and_reads_what_the_full_parse_does() {
        let magic = "$serde_json::private::Number";
        let mut texts: Vec<String> = [
            r#"{}"#,
            r#"{"a":1,"b":[{"c":null}],"né":"x"}"#,
            r#"{"a":1,"a":2}"#,
            r#"{"\u0061":"escaped key"}"#,
            r#"{"skip":"\uD800"}"#,
            r#"{"skip":{"\uD800":1}}"#,
            r#"{"skip":"\q"}"#,
            r#"{"skip":1e400,"a":123456789012345678901234567890}"#,
            r#"{"skip":01}"#,
            r#"{"skip":1.}"#,
            r#"{"skip":tru}"#,
            r#"{"skip":[1,]}"#,
            r#"{"a":1}x"#,
            r#"{"a":1} "#,
            r#"[1]"#,
            r#"5"#,
            r#"null"#,
            r#""#,
        ]
        .map(str::to_owned)
        .into();
        for inner in [r#""x""#, r#""5""#, "5", "[]", r#""5","b":1"#] {
            texts.push(format!(r#"{{"skip":{{"{magic}":{inner}}}}}"#));
            texts.push(format!(r#"{{"a":{{"{magic}":{inner}}}}}"#));
            texts.push(format!(r#"{{"{magic}":{inner}}}"#));
            texts.push(format!(r#"{{"skip":{{"z":1,"{magic}":{inner}}}}}"#));
        }
        for depth in [1, 126, 127, 128, 129, 10_000] {
            let (open, close) = ("[".repeat(depth), "]".repeat(depth));
            texts.push(format!(r#"{{"skip":{open}{close}}}"#));
            texts.push(format!(r#"{{"a":{open}{close}}}"#));
        }
        for text in &texts {
            check_pick(text, &KEYS);
        }
    }

    fn json_value() -> impl Strategy<Value = Value> {
        let leaf = prop_oneof![
            Just(Value::Null),
            any::<bool>().prop_map(Value::from),
            any::<i64>().prop_map(Value::from),
            any::<f64>()
                .prop_filter("finite", |f| f.is_finite())
                .prop_map(Value::from),
            any::<String>().prop_map(Value::from),
        ];
        leaf.prop_recursive(3, 16, 4, |inner| {
            prop_oneof![
                prop::collection::vec(inner.clone(), 0..4).prop_map(Value::from),
                prop::collection::btree_map("a|b|né|\\PC{0,3}", inner, 0..4)
                    .prop_map(|m| Value::Object(m.into_iter().collect())),
            ]
        })
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            cases: 2000,
            failure_persistence: None,
            ..ProptestConfig::default()
        })]

        #[test]
        fn props_pick_agrees_on_random_and_damaged_text(
            value in json_value(),
            edits in prop::collection::vec(
                (any::<prop::sample::Index>(), r#"[\[\]{}:,"\\ue0-9.+a-]{0,3}"#, 0usize..3),
                0..3,
            ),
        ) {
            let mut text: Vec<char> = value.to_string().chars().collect();
            for (at, insert, remove) in edits {
                let at = at.index(text.len() + 1);
                let end = (at + remove).min(text.len());
                text.splice(at..end, insert.chars());
            }
            check_pick(&text.iter().collect::<String>(), &KEYS);
        }
    }

    /// `cargo test --release -p astrolab --lib parquet_speed -- --ignored --nocapture`
    #[test]
    #[ignore = "a measurement, not a check"]
    fn parquet_speed() {
        const ROWS: usize = 1_000_000;
        let rows: Vec<EventRecord> = (0..ROWS)
            .map(|i| {
                let mut row = one_row();
                row.ts = Timestamp::from_micros(1_780_000_000_000_000 + i as i64 * 1000).unwrap();
                row.event = "order_paid".into();
                row.ingest_seq = Some(i as u64);
                row.props = serde_json::from_str(&format!(
                    r#"{{"amount":{},"city":"city-{}","currency":"EGP","order_id":"o-{i}"}}"#,
                    i * 7 % 100_000,
                    i % 50
                ))
                .unwrap();
                row
            })
            .collect();
        let bytes = encode(&source(), &rows).unwrap();
        let per_row = |from: std::time::Instant| from.elapsed().as_nanos() as f64 / ROWS as f64;
        println!("part: {} bytes, {ROWS} rows", bytes.len());
        for _ in 0..3 {
            let t = crate::clock::monotonic_start();
            assert!(intact(&bytes));
            println!("digest           {:8.1} ns/row", per_row(t));
            let t = crate::clock::monotonic_start();
            let want = Wanted {
                event: true,
                props: true,
                ..Wanted::default()
            };
            let columns = decode_columns(&source(), &bytes, want).unwrap();
            println!("columns (+digest){:8.1} ns/row", per_row(t));
            let t = crate::clock::monotonic_start();
            let with_offset = Wanted {
                ts_offset: true,
                ..want
            };
            assert!(decode_columns(&source(), &bytes, with_offset).is_ok());
            println!("  + ts_offset    {:8.1} ns/row", per_row(t));
            let t = crate::clock::monotonic_start();
            let mut out = [Value::Null];
            for i in 0..columns.len() {
                assert!(props_pick(columns.props(i).unwrap(), &["amount"], &mut out));
                std::hint::black_box((columns.ts(i), columns.event(i), &out));
            }
            println!("props_pick       {:8.1} ns/row", per_row(t));
            let t = crate::clock::monotonic_start();
            assert_eq!(decode(&source(), &bytes).unwrap().len(), ROWS);
            println!("decode (all)     {:8.1} ns/row", per_row(t));
        }
    }
}
