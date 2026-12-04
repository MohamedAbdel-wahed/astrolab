//! Core-side resolution of a spec's time window (semantics section 16, decisions A3, A8, A10,
//! A13). **Resolution only**: this module turns `time` into the absolute range a query will
//! scan. It buckets no rows and executes nothing.
//!
//! The core is the only time authority (D16): adapters pass `{"last":{"days":30}}` and an IANA
//! zone name and never perform calendar or timezone arithmetic.
//!
//! # Rules, exactly as section 16 states them
//!
//! * `to` is `now` floored to `cache.resolution` seconds (default 60, `0` disables flooring).
//! * `bucket` set **and** its unit matches the `last` unit (`minutes`/`minute`, `hours`/`hour`,
//!   `days`/`day`, `weeks`/`week`, `months`/`month`):
//!   `from = start_of_bucket(to, tz) - (N - 1) * step`, so `last: {days: 30}` with daily buckets
//!   is today plus the previous 29 full calendar days.
//! * `bucket` is `none`: `from = to - N units`.
//! * units differ: `from = start_of_bucket(to - N units, tz)`.
//! * `days`, `weeks` and `months` subtract **calendar** units in `tz`; `hours` and `minutes`
//!   subtract exact durations. `months` clamps to the end of a shorter month.
//!
//! # Rules this module had to choose, because section 16 does not say
//!
//! * **Ambiguous local time** (a DST fall-back repeats a wall-clock hour): the **earlier** of the
//!   two instants, i.e. the first occurrence, before the clocks went back. Deterministic and
//!   independent of the host.
//! * **Nonexistent local time** (a spring-forward gap): the instant the gap is skipped to, i.e.
//!   the wall-clock time shifted forward by the length of the gap. This is the rule semantics
//!   section 1 states for `from`/`to`; for a midnight that falls in a gap it is the transition
//!   instant itself.
//! * **Sub-day bucket starts** (`minute`, `five_minutes`, `fifteen_minutes`, `hour`) are the
//!   local wall-clock boundary computed with the offset in force at the instant being truncated,
//!   so in a repeated fall-back hour each of the two hours truncates to its own start.
//! * A window whose `from` equals `to` (exactly on a bucket boundary with `N = 1`) is **empty,
//!   not an error**: a valid spec must not fail in one particular second of the day.
//!
//! The resolved range is returned as [`EffectiveWindow`], rendered in UTC (`Z`), matching
//! `meta.effective_window` in the conformance fixtures.
use crate::{
    Error,
    clock::Clock,
    error::SpecIssue,
    result::EffectiveWindow,
    spec::{RelativeWindow, Time, TimeBucket, TimeWeekStart, TimeWindow},
    timestamp::Timestamp,
};
use chrono::{
    Datelike, Days, LocalResult, Months, NaiveDate, NaiveDateTime, NaiveTime, Offset, TimeDelta,
    TimeZone, Timelike,
};
use chrono_tz::Tz;

fn range_error() -> Error {
    Error::SpecInvalid {
        issue: SpecIssue::TimeRange,
    }
}

/// Resolves `time` to the absolute range it denotes. An absolute window is returned as written
/// (in UTC); a relative one is resolved against `clock` and `resolution_seconds`, which is
/// `cache.resolution` from configuration (`0` disables flooring).
pub fn resolve(
    time: &Time,
    resolution_seconds: u64,
    clock: &dyn Clock,
) -> Result<EffectiveWindow, Error> {
    let (from, to) = match &time.window {
        TimeWindow::Absolute { from, to } => (
            Timestamp::parse(from).map_err(|_| range_error())?.micros(),
            Timestamp::parse(to).map_err(|_| range_error())?.micros(),
        ),
        TimeWindow::Relative(last) => {
            let tz: Tz = time.timezone.parse().map_err(|_| Error::SpecInvalid {
                issue: SpecIssue::Timezone,
            })?;
            let to = floor_now(clock.now_micros(), resolution_seconds)?;
            let from = resolve_from(to, *last, time.bucket, time.week_start, tz)?;
            (from, to)
        }
    };
    Ok(EffectiveWindow {
        from: Timestamp::from_micros(from).map_err(|_| range_error())?,
        to: Timestamp::from_micros(to).map_err(|_| range_error())?,
    })
}

