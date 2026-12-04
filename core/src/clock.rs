//! The injectable clock (decision A10).
//!
//! The core never reads the wall clock directly: a relative window (`time.last`, semantics
//! section 16) needs a `now`, and a conformance fixture with a wall-clock `now` is not
//! reproducible. Everything that needs the time takes a [`Clock`]; only [`SystemClock`] touches
//! `std::time::SystemTime`. Tests and the conformance runner inject [`FixedClock`], which is how
//! a fixture's `now = "..."` reaches the core.
use crate::{Error, error::SpecIssue, timestamp::Timestamp};
use std::time::{SystemTime, UNIX_EPOCH};

/// A source of "now", as `i64` microseconds since the Unix epoch, UTC (decision D17).
pub trait Clock: Send + Sync {
    /// The current instant.
    fn now_micros(&self) -> i64;
}

/// The default clock: the host's system time. The only place the core reads the wall clock.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_micros(&self) -> i64 {
        match SystemTime::now().duration_since(UNIX_EPOCH) {
            Ok(after) => i64::try_from(after.as_micros()).unwrap_or(i64::MAX),
            Err(before) => i64::try_from(before.duration().as_micros()).map_or(i64::MIN, |m| -m),
        }
    }
}

/// A clock frozen at one instant, for tests and conformance fixtures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FixedClock(i64);

impl FixedClock {
    /// Freezes the clock at `micros` since the Unix epoch.
    pub const fn from_micros(micros: i64) -> Self {
        Self(micros)
    }
    /// Freezes the clock at an RFC 3339 instant, e.g. a fixture's `now = "2026-12-04T09:30:17Z"`.
    /// Sub-microsecond digits are floored.
    pub fn parse(rfc3339: &str) -> Result<Self, Error> {
        Timestamp::parse(rfc3339)
            .map(|t| Self(t.micros()))
            .map_err(|_| Error::SpecInvalid {
                issue: SpecIssue::TimeRange,
            })
    }
}

impl Clock for FixedClock {
    fn now_micros(&self) -> i64 {
        self.0
    }
}

/// Starts a monotonic resource timer. Query time comes from `Clock`; elapsed runtime never does.
pub(crate) fn monotonic_start() -> std::time::Instant {
    std::time::Instant::now()
}
