use super::{
    Row,
    aggregate::{self, Groups},
    value::*,
};
use crate::{
    Error,
    limits::runtime::Budget,
    plan::{
        Plan, Record, measure_alias, measure_field, measure_filter,
        predicate::{self, Diagnostics},
    },
    result::Value,
    spec::*,
};
use serde_json::Value as Json;
use std::cmp::Ordering;
use std::collections::BTreeSet;

fn breach(v: &Value, q: &Threshold) -> bool {
    let ord = match v {
        Value::I64(i) | Value::Money { minor: i, .. } => {
            Some(crate::plan::predicate::number_cmp(&(*i).into(), &q.value))
        }
        Value::F64(f) => serde_json::Number::from_f64(*f)
            .map(|n| crate::plan::predicate::number_cmp(&n, &q.value)),
        _ => None,
    };
    ord.is_some_and(|o| match q.op {
        ThresholdOp::Gte => o != Ordering::Less,
        ThresholdOp::Gt => o == Ordering::Greater,
        ThresholdOp::Lte => o != Ordering::Greater,
        ThresholdOp::Lt => o == Ordering::Less,
    })
}
fn extreme(v: &Value, peak: &Value, q: &Threshold) -> bool {
    match q.op {
        ThresholdOp::Gte | ThresholdOp::Gt => compare(v, peak).is_gt(),
        _ => compare(v, peak).is_lt(),
    }
}
fn stamp(t: i64, p: &Plan) -> Result<Value, Error> {
    Ok(Value::Timestamp(crate::timestamp::Timestamp::in_zone(
        t,
        p.spec
            .time
            .timezone
            .parse()
            .map_err(|_| Error::AnalysisUnsupported)?,
    )?))
}