/// `now` floored (towards negative infinity) to a multiple of `resolution_seconds` since the
/// epoch. `0` returns `now` unchanged.
fn floor_now(now: i64, resolution_seconds: u64) -> Result<i64, Error> {
    if resolution_seconds == 0 {
        return Ok(now);
    }
    let step = i64::try_from(resolution_seconds)
        .ok()
        .and_then(|s| s.checked_mul(1_000_000))
        .ok_or(Error::SpecInvalid {
            issue: SpecIssue::Configuration,
        })?;
    now.checked_sub(now.rem_euclid(step))
        .ok_or_else(range_error)
}

fn matches_unit(last: RelativeWindow, bucket: TimeBucket) -> bool {
    matches!(
        (last, bucket),
        (RelativeWindow::Minutes(_), TimeBucket::Minute)
            | (RelativeWindow::Hours(_), TimeBucket::Hour)
            | (RelativeWindow::Days(_), TimeBucket::Day)
            | (RelativeWindow::Weeks(_), TimeBucket::Week)
            | (RelativeWindow::Months(_), TimeBucket::Month)
    )
}

fn resolve_from(
    to: i64,
    last: RelativeWindow,
    bucket: TimeBucket,
    week_start: TimeWeekStart,
    tz: Tz,
) -> Result<i64, Error> {
    if bucket == TimeBucket::None {
        return subtract(to, last, tz);
    }
    if !matches_unit(last, bucket) {
        return start_of_bucket(subtract(to, last, tz)?, bucket, week_start, tz);
    }
    // Units match: the start of the current bucket, then N - 1 whole buckets back.
    let back = i64::from(unit_count(last) - 1);
    match last {
        RelativeWindow::Minutes(_) => exact(start_of_bucket(to, bucket, week_start, tz)?, 60, back),
        RelativeWindow::Hours(_) => {
            exact(start_of_bucket(to, bucket, week_start, tz)?, 3_600, back)
        }
        RelativeWindow::Days(_) => {
            let date = local(to, tz)?.date();
            midnight(date.checked_sub_days(Days::new(back as u64)), tz)
        }
        RelativeWindow::Weeks(_) => {
            let first = week_first_day(local(to, tz)?.date(), week_start);
            midnight(
                first.and_then(|d| d.checked_sub_days(Days::new(back as u64 * 7))),
                tz,
            )
        }
        RelativeWindow::Months(_) => {
            let first = local(to, tz)?.date().with_day(1).ok_or_else(range_error)?;
            midnight(first.checked_sub_months(Months::new(back as u32)), tz)
        }
    }
}

fn unit_count(last: RelativeWindow) -> u32 {
    match last {
        RelativeWindow::Minutes(n)
        | RelativeWindow::Hours(n)
        | RelativeWindow::Days(n)
        | RelativeWindow::Weeks(n)
        | RelativeWindow::Months(n) => n,
    }
}

/// `instant - count * seconds` as an exact duration.
fn exact(instant: i64, seconds: i64, count: i64) -> Result<i64, Error> {
    count
        .checked_mul(seconds)
        .and_then(|s| s.checked_mul(1_000_000))
        .and_then(|d| instant.checked_sub(d))
        .ok_or_else(range_error)
}

/// `instant - N units`: calendar units in `tz` for days, weeks and months, exact for the rest.
fn subtract(instant: i64, last: RelativeWindow, tz: Tz) -> Result<i64, Error> {
    let n = i64::from(unit_count(last));
    match last {
        RelativeWindow::Minutes(_) => exact(instant, 60, n),
        RelativeWindow::Hours(_) => exact(instant, 3_600, n),
        RelativeWindow::Days(_) | RelativeWindow::Weeks(_) => {
            let days = if matches!(last, RelativeWindow::Weeks(_)) {
                n * 7
            } else {
                n
            };
            let shifted = local(instant, tz)?.checked_sub_days(Days::new(days as u64));
            instant_of_local(shifted.ok_or_else(range_error)?, tz)
        }
        RelativeWindow::Months(_) => {
            // chrono clamps to the end of a shorter month: 31 March - 1 month = 28/29 February.
            let shifted = local(instant, tz)?.checked_sub_months(Months::new(n as u32));
            instant_of_local(shifted.ok_or_else(range_error)?, tz)
        }
    }
}

