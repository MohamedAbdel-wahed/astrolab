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
            groups.update(key, std::slice::from_ref(&q.measure), &row, p, b, d)?;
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
    events.sort_unstable_by(|(a, x), (c, y)| {
        a.cmp(c).then_with(|| {
            (x.timestamp, &x.writer_id, x.ingest_seq).cmp(&(
                y.timestamp,
                &y.writer_id,
                y.ingest_seq,
            ))
        })
    });
    let w = (q.window_seconds * 1_000_000) as i64;
    let field = measure_field(&q.measure).unwrap_or(measure_alias(&q.measure));
    let mut rows = vec![];
    let mut begin = 0;
    while begin < events.len() {
        let mut end = begin + 1;
        while end < events.len() && events[end].0 == events[begin].0 {
            end += 1;
        }
        let mut left = begin;
        let mut running = Running::default();
        let mut first = None;
        let mut peak = None;
        let mut peak_end = 0;
        // Two pointers, running count/sum, and three output scalars are the entire scan state.
        for right in begin..end {
            if (right - begin) % crate::plan::BATCH_ROWS == 0 {
                b.check()?;
            }
            let t = events[right].1.timestamp;
            while left < right && events[left].1.timestamp <= t - w {
                let v = contribution(&events[left].1, p, &q.measure, &mut Diagnostics::default())?;
                running.retract(v, field)?;
                left += 1;
            }
            d.begin_row();
            let v = contribution(&events[right].1, p, &q.measure, d)?;
            d.end_row();
            running.admit(v, field)?;
            let mut value = running.value();
            if matches!(q.measure, Measure::Count { .. }) && value == Value::Null {
                value = Value::I64(0);
            }
            if breach(&value, q) {
                first.get_or_insert(t);
                if peak.as_ref().is_none_or(|old| extreme(&value, old, q)) {
                    peak = Some(value);
                    peak_end = t;
                }
            }
        }
        if let Some(t) = first {
            let mut row = Row::new();
            super::insert_dimensions(&mut row, &events[begin].0, ds, p)?;
            for (name, t) in [
                ("first_breach_at", t),
                ("peak_window_start", peak_end - w),
                ("peak_window_end", peak_end),
            ] {
                row.insert(Ident::new(name)?, stamp(t, p)?);
            }
            row.insert(Ident::new("peak")?, peak.expect("breached value"));
            row.insert(Ident::new("breached")?, Value::Bool(true));
            super::push_row(&mut rows, row, b)?;
        }
        begin = end;
    }
    Ok((rows, stats))
}
