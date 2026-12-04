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
    drop(identities);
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
    let mut matching = LatestStarts::new(k);
    let mut begin = 0;
    while begin < events.len() {
        matching.best.fill(None);
        let mut end = begin + 1;
        while end < events.len() && events[end].0 == events[begin].0 {
            end += 1;
        }
        for (at, (_, row)) in events.iter().enumerate().take(end).skip(begin) {
            if (at - begin) % crate::plan::BATCH_ROWS == 0 {
                b.check()?;
            }
            d.begin_row();
            matching.advance(
                at,
                row.timestamp,
                w,
                row.timestamp < p.window.to.micros(),
                |j| {
                    let step = &q.steps[j];
                    row.get("event").as_str() == Some(step.event.as_str())
                        && step
                            .filter
                            .as_ref()
                            .is_none_or(|f| predicate::eval(f, row, d))
                },
            );
            d.end_row();
        }
        if let Some((depth, start)) = matching.deepest() {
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

// The complete per-identity matching state: one optional start per step, never per event.
#[derive(Clone, Copy)]
struct Start {
    time: i64,
    index: usize,
}
struct LatestStarts {
    best: Vec<Option<Start>>,
}
impl LatestStarts {
    fn new(steps: usize) -> Self {
        Self {
            best: vec![None; steps],
        }
    }
    fn advance(
        &mut self,
        at: usize,
        time: i64,
        window: i64,
        anchor: bool,
        mut matches: impl FnMut(usize) -> bool,
    ) {
        for j in (0..self.best.len()).rev() {
            if !matches(j) {
                continue;
            }
            let start = if j == 0 {
                if !anchor {
                    continue;
                }
                Start { time, index: at }
            } else {
                let Some(start) = self.best[j - 1] else {
                    continue;
                };
                if time - start.time > window {
                    continue;
                }
                start
            };
            if self.best[j].is_none_or(|old| start.time > old.time) {
                self.best[j] = Some(start);
            }
        }
    }
    fn deepest(&self) -> Option<(usize, usize)> {
        self.best
            .iter()
            .rposition(Option::is_some)
            .map(|depth| (depth, self.best[depth].expect("reached step").index))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matching_heap_is_linear_in_steps_and_independent_of_events() {
        for k in [2, 8, 16] {
            for n in [32, 1024, 65536] {
                let info = allocation_counter::measure(|| {
                    let mut state = LatestStarts::new(k);
                    let mut comparisons = 0;
                    for at in 0..n {
                        state.advance(at, at as i64, n as i64, true, |j| {
                            comparisons += 1;
                            at % k == j
                        });
                    }
                    assert!(comparisons <= n * k);
                    assert_eq!(state.deepest().unwrap().0, k - 1);
                });
                assert_eq!(info.count_total, 1);
                assert_eq!(
                    info.bytes_max,
                    (k * std::mem::size_of::<Option<Start>>()) as u64
                );
                assert_eq!(info.bytes_current, 0);
                eprintln!("funnel k={k} n={n}: peak scratch={} bytes", info.bytes_max);
            }
        }
    }
}