/// The wall-clock time at `micros` in `tz`.
fn local(micros: i64, tz: Tz) -> Result<NaiveDateTime, Error> {
    let utc = chrono::DateTime::from_timestamp_micros(micros)
        .ok_or_else(range_error)?
        .naive_utc();
    let offset = tz.offset_from_utc_datetime(&utc).fix().local_minus_utc();
    utc.checked_add_signed(TimeDelta::seconds(i64::from(offset)))
        .ok_or_else(range_error)
}

fn offset_seconds(micros: i64, tz: Tz) -> Result<i64, Error> {
    let utc = chrono::DateTime::from_timestamp_micros(micros).ok_or_else(range_error)?;
    Ok(i64::from(
        tz.offset_from_utc_datetime(&utc.naive_utc())
            .fix()
            .local_minus_utc(),
    ))
}

/// Maps a wall-clock time to an instant. Ambiguous (repeated) time takes the **earlier**
/// instant; a nonexistent time is shifted forward by the length of the gap.
fn instant_of_local(naive: NaiveDateTime, tz: Tz) -> Result<i64, Error> {
    match tz.from_local_datetime(&naive) {
        LocalResult::Single(dt) => Ok(dt.timestamp_micros()),
        LocalResult::Ambiguous(earlier, _later) => Ok(earlier.timestamp_micros()),
        LocalResult::None => {
            // Inside a gap. The offset in force *before* the gap, applied to the wall-clock time,
            // lands on the same wall-clock reading shifted forward by the gap. Transitions are
            // months apart, so the offset 24 hours earlier is the pre-gap offset.
            let probe = naive
                .checked_sub_signed(TimeDelta::hours(24))
                .ok_or_else(range_error)?;
            let before = i64::from(tz.offset_from_utc_datetime(&probe).fix().local_minus_utc());
            Ok(naive.and_utc().timestamp_micros() - before * 1_000_000)
        }
    }
}

pub(crate) fn midnight(date: Option<NaiveDate>, tz: Tz) -> Result<i64, Error> {
    let date = date.ok_or_else(range_error)?;
    instant_of_local(date.and_time(NaiveTime::MIN), tz)
}

fn week_first_day(date: NaiveDate, week_start: TimeWeekStart) -> Option<NaiveDate> {
    let back = match week_start {
        TimeWeekStart::Monday => date.weekday().num_days_from_monday(),
        TimeWeekStart::Sunday => date.weekday().num_days_from_sunday(),
    };
    date.checked_sub_days(Days::new(u64::from(back)))
}

/// The instant at which the `bucket` containing `micros` begins, in `tz`.
pub fn start_of_bucket(
    micros: i64,
    bucket: TimeBucket,
    week_start: TimeWeekStart,
    tz: Tz,
) -> Result<i64, Error> {
    let wall = local(micros, tz)?;
    let date = wall.date();
    match bucket {
        TimeBucket::None => Ok(micros),
        TimeBucket::Minute
        | TimeBucket::FiveMinutes
        | TimeBucket::FifteenMinutes
        | TimeBucket::Hour => {
            let minute = match bucket {
                TimeBucket::Minute => wall.minute(),
                TimeBucket::FiveMinutes => wall.minute() - wall.minute() % 5,
                TimeBucket::FifteenMinutes => wall.minute() - wall.minute() % 15,
                _ => 0,
            };
            let truncated = date
                .and_hms_opt(wall.hour(), minute, 0)
                .ok_or_else(range_error)?;
            // Truncate on the wall clock, but undo it with the offset in force *now*, so in a
            // repeated fall-back hour each occurrence truncates to its own start.
            Ok(truncated.and_utc().timestamp_micros() - offset_seconds(micros, tz)? * 1_000_000)
        }
        TimeBucket::Day => midnight(Some(date), tz),
        TimeBucket::Week => midnight(week_first_day(date, week_start), tz),
        TimeBucket::Month => midnight(date.with_day(1), tz),
        TimeBucket::Quarter => {
            let month = date.month0() - date.month0() % 3 + 1;
            midnight(NaiveDate::from_ymd_opt(date.year(), month, 1), tz)
        }
        TimeBucket::Year => midnight(NaiveDate::from_ymd_opt(date.year(), 1, 1), tz),
    }
}