pub(crate) fn threshold(
    p: &Plan,
    q: &Threshold,
    b: &mut Budget,
    d: &mut Diagnostics,
) -> Result<(Vec<Row>, crate::parsers::ParseStats), Error> {
    match q.window_mode {
        ThresholdWindowMode::Tumbling => tumbling(p, q, b, d),
        ThresholdWindowMode::Sliding => sliding(p, q, b, d),
    }
}
fn tumbling(
    p: &Plan,
    q: &Threshold,
    b: &mut Budget,
    d: &mut Diagnostics,
) -> Result<(Vec<Row>, crate::parsers::ParseStats), Error> {
    let ds = q.group_by.as_deref().unwrap_or(&[]);
    let w = (q.window_seconds * 1_000_000) as i64;
    let mut groups = Groups::new();
    let stats = p.scan(b, d, |batch, b, d| {
        for row in batch {
            d.begin_row();
            let mut key = vec![Key(Json::from(row.timestamp.div_euclid(w) * w))];
            key.extend(group_key(&row, ds));
            groups.update(&key, std::slice::from_ref(&q.measure), &row, p, b, d)?;
            d.end_row();
        }
        Ok(())
    })?;
    let mut rows = vec![];
    for (key, acc) in &mut groups.states {
        b.check()?;
        let v = acc[0].finish(&q.measure)?;
        if !breach(&v, q) {
            continue;
        }
        let start = key[0].0.as_i64().expect("window key");
        let mut row = Row::new();
        row.insert(Ident::new("window_start")?, stamp(start, p)?);
        row.insert(Ident::new("window_end")?, stamp(start + w, p)?);
        super::insert_dimensions(&mut row, &key[1..], ds, p)?;
        row.insert(measure_alias(&q.measure).clone(), v);
        row.insert(Ident::new("breached")?, Value::Bool(true));
        super::push_row(&mut rows, row, b)?;
    }
    Ok((rows, stats))
}
/// Invertible count/sum state. No queue, multiset, or per-event auxiliary vector is allocated.
#[derive(Default)]
struct Running {
    count: i64,
    sum: ValueWrapper,
}
#[derive(Default)]
struct ValueWrapper(Option<Value>);
impl Running {
    fn admit(&mut self, v: Value, field: &Ident) -> Result<(), Error> {
        if v == Value::Null {
            return Ok(());
        }
        self.sum.0 = Some(aggregate::add(
            self.sum.0.as_ref().unwrap_or(&Value::Null),
            &v,
            field,
        )?);
        self.count += 1;
        Ok(())
    }
    fn retract(&mut self, v: Value, field: &Ident) -> Result<(), Error> {
        if v == Value::Null {
            return Ok(());
        }
        self.count -= 1;
        if self.count == 0 {
            self.sum.0 = None;
            return Ok(());
        }
        let overflow = || Error::ArithmeticOverflow {
            field: field.clone(),
        };
        let a = self.sum.0.take().expect("nonempty sum");
        self.sum.0 = Some(match (a, v) {
            (Value::I64(a), Value::I64(v)) => Value::I64(a.checked_sub(v).ok_or_else(overflow)?),
            (
                Value::Money {
                    minor: a,
                    currency,
                    scale,
                },
                Value::Money { minor: v, .. },
            ) => Value::Money {
                minor: a.checked_sub(v).ok_or_else(overflow)?,
                currency,
                scale,
            },
            (a, v) => aggregate::finite(
                aggregate::numeric(&a).expect("numeric sum")
                    - aggregate::numeric(&v).expect("numeric contribution"),
                field,
            )?,
        });
        Ok(())
    }
    fn value(&self) -> Value {
        self.sum.0.clone().unwrap_or(Value::Null)
    }
}
fn contribution(row: &Record, p: &Plan, m: &Measure, d: &mut Diagnostics) -> Result<Value, Error> {
    if measure_filter(m).is_some_and(|f| !predicate::eval(f, row, d)) {
        return Ok(Value::Null);
    }
    if matches!(m, Measure::Count { .. }) {
        return Ok(Value::I64(1));
    }
    let field = measure_field(m).expect("sum field");
    let j = row.get(field.as_str());
    if !j.is_null() && !j.is_number() {
        return Err(Error::NumericFieldRequired {
            field: field.clone(),
        });
    }
    from_json(j, money(&p.source_config).get(field))
}
fn sliding(
    p: &Plan,
    q: &Threshold,
    b: &mut Budget,
    d: &mut Diagnostics,
) -> Result<(Vec<Row>, crate::parsers::ParseStats), Error> {
    let ds = q.group_by.as_deref().unwrap_or(&[]);
    let mut events: Vec<(Vec<Key>, Record)> = vec![];
    let mut keys = BTreeSet::new();
    let stats = p.scan(b, d, |batch, b, _| {
        for row in batch {
            let key = group_key(&row, ds);
            if !keys.contains(&key) {
                b.groups(keys.len() + 1)?;
                b.state(group_bytes(&key))?;
                keys.insert(key.clone());
            }
            b.reserve(row.bytes() + group_bytes(&key) + 128)?;
            events.push((key, row));
        }
        Ok(())
    })?;
    drop(keys);
    events.sort_unstable_by(|(a, x), (c, y)| {
        a.cmp(c).then_with(|| {
            (x.timestamp, &x.writer_id, x.ingest_seq).cmp(&(
                y.timestamp,
                &y.writer_id,
                y.ingest_seq,
            ))
        })
    });
    let mut rows = vec![];
    let mut begin = 0;
    while begin < events.len() {
        let mut end = begin + 1;
        while end < events.len() && events[end].0 == events[begin].0 {
            end += 1;
        }
        let found = scan_window(&events[begin..end], q, b, |row, admitting| {
            if admitting {
                d.begin_row();
                let value = contribution(row, p, &q.measure, d)?;
                d.end_row();
                Ok(value)
            } else {
                contribution(row, p, &q.measure, &mut Diagnostics::default())
            }
        })?;
        if let Some(Breach {
            first,
            peak,
            end: peak_end,
        }) = found
        {
            let mut row = Row::new();
            super::insert_dimensions(&mut row, &events[begin].0, ds, p)?;
            for (name, t) in [
                ("first_breach_at", first),
                (
                    "peak_window_start",
                    peak_end - (q.window_seconds * 1_000_000) as i64,
                ),
                ("peak_window_end", peak_end),
            ] {
                row.insert(Ident::new(name)?, stamp(t, p)?);
            }
            row.insert(Ident::new("peak")?, peak);
            row.insert(Ident::new("breached")?, Value::Bool(true));
            super::push_row(&mut rows, row, b)?;
        }
        begin = end;
    }
    Ok((rows, stats))
}

