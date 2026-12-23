//! Timestamps: `i64` microseconds since the Unix epoch in UTC internally, RFC 3339 on the wire.
//!
//! Decision D17 makes `i64` microseconds UTC the canonical representation (it is Parquet's
//! `TIMESTAMP(MICROS)` and Polars' native unit); decision A1 keeps every spec input and result
//! timestamp on the wire as RFC 3339 **with an explicit offset**, because a bucket label must
//! carry its zone to be interpretable and diffable. [`Timestamp`] holds both: the instant as
//! microseconds and the offset it is rendered in. Wire text is canonical: uppercase `T`, `Z`
//! only for the UTC zone (never `+00:00`), a non-UTC zone as `+HH:MM`, and fractional seconds
//! omitted when zero and otherwise trimmed of trailing zeros.
//!
//! # Sub-microsecond input and negative instants: use floor division
//!
//! Input finer than a microsecond (nanoseconds, or the up to nineteen fractional digits the
//! schema admits) is **floored** to a microsecond, i.e. rounded toward negative infinity.
//! **Adapter authors, read this.** Go's `/` and `%` on integers *truncate toward zero*, so
//! `time.UnixNano() / 1000` is wrong for any instant before 1970-01-01: `-1` ns must become
//! `-1` us (floor), not `0` (truncation). Use floor division, `math.Floor`-style or
//! `n/1000` adjusted when `n%1000 < 0`. Rust's [`i64::div_euclid`] is floor for a positive
//! divisor and is what [`micros_from_nanos_floor`] uses; PHP carries native microseconds and
//! needs no conversion. A fixture with a pre-epoch instant pins this.
use crate::{Error, error::SpecIssue};
use chrono::{DateTime, NaiveDateTime, TimeDelta, Utc};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;

/// `0000-01-01T00:00:00Z` in microseconds: the earliest instant RFC 3339 can write.
pub const MIN_MICROS: i64 = -62_167_219_200_000_000;
/// `9999-12-31T23:59:59.999999Z` in microseconds: the latest instant RFC 3339 can write.
pub const MAX_MICROS: i64 = 253_402_300_799_999_999;

/// Converts nanoseconds to microseconds with **floor** division, correct for negatives.
///
/// Go authors: do not use `ns / 1000`; Go truncates toward zero, which is wrong before 1970.
pub const fn micros_from_nanos_floor(nanos: i64) -> i64 {
    nanos.div_euclid(1_000)
}

