use super::{Row, value::*};
use crate::{
    Error,
    limits::runtime::Budget,
    plan::{
        Plan, Record,
        predicate::{self, Diagnostics},
    },
    result::Value,
    spec::*,
};
use std::collections::BTreeMap;

pub(crate) fn funnel(
    p: &Plan,
    q: &Funnel,
    b: &mut Budget,
    d: &mut Diagnostics,
) -> Result<(Vec<Row>, crate::parsers::ParseStats, u64), Error> {
    let mut events: Vec<(Key, Record)> = vec![];
    let mut identities = std::collections::BTreeSet::new();
    let mut skipped = 0;
    let stats = p.scan(b, d, |batch, b, _| {
        for row in batch {
            let id = Key(row.get(q.identity.as_str()).clone());
            if id.0.is_null() {
                skipped += 1;
                continue;
            }
            if !identities.contains(&id) {
                b.state(group_bytes(std::slice::from_ref(&id)))?;
                identities.insert(id.clone());
            }
            b.reserve(row.bytes() + group_bytes(std::slice::from_ref(&id)) + 128)?;
            events.push((id, row));
        }
        Ok(())
    })?;
    // Unstable in-place sort has O(log n) stack, and the stored input is explicitly budgeted.
    events.sort_unstable_by(|(a, x), (c, y)| {
        a.cmp(c).then_with(|| {
            (x.timestamp, &x.writer_id, x.ingest_seq).cmp(&(
                y.timestamp,
                &y.writer_id,
                y.ingest_seq,
            ))
        })
    });
    let ds = q.group_by.as_deref().unwrap_or(&[]);
    let k = q.steps.len();
    let w = (q.within_seconds * 1_000_000) as i64;
    let mut groups: BTreeMap<Vec<Key>, Vec<i64>> = BTreeMap::new();
    // Only this vector is per-identity matching state: K indices into immutable sorted input.
    b.reserve(k as u64 * 32)?;
    let mut best = vec![None::<usize>; k];
    let mut begin = 0;
    while begin < events.len() {
        best.fill(None);
        let mut end = begin + 1;
        while end < events.len() && events[end].0 == events[begin].0 {
            end += 1;
        }
        for at in begin..end {
            if (at - begin) % crate::plan::BATCH_ROWS == 0 {
                b.check()?;
            }
            let row = &events[at].1;
            d.begin_row();
            for j in (0..k).rev() {
                let step = &q.steps[j];
                if row.get("event").as_str() != Some(step.event.as_str()) {
                    continue;
                }
                if step
                    .filter
                    .as_ref()
                    .is_some_and(|f| !predicate::eval(f, row, d))
                {
                    continue;
                }
                let start = if j == 0 {
                    if row.timestamp >= p.window.to.micros() {
                        continue;
                    }
                    at
                } else {
                    let Some(start) = best[j - 1] else {
                        continue;
                    };
                    if row.timestamp - events[start].1.timestamp > w {
                        continue;
                    }
                    start
                };
                if best[j].is_none_or(|old| events[start].1.timestamp > events[old].1.timestamp) {
                    best[j] = Some(start);
                }
            }
            d.end_row();
        }
        if let Some(depth) = best.iter().rposition(Option::is_some) {
            let start = best[depth].expect("reached step");
            let key = group_key(&events[start].1, ds);
            if !groups.contains_key(&key) {
                b.groups(groups.len() + 1)?;
                b.reserve(group_bytes(&key) + k as u64 * 16)?;
                groups.insert(key.clone(), vec![0; k]);
            }
            for n in &mut groups.get_mut(&key).expect("inserted group")[..=depth] {
                *n += 1;
            }
        }
        begin = end;
    }
    if groups.is_empty() && ds.is_empty() {
        b.groups(1)?;
        groups.insert(vec![], vec![0; k]);
    }
    let mut rows = vec![];
    // Fixed natural order: step first, then deterministic dimension order.
    for j in 0..k {
        for (key, counts) in &groups {
            let mut row = Row::new();
            row.insert(Ident::new("step")?, Value::I64((j + 1) as i64));
            row.insert(
                Ident::new("event")?,
                Value::Str(q.steps[j].event.as_str().to_owned()),
            );
            row.insert(Ident::new("identities")?, Value::I64(counts[j]));
            row.insert(
                Ident::new("conversion_from_start")?,
                ratio(counts[j], counts[0]),
            );
            row.insert(
                Ident::new("conversion_from_previous")?,
                ratio(counts[j], counts[if j == 0 { 0 } else { j - 1 }]),
            );
            super::insert_dimensions(&mut row, key, ds, p)?;
            super::push_row(&mut rows, row, b)?;
        }
    }
    Ok((rows, stats, skipped))
}
pub(crate) fn ratio(n: i64, d: i64) -> Value {
    if d == 0 {
        Value::Null
    } else {
        Value::F64(n as f64 / d as f64)
    }
}
