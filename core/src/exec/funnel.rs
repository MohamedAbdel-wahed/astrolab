use super::{Row, value::*};
use crate::{
    Error,
    limits::runtime::Budget,
    plan::{
        Plan, Rows,
        predicate::{self, Diagnostics},
    },
    result::Value,
    spec::*,
};
use std::collections::BTreeMap;

/// What matching needs of an event. A funnel holds every event of its window until the scan ends,
/// so nothing else of the record is kept.
struct Event {
    timestamp: i64,
    ingest_seq: u64,
    identity: u32,
    /// An index of `Names`, replaced by the writer's rank once every writer is known.
    writer: u32,
    /// Bit `j` is set if the event matches step `j`.
    steps: u32,
    /// The group a funnel that starts here is counted in; only set on an event that can start one.
    group: u32,
}

/// Events are kept in this many lists, by identity: each grows and is sorted on its own.
const LISTS: usize = 64;

/// Adds to a list whose capacity is charged to the memory limit, both copies while it grows.
fn push(list: &mut Vec<Event>, event: Event, b: &mut Budget) -> Result<(), Error> {
    if list.len() == list.capacity() {
        const SIZE: u64 = std::mem::size_of::<Event>() as u64;
        let held = list.capacity();
        let more = (held / 2).max(8);
        b.reserve((held + more) as u64 * SIZE)?;
        list.reserve_exact(more);
        b.release(held as u64 * SIZE);
    }
    list.push(event);
    Ok(())
}

/// The number of a writer.
fn writer(writers: &mut BTreeMap<String, u32>, name: &str, b: &mut Budget) -> Result<u32, Error> {
    if let Some(number) = writers.get(name) {
        return Ok(*number);
    }
    b.reserve(256 + name.len() as u64)?;
    let number = next(writers.len())?;
    writers.insert(name.to_owned(), number);
    Ok(number)
}

pub(crate) fn funnel(
    p: &Plan,
    q: &Funnel,
    b: &mut Budget,
    d: &mut Diagnostics,
) -> Result<(Vec<Row>, crate::parsers::ParseStats, u64), Error> {
    let ds = q.group_by.as_deref().unwrap_or(&[]);
    let k = q.steps.len();
    let w = (q.within_seconds * 1_000_000) as i64;
    let to = p.window.to.micros();
    let mut events: Vec<Vec<Event>> = Vec::new();
    events.resize_with(LISTS, Vec::new);
    let mut identities = Names::default();
    let mut writers: BTreeMap<String, u32> = BTreeMap::new();
    let mut starts: BTreeMap<Vec<Key>, u32> = BTreeMap::new();
    let mut skipped = 0;
    let stats = p.scan_rows(b, d, |rows, b, d| {
        let batch = match rows {
            Rows::Records(batch) => batch,
            Rows::Steps(chunk) => {
                skipped += chunk.skipped;
                // The number of each of its writers, once an event that counts has it.
                let mut numbers = vec![None; chunk.writers.len()];
                for (id, step) in chunk.iter() {
                    let identity =
                        identities.number_text(id, || b.state(256 + 128 + 64 + id.len() as u64))?;
                    if step.steps == 0 {
                        continue;
                    }
                    let at = step.writer as usize;
                    let writer = match numbers[at] {
                        Some(number) => number,
                        None => *numbers[at].insert(writer(&mut writers, &chunk.writers[at], b)?),
                    };
                    let event = Event {
                        timestamp: step.timestamp,
                        ingest_seq: step.ingest_seq,
                        identity,
                        writer,
                        steps: step.steps,
                        group: 0,
                    };
                    push(&mut events[identity as usize % LISTS], event, b)?;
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
            let identity =
                identities.number(id, || b.state(256 + 128 + crate::plan::record_bytes(id)))?;
            // The scan has counted the type mismatches of these filters: `d` is not the query's.
            let name = row.get("event").as_str();
            let mut steps = 0;
            for (j, step) in q.steps.iter().enumerate() {
                if name == Some(step.event.as_str())
                    && step
                        .filter
                        .as_ref()
                        .is_none_or(|f| predicate::eval(f, &row, d))
                {
                    steps |= 1 << j;
                }
            }
            if steps == 0 {
                continue;
            }
            let writer = writer(&mut writers, &row.writer_id, b)?;
            let mut group = 0;
            if steps & 1 == 1 && row.timestamp < to && !ds.is_empty() {
                let key = group_key(&row, ds);
                group = match starts.get(&key) {
                    Some(group) => *group,
                    None => {
                        b.reserve(group_bytes(&key))?;
                        let number = next(starts.len())?;
                        starts.insert(key, number);
                        number
                    }
                };
            }
            let event = Event {
                timestamp: row.timestamp,
                ingest_seq: row.ingest_seq,
                identity,
                writer,
                steps,
                group,
            };
            push(&mut events[identity as usize % LISTS], event, b)?;
        }
        Ok(())
    })?;
    drop(identities);
    // Writers are compared by name, which is the order of the map.
    let mut rank = vec![0; writers.len()];
    for (at, number) in writers.values().enumerate() {
        rank[*number as usize] = next(at)?;
    }
    // Counts by the number of the group; without dimensions there is the one group 0.
    b.reserve((starts.len() as u64 + 1) * (64 + k as u64 * 8))?;
    let mut counts: Vec<Vec<i64>> = vec![vec![]; starts.len().max(1)];
    let mut found = 0;
    // Only this vector is per-identity matching state.
    b.reserve(k as u64 * 32)?;
    let mut matching = LatestStarts::new(k);
    for list in &mut events {
        for event in list.iter_mut() {
            event.writer = rank[event.writer as usize];
        }
        // Unstable in-place sort has O(log n) stack, and the stored input is explicitly budgeted.
        list.sort_unstable_by_key(|e| (e.identity, e.timestamp, e.writer, e.ingest_seq));
        for own in list.chunk_by(|x, y| x.identity == y.identity) {
            matching.best.fill(None);
            for (at, event) in own.iter().enumerate() {
                if at % crate::plan::BATCH_ROWS == 0 {
                    b.check()?;
                }
                matching.advance(at, event.timestamp, w, event.timestamp < to, |j| {
                    event.steps >> j & 1 == 1
                });
            }
            if let Some((depth, start)) = matching.deepest() {
                let count = &mut counts[own[start].group as usize];
                if count.is_empty() {
                    found += 1;
                    b.groups(found)?;
                    *count = vec![0; k];
                }
                for n in &mut count[..=depth] {
                    *n += 1;
                }
            }
        }
    }
    drop(events);
    if ds.is_empty() {
        starts.insert(vec![], 0);
    }
    // In the order of the dimensions; a group no funnel started in has no counts.
    let mut groups: BTreeMap<Vec<Key>, Vec<i64>> = starts
        .into_iter()
        .map(|(key, number)| (key, std::mem::take(&mut counts[number as usize])))
        .filter(|(_, counts)| !counts.is_empty())
        .collect();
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