fn invalid() -> Error {
    Error::SpecInvalid {
        issue: SpecIssue::ResultValue,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Zone {
    /// Rendered as `Z`.
    Utc,
    /// Rendered as `+HH:MM`; the value is seconds east of UTC, a whole number of minutes.
    Offset(i32),
}

/// An instant (`i64` microseconds, UTC) together with the offset its wire form is written in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Timestamp {
    micros: i64,
    zone: Zone,
}

impl Timestamp {
    /// An instant rendered in UTC (`Z`). Errors outside the years 0000 to 9999.
    pub fn from_micros(micros: i64) -> Result<Self, Error> {
        Self::build(micros, Zone::Utc)
    }
    /// An instant rendered in `zone`, with the offset in force at that instant (so a bucket label
    /// across a DST change carries `+02:00` or `+03:00` as appropriate). The literal UTC zone
    /// renders as `Z`; any other zone, including one currently at offset zero, as `+HH:MM`.
    /// Errors if the offset in force has a seconds component, which RFC 3339 cannot express.
    pub fn in_zone(micros: i64, zone: chrono_tz::Tz) -> Result<Self, Error> {
        use chrono::{Offset, TimeZone};
        if zone == chrono_tz::UTC {
            return Self::from_micros(micros);
        }
        let instant = DateTime::<Utc>::from_timestamp_micros(micros).ok_or_else(invalid)?;
        let seconds = zone
            .offset_from_utc_datetime(&instant.naive_utc())
            .fix()
            .local_minus_utc();
        if seconds % 60 != 0 {
            return Err(invalid());
        }
        Self::build(micros, Zone::Offset(seconds))
    }
    /// Parses RFC 3339 with an explicit offset. Sub-microsecond digits are **floored**.
    pub fn parse(text: &str) -> Result<Self, Error> {
        if !crate::spec::valid_timestamp(text) {
            return Err(invalid());
        }
        let parsed = DateTime::parse_from_rfc3339(text).map_err(|_| invalid())?;
        let seconds = parsed.offset().local_minus_utc();
        let zone = if text.ends_with(['Z', 'z']) {
            Zone::Utc
        } else {
            Zone::Offset(seconds)
        };
        if let Zone::Offset(s) = zone
            && s % 60 != 0
        {
            return Err(invalid());
        }
        // chrono keeps the fraction as non-negative nanoseconds on a floored second, so this is
        // floor division even before 1970.
        Self::build(parsed.timestamp_micros(), zone)
    }
    /// Rebuilds a stored timestamp from [`Timestamp::micros`] and [`Timestamp::stored_offset`].
    pub(crate) fn from_stored(micros: i64, offset: Option<i32>) -> Result<Self, Error> {
        let zone = match offset {
            None => Zone::Utc,
            // RFC 3339 writes whole minutes, at most 23:59 either way.
            Some(s) if s % 60 == 0 && s.unsigned_abs() < 86_400 => Zone::Offset(s),
            Some(_) => return Err(invalid()),
        };
        Self::build(micros, zone)
    }
    /// The written offset in seconds east of UTC, or `None` for `Z` (which is not `+00:00`).
    pub(crate) fn stored_offset(&self) -> Option<i32> {
        match self.zone {
            Zone::Utc => None,
            Zone::Offset(seconds) => Some(seconds),
        }
    }
    fn build(micros: i64, zone: Zone) -> Result<Self, Error> {
        if !(MIN_MICROS..=MAX_MICROS).contains(&micros) {
            return Err(invalid());
        }
        let candidate = Self { micros, zone };
        // The local rendering must also stay within years 0000 to 9999.
        candidate.local().ok_or_else(invalid)?;
        Ok(candidate)
    }
    fn local(&self) -> Option<NaiveDateTime> {
        let utc = DateTime::<Utc>::from_timestamp_micros(self.micros)?.naive_utc();
        let local =
            utc.checked_add_signed(TimeDelta::try_seconds(i64::from(self.offset_seconds()))?)?;
        (0..=9999)
            .contains(&chrono::Datelike::year(&local))
            .then_some(local)
    }
    /// Microseconds since the Unix epoch, UTC. The canonical value.
    pub fn micros(&self) -> i64 {
        self.micros
    }
    /// Seconds east of UTC that the wire form is written in; `0` for `Z`.
    pub fn offset_seconds(&self) -> i32 {
        match self.zone {
            Zone::Utc => 0,
            Zone::Offset(seconds) => seconds,
        }
    }
}

impl fmt::Display for Timestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let local = self.local().ok_or(fmt::Error)?;
        write!(f, "{}", local.format("%Y-%m-%dT%H:%M:%S"))?;
        let fraction = self.micros.rem_euclid(1_000_000);
        if fraction != 0 {
            let digits = format!("{fraction:06}");
            write!(f, ".{}", digits.trim_end_matches('0'))?;
        }
        match self.zone {
            Zone::Utc => f.write_str("Z"),
            Zone::Offset(seconds) => {
                let sign = if seconds < 0 { '-' } else { '+' };
                let minutes = seconds.unsigned_abs() / 60;
                write!(f, "{sign}{:02}:{:02}", minutes / 60, minutes % 60)
            }
        }
    }
}

impl Serialize for Timestamp {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}
impl<'de> Deserialize<'de> for Timestamp {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::parse(&text).map_err(|_| serde::de::Error::custom("invalid RFC 3339 timestamp"))
    }
}
