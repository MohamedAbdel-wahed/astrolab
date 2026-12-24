//! The time axis of a chart. The core returns only the buckets that have rows; a chart that left
//! the others out would draw a quiet week as if it had not happened.
use astrolab::{spec::TimeBucket, timestamp::Timestamp};
use chrono::{DateTime, Days, Months, NaiveDateTime, TimeDelta, TimeZone, Utc};
use chrono_tz::Tz;

use super::format::instant;

const MAX_POINTS: usize = 750;

pub(crate) type Point = DateTime<Tz>;

/// Every bucket of the window, in order. The rows' own buckets if the window cannot be filled in.
pub(crate) fn buckets(
    present: &[Timestamp],
    bucket: TimeBucket,
    zone: Tz,
    window: Option<(Timestamp, Timestamp)>,
) -> Vec<Point> {
    let mut rows: Vec<Point> = present
        .iter()
        .map(|&at| instant(at).with_timezone(&zone))
        .collect();
    rows.sort_unstable();
    rows.dedup();
    let (Some(&first), Some((from, to))) = (rows.first(), window) else {
        return rows;
    };
    let (from, to) = (instant(from), instant(to));

    let mut points = vec![first];
    // The first bucket can begin before the window does.
    let mut n = 1;
    while points.last().is_some_and(|&at| at > from) {
        let Some(at) = step(first, bucket, -n) else {
            return rows;
        };
        points.push(at);
        n += 1;
        if points.len() > MAX_POINTS {
            return rows;
        }
    }
    points.reverse();
    n = 1;
    loop {
        let Some(next) = step(first, bucket, n) else {
            return rows;
        };
        if next >= to {
            break;
        }
        points.push(next);
        n += 1;
        if points.len() > MAX_POINTS {
            return rows;
        }
    }

    // Every row must have its place. If one does not, the rows are right and this is wrong.
    match rows.iter().all(|row| points.binary_search(row).is_ok()) {
        true => points,
        false => rows,
    }
}

pub(crate) fn label(at: &Point, bucket: TimeBucket) -> String {
    use TimeBucket as B;
    let pattern = match bucket {
        B::Minute | B::FiveMinutes | B::FifteenMinutes | B::Hour => "%H:%M",
        B::Month | B::Quarter => "%b %Y",
        B::Year => "%Y",
        _ => "%-d %b",
    };
    at.format(pattern).to_string()
}

pub(crate) fn long_label(at: &Point, bucket: TimeBucket) -> String {
    use TimeBucket as B;
    let pattern = match bucket {
        B::Minute | B::FiveMinutes | B::FifteenMinutes | B::Hour => "%a %-d %b, %H:%M",
        B::Month | B::Quarter => "%B %Y",
        B::Year => "%Y",
        _ => "%a %-d %b %Y",
    };
    at.format(pattern).to_string()
}

/// The bucket `n` steps from `at`; `None` past the ends of the calendar.
pub(crate) fn step(at: Point, bucket: TimeBucket, n: i64) -> Option<Point> {
    use TimeBucket as B;
    let count = n.unsigned_abs();
    // Real time, so an hour that a clock change skips or repeats is neither lost nor doubled.
    let real = |minutes: i64| {
        let delta = TimeDelta::try_minutes(n.checked_mul(minutes)?)?;
        at.checked_add_signed(delta)
    };
    let local = at.naive_local();
    let days = |days: u64| match n < 0 {
        true => local.checked_sub_days(Days::new(days)),
        false => local.checked_add_days(Days::new(days)),
    };
    // A day past the end of a shorter month becomes its last day.
    let months = |months: u64| {
        let months = Months::new(u32::try_from(months).ok()?);
        match n < 0 {
            true => local.checked_sub_months(months),
            false => local.checked_add_months(months),
        }
    };
    let calendar = match bucket {
        B::Minute => return real(1),
        B::FiveMinutes => return real(5),
        B::FifteenMinutes => return real(15),
        B::Hour => return real(60),
        B::Week => days(count.checked_mul(7)?),
        B::Month => months(count),
        B::Quarter => months(count.checked_mul(3)?),
        B::Year => months(count.checked_mul(12)?),
        B::Day | B::None => days(count),
    };
    resolve(at.timezone(), calendar?)
}

/// A local time as an instant. Skipped by a clock change: the first that exists after it.
fn resolve(zone: Tz, local: NaiveDateTime) -> Option<Point> {
    zone.from_local_datetime(&local).earliest().or_else(|| {
        let later = local.checked_add_signed(TimeDelta::hours(1))?;
        zone.from_local_datetime(&later).earliest()
    })
}

/// The instant of a point, for a link.
#[allow(dead_code)]
pub(crate) fn utc(at: &Point) -> String {
    at.with_timezone(&Utc)
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> Timestamp {
        Timestamp::parse(text).unwrap()
    }

    #[test]
    fn steps_over_a_clock_change_without_losing_or_doubling_a_bucket() {
        // Cairo sets its clocks forward at midnight on 24 April 2026, back on 30 October.
        for (bucket, row, from, to, count) in [
            (
                TimeBucket::Day,
                "2026-04-22T00:00:00+02:00",
                "2026-04-21T22:00:00Z",
                "2026-04-26T21:00:00Z",
                5,
            ),
            (
                TimeBucket::Day,
                "2026-11-01T00:00:00+02:00",
                "2026-10-28T21:00:00Z",
                "2026-11-01T22:00:00Z",
                4,
            ),
            (
                TimeBucket::Hour,
                "2026-10-29T20:00:00+03:00",
                "2026-10-29T17:00:00Z",
                "2026-10-30T01:00:00Z",
                8,
            ),
        ] {
            let zone = "Africa/Cairo".parse().unwrap();
            let points = buckets(&[at(row)], bucket, zone, Some((at(from), at(to))));
            assert_eq!(points.len(), count, "{row}");
            assert!(points.windows(2).all(|pair| pair[0] < pair[1]), "{row}");
        }
    }

    #[test]
    fn keeps_the_rows_when_the_window_cannot_be_filled_in() {
        let window = Some((at("2026-01-01T00:00:00Z"), at("2026-12-01T00:00:00Z")));
        let may = at("2026-05-01T00:00:00Z");
        assert_eq!(
            buckets(&[may], TimeBucket::Minute, Tz::UTC, window).len(),
            1
        );
        let two = [may, at("2026-05-01T07:00:00Z")];
        assert_eq!(buckets(&two, TimeBucket::Day, Tz::UTC, window).len(), 2);
        assert!(buckets(&[], TimeBucket::Day, Tz::UTC, window).is_empty());
    }

    #[test]
    fn labels_by_the_size_of_the_bucket() {
        let points = buckets(
            &[at("2026-12-01T00:00:00Z")],
            TimeBucket::Day,
            Tz::UTC,
            None,
        );
        assert_eq!(label(&points[0], TimeBucket::Day), "1 Dec");
        assert_eq!(long_label(&points[0], TimeBucket::Day), "Tue 1 Dec 2026");
        assert_eq!(label(&points[0], TimeBucket::Hour), "00:00");
        assert_eq!(long_label(&points[0], TimeBucket::Month), "December 2026");
        assert_eq!(utc(&points[0]), "2026-12-01T00:00:00Z");
    }
}
