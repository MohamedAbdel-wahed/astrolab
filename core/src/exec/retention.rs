use super::{FirstSeenIndex, Row, funnel::ratio, value::*};
use crate::{
    Error,
    limits::runtime::Budget,
    plan::{Plan, predicate::Diagnostics},
    result::Value,
    spec::*,
};
use chrono::{DateTime, Days, NaiveDate, Utc};
use std::collections::{BTreeMap, BTreeSet};
fn date(t: i64, tz: chrono_tz::Tz) -> Result<NaiveDate, Error> {
    Ok(DateTime::<Utc>::from_timestamp_micros(t)
        .ok_or(Error::AnalysisUnsupported)?
        .with_timezone(&tz)
        .date_naive())
}

pub(crate) fn retention(
    p: &Plan,
    q: &Retention,
    index: &dyn FirstSeenIndex,
    b: &mut Budget,
    d: &mut Diagnostics,
) -> Result<(Vec<Row>, crate::parsers::ParseStats, u64), Error> {
    let tz = p
        .spec
        .time
        .timezone
        .parse()
        .map_err(|_| Error::AnalysisUnsupported)?;
    let mut members: BTreeMap<Key, i64> = BTreeMap::new();
    let mut returns: BTreeSet<(Key, NaiveDate)> = BTreeSet::new();
    let mut skipped = 0;
    let stats = p.scan(b, d, |batch, b, _| {
        for row in batch {
            let id = Key(row.get(q.identity.as_str()).clone());
            if id.0.is_null() {
                skipped += 1;
                continue;
            }
            let event = row.get("event").as_str();
            if event == Some(q.cohort_event.as_str()) {
                let first = index
                    .first_seen(&q.cohort_event, &q.identity, &id.0)
                    .ok_or(Error::FirstSeenUnavailable)?
                    .micros();
                if first == row.timestamp
                    && first >= p.window.from.micros()
                    && first < p.window.to.micros()
                    && !members.contains_key(&id)
                {
                    b.state(group_bytes(std::slice::from_ref(&id)) + 64)?;
                    members.insert(id.clone(), first);
                }
            }
            if event == Some(q.return_event.as_ref().unwrap_or(&q.cohort_event).as_str()) {
                let key = (id, date(row.timestamp, tz)?);
                if !returns.contains(&key) {
                    b.state(group_bytes(std::slice::from_ref(&key.0)) + 64)?;
                    returns.insert(key);
                }
            }
        }
        Ok(())
    })?;
    let grain = match q.cohort_bucket {
        RetentionCohortBucket::Day => TimeBucket::Day,
        RetentionCohortBucket::Week => TimeBucket::Week,
        RetentionCohortBucket::Month => TimeBucket::Month,
    };
    let mut groups: BTreeMap<(i64, u64), (i64, i64, bool)> = BTreeMap::new();
    let mut offsets = q.offsets.clone();
    offsets.sort_unstable();
    for (i, (id, first)) in members.iter().enumerate() {
        if i % crate::plan::BATCH_ROWS == 0 {
            b.check()?;
        }
        let cohort = crate::window::start_of_bucket(*first, grain, p.spec.time.week_start, tz)?;
        let first_day = date(*first, tz)?;
        for offset in &offsets {
            let target = first_day
                .checked_add_days(Days::new(*offset))
                .ok_or(Error::AnalysisUnsupported)?;
            let next = target
                .checked_add_days(Days::new(1))
                .ok_or(Error::AnalysisUnsupported)?;
            let mature = crate::window::midnight(Some(next), tz)? <= p.now;
            let key = (cohort, *offset);
            if !groups.contains_key(&key) {
                b.groups(groups.len() + 1)?;
                b.reserve(256)?;
                groups.insert(key, (0, 0, false));
            }
            let (size, returned, censored) = groups.get_mut(&key).expect("cohort offset");
            if mature {
                *size += 1;
                if returns.contains(&(id.clone(), target)) {
                    *returned += 1;
                }
            } else {
                *censored = true;
            }
        }
    }
    let mut rows = vec![];
    for ((cohort, offset), (size, returned, censored)) in groups {
        let mut row = Row::new();
        row.insert(
            Ident::new("cohort")?,
            Value::Timestamp(crate::timestamp::Timestamp::in_zone(cohort, tz)?),
        );
        row.insert(Ident::new("offset")?, Value::I64(offset as i64));
        row.insert(Ident::new("cohort_size")?, Value::I64(size));
        row.insert(Ident::new("returned")?, Value::I64(returned));
        row.insert(Ident::new("rate")?, ratio(returned, size));
        row.insert(Ident::new("censored")?, Value::Bool(censored));
        super::push_row(&mut rows, row, b)?;
    }
    Ok((rows, stats, skipped))
}
