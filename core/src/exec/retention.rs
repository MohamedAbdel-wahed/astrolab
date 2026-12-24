use super::{FirstSeenIndex, Row, aggregate::Buckets, funnel::ratio, value::*};
use crate::{
    Error,
    limits::runtime::Budget,
    plan::{Plan, Rows, predicate::Diagnostics},
    result::Value,
    spec::*,
};
use chrono::{DateTime, Days, NaiveDate, Utc};
use std::collections::{BTreeMap, BTreeSet, HashSet};
fn date(t: i64, tz: chrono_tz::Tz) -> Result<NaiveDate, Error> {
    Ok(DateTime::<Utc>::from_timestamp_micros(t)
        .ok_or(Error::AnalysisUnsupported)?
        .with_timezone(&tz)
        .date_naive())
}

pub(crate) fn retention(
    p: &Plan,
    q: &Retention,
    index: Option<&dyn FirstSeenIndex>,
    b: &mut Budget,
    d: &mut Diagnostics,
) -> Result<(Vec<Row>, crate::parsers::ParseStats, u64), Error> {
    if index.is_none() && (!p.has_history() || p.history_pruned()) {
        return Err(Error::FirstSeenUnavailable);
    }
    let tz = p
        .spec
        .time
        .timezone
        .parse()
        .map_err(|_| Error::AnalysisUnsupported)?;
    let mut identities = Names::default();
    // By the identity's number: its earliest cohort event the query matches, for now a candidate.
    let mut earliest: Vec<Option<i64>> = Vec::new();
    let mut returns: HashSet<(u32, NaiveDate)> = HashSet::new();
    let mut days = Buckets::new(TimeBucket::Day, p.spec.time.week_start, tz);
    // The local day of the row in hand, by its start.
    let mut today: Option<(i64, NaiveDate)> = None;
    // By the identity's number: the last day it is known to have returned on. Events come nearly
    // in order, so this answers for most of them.
    let mut latest: Vec<Option<NaiveDate>> = Vec::new();
    let mut skipped = 0;
    let mut seen = |number: u32, (joins, returned): (bool, bool), at: i64, b: &mut Budget| {
        let slot = number as usize;
        if earliest.len() <= slot {
            earliest.push(None);
            latest.push(None);
        }
        if joins {
            let first = &mut earliest[slot];
            if first.is_none() {
                b.state(0)?;
            }
            *first = Some(first.map_or(at, |t| t.min(at)));
        }
        if returned {
            let start = days.start_of(at)?;
            let day = match today {
                Some((known, day)) if known == start => day,
                _ => date(at, tz)?,
            };
            today = Some((start, day));
            if latest[slot] != Some(day) {
                latest[slot] = Some(day);
                if returns.insert((number, day)) {
                    // Eight bytes each, in a table that may be half empty and is copied to grow.
                    b.state(32)?;
                }
            }
        }
        Ok::<(), Error>(())
    };
    // The name, and its places in `earliest` and `latest` while those lists grow.
    const NAMED: u64 = 256 + 128 + 48 + 24;
    let stats = p.scan_rows(b, d, |rows, b, _| {
        let batch = match rows {
            Rows::Records(batch) => batch,
            Rows::Steps(chunk) => {
                skipped += chunk.skipped;
                for (id, step) in chunk.iter() {
                    let number =
                        identities.number_text(id, || b.reserve(NAMED + 64 + id.len() as u64))?;
                    let kind = (step.steps & 1 != 0, step.steps & 2 != 0);
                    seen(number, kind, step.timestamp, b)?;
                }
                return Ok(());
            }
        };
        for row in batch {
            let id = row.get(q.identity.as_str());
            if id.is_null() {
                skipped += 1;
                continue;
            }
            let event = row.get("event").as_str();
            let joins = event == Some(q.cohort_event.as_str());
            let returned =
                event == Some(q.return_event.as_ref().unwrap_or(&q.cohort_event).as_str());
            if !joins && !returned {
                continue;
            }
            let number =
                identities.number(id, || b.reserve(NAMED + crate::plan::record_bytes(id)))?;
            seen(number, (joins, returned), row.timestamp, b)?;
        }
        Ok(())
    })?;
    drop(latest);
    // A candidate is a member only if its event is in the window and nothing is older than it.
    let mut members: BTreeMap<Key, i64> = BTreeMap::new();
    for (id, number) in identities.iter() {
        if let Some(ts) = earliest[number as usize]
            && (p.window.from.micros()..p.window.to.micros()).contains(&ts)
        {
            b.reserve(group_bytes(std::slice::from_ref(&id)))?;
            members.insert(id, ts);
        }
    }
    drop(earliest);
    match index {
        Some(index) => {
            let mut older = Vec::new();
            for (i, (id, earliest)) in members.iter().enumerate() {
                if i % crate::plan::BATCH_ROWS == 0 {
                    b.check()?;
                }
                let first = index
                    .first_seen(&q.cohort_event, &q.identity, &id.0)
                    .ok_or(Error::FirstSeenUnavailable)?
                    .micros();
                if first != *earliest {
                    older.push(id.clone());
                }
            }
            for id in older {
                members.remove(&id);
            }
        }
        None if !members.is_empty() => drop_older(p, q, &mut members, b)?,
        None => {}
    }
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
        let number = identities.get(&id.0);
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
                if number.is_some_and(|number| returns.contains(&(number, target))) {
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

/// Removes the candidates the store holds an earlier cohort event of, whatever the query's filter
/// or the money policy says of it: the index first, then what the index does not cover.
fn drop_older(
    p: &Plan,
    q: &Retention,
    members: &mut BTreeMap<Key, i64>,
    b: &mut Budget,
) -> Result<(), Error> {
    let (event, identity) = (q.cohort_event.as_str(), q.identity.as_str());
    // The index holds strings, which is all the three identity columns can be.
    let mut held = 0;
    let mut values = BTreeSet::new();
    for id in members.keys() {
        if let Some(value) = id.0.as_str() {
            // The copy asked for, and the answer's entry.
            let bytes = 160 + value.len() as u64;
            b.reserve(bytes)?;
            held += bytes;
            values.insert(value.to_owned());
        }
    }
    if let Some(found) = p.indexed_first_seen(event, identity, &values, b)? {
        for (value, first) in found {
            let id = Key(serde_json::Value::String(value.to_owned()));
            if members.get(&id).is_some_and(|m| first.micros() < *m) {
                members.remove(&id);
            }
        }
    }
    drop(values);
    b.release(held);
    p.history(event, identity, b, &mut |value, ts| {
        let id = Key(value.clone());
        if members.get(&id).is_some_and(|m| ts < *m) {
            members.remove(&id);
        }
    })
}