struct Breach {
    first: i64,
    peak: Value,
    end: i64,
}

// Borrow the sorted input. The scan owns only two indices, an invertible accumulator,
// and three output scalars; it never copies contributions into an auxiliary container.
fn scan_window(
    events: &[(Vec<Key>, Record)],
    q: &Threshold,
    b: &Budget,
    mut value: impl FnMut(&Record, bool) -> Result<Value, Error>,
) -> Result<Option<Breach>, Error> {
    let w = (q.window_seconds * 1_000_000) as i64;
    let field = measure_field(&q.measure).unwrap_or(measure_alias(&q.measure));
    let mut left = 0;
    let mut running = Running::default();
    let mut found: Option<Breach> = None;
    for right in 0..events.len() {
        if right % crate::plan::BATCH_ROWS == 0 {
            b.check()?;
        }
        let t = events[right].1.timestamp;
        while left < right && events[left].1.timestamp <= t - w {
            running.retract(value(&events[left].1, false)?, field)?;
            left += 1;
        }
        running.admit(value(&events[right].1, true)?, field)?;
        let mut current = running.value();
        if matches!(q.measure, Measure::Count { .. }) && current == Value::Null {
            current = Value::I64(0);
        }
        if breach(&current, q) {
            match &mut found {
                None => {
                    found = Some(Breach {
                        first: t,
                        peak: current,
                        end: t,
                    })
                }
                Some(old) if extreme(&current, &old.peak, q) => {
                    old.peak = current;
                    old.end = t;
                }
                _ => {}
            }
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::limits::{CancellationToken, Limits};
    use serde_json::json;

    #[test]
    fn sliding_live_heap_is_independent_of_input_and_window_width() {
        for kind in ["count", "integer", "float", "money"] {
            for n in [32, 1024, 65536] {
                let measure = if kind == "count" {
                    json!({"fn":"count","as":"n"})
                } else {
                    json!({"fn":"sum","field":"v","as":"n"})
                };
                for window in [1, 86400] {
                    let q: Threshold = serde_json::from_value(json!({
                        "measure":measure,"window_seconds":window,"window_mode":"sliding",
                        "op":"gte","value":1
                    }))
                    .unwrap();
                    // Sorted input and query construction are deliberately outside the measured scan.
                    let events: Vec<_> = (0..n)
                        .map(|i| {
                            (
                                vec![],
                                Record {
                                    timestamp: i as i64 * 1_000_000,
                                    writer_id: String::new(),
                                    ingest_seq: i as u64,
                                    names: std::sync::Arc::from([]),
                                    values: Vec::new(),
                                    bytes: 0,
                                },
                            )
                        })
                        .collect();
                    let b = Budget::new(Limits::default(), CancellationToken::default());
                    let info = allocation_counter::measure(|| {
                        let mut admitted = 0;
                        let mut retracted = 0;
                        let found = scan_window(&events, &q, &b, |_, admitting| {
                            if admitting {
                                admitted += 1;
                            } else {
                                retracted += 1;
                            }
                            Ok(match kind {
                                "float" => Value::F64(1.0),
                                "money" => Value::Money {
                                    minor: 1,
                                    currency: "EGP".into(),
                                    scale: 2,
                                },
                                _ => Value::I64(1),
                            })
                        })
                        .unwrap();
                        assert!(found.is_some());
                        assert_eq!(admitted, n);
                        assert_eq!(retracted, if window == 1 { n - 1 } else { 0 });
                        assert!(admitted + retracted <= 2 * n);
                    });
                    assert_eq!(info.bytes_current, 0);
                    // Numeric JSON comparisons format a bounded-width scalar; money also clones
                    // its fixed currency code. Neither scratch allocation depends on event count.
                    assert!(info.bytes_max <= 128, "{kind}: {}", info.bytes_max);
                    eprintln!(
                        "sliding {kind} n={n} w={window}: peak scratch={} bytes",
                        info.bytes_max
                    );
                }
            }
        }
    }
}
