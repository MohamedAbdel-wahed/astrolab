use super::{Row, value::*};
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
use std::collections::{BTreeMap, BTreeSet};

pub(crate) struct Accumulator {
    count: i64,
    value: Value,
    value_bytes: u64,
    samples: Vec<f64>,
    distinct: BTreeSet<Key>,
}
impl Default for Accumulator {
    fn default() -> Self {
        Self {
            count: 0,
            value: Value::Null,
            value_bytes: 0,
            samples: Vec::new(),
            distinct: BTreeSet::new(),
        }
    }
}
impl Accumulator {
    pub fn update(
        &mut self,
        m: &Measure,
        r: &Record,
        p: &Plan,
        b: &mut Budget,
        d: &mut Diagnostics,
    ) -> Result<(), Error> {
        if measure_filter(m).is_some_and(|f| !predicate::eval(f, r, d)) {
            return Ok(());
        }
        let j = measure_field(m)
            .map(|f| r.get(f.as_str()))
            .unwrap_or(&Json::Null);
        if let Measure::Count { .. } = m {
            self.count += 1;
            return Ok(());
        }
        if j.is_null() {
            return Ok(());
        }
        if let Measure::CountDistinct { .. } = m {
            let key = Key(j.clone());
            if !self.distinct.contains(&key) {
                b.state(group_bytes(std::slice::from_ref(&key)))?;
                self.distinct.insert(key);
            }
            return Ok(());
        }
        let field = measure_field(m).expect("field measure");
        let money = money(&p.source_config).get(field);
        let value = from_json(j, money)?;
        if matches!(
            m,
            Measure::Sum { .. } | Measure::Avg { .. } | Measure::Quantile { .. }
        ) && !j.is_number()
        {
            return Err(Error::NumericFieldRequired {
                field: field.clone(),
            });
        }
        self.count += 1;
        match m {
            Measure::Sum { .. } => self.value = add(&self.value, &value, field)?,
            Measure::Avg { .. } => {
                // Incremental convex mean avoids overflowing a finite arithmetic mean.
                let x = numeric(&value).ok_or_else(|| Error::NumericFieldRequired {
                    field: field.clone(),
                })?;
                let n = self.count as f64;
                let old = if let Value::F64(v) = self.value {
                    v
                } else {
                    0.0
                };
                self.value = finite((1.0 - 1.0 / n) * old + x / n, field)?;
            }
            Measure::Quantile { .. } => {
                b.state(32)?;
                self.samples
                    .push(numeric(&value).ok_or_else(|| Error::NumericFieldRequired {
                        field: field.clone(),
                    })?);
            }
            Measure::Min { .. } | Measure::Max { .. } if self.improves(m, &value) => {
                let bytes = 128 + crate::plan::record_bytes(j);
                if bytes > self.value_bytes {
                    b.reserve(bytes - self.value_bytes)?;
                } else {
                    b.release(self.value_bytes - bytes);
                }
                self.value_bytes = bytes;
                self.value = value;
            }
            _ => {}
        }
        Ok(())
    }
    /// Whether `value` replaces the running min/max: the first non-null value always does.
    fn improves(&self, m: &Measure, value: &Value) -> bool {
        if self.value == Value::Null {
            return true;
        }
        let order = compare(value, &self.value);
        if matches!(m, Measure::Min { .. }) {
            order.is_lt()
        } else {
            order.is_gt()
        }
    }
    pub fn finish(&mut self, m: &Measure) -> Result<Value, Error> {
        match m {
            Measure::Count { .. } => Ok(Value::I64(self.count)),
            Measure::CountDistinct { .. } => Ok(Value::I64(self.distinct.len() as i64)),
            Measure::Quantile { q, field, .. } => {
                self.samples.sort_unstable_by(f64::total_cmp);
                if self.samples.is_empty() {
                    return Ok(Value::Null);
                }
                let h = (self.samples.len() - 1) as f64 * q.as_f64().expect("validated quantile");
                let i = h.floor() as usize;
                let f = h - i as f64;
                let a = self.samples[i];
                let next = self.samples[(i + 1).min(self.samples.len() - 1)];
                finite((1.0 - f) * a + f * next, field)
            }
            _ => Ok(self.value.clone()),
        }
    }
}
pub(crate) fn numeric(v: &Value) -> Option<f64> {
    match v {
        Value::I64(i) | Value::Money { minor: i, .. } => Some(*i as f64),
        Value::F64(f) => Some(*f),
        _ => None,
    }
}
pub(crate) fn finite(v: f64, field: &Ident) -> Result<Value, Error> {
    if v.is_nan() {
        Err(Error::SpecInvalid {
            issue: crate::error::SpecIssue::JsonNonFinite,
        })
    } else if !v.is_finite() {
        Err(Error::ArithmeticOverflow {
            field: field.clone(),
        })
    } else {
        Ok(Value::F64(v))
    }
}
pub(crate) fn add(a: &Value, v: &Value, field: &Ident) -> Result<Value, Error> {
    match (a, v) {
        (Value::Null, _) => Ok(v.clone()),
        (
            Value::Money {
                minor: a,
                currency,
                scale,
            },
            Value::Money { minor: b, .. },
        ) => Ok(Value::Money {
            minor: crate::result::checked_add(*a, *b, field.clone())?,
            currency: currency.clone(),
            scale: *scale,
        }),
        (Value::I64(a), Value::I64(b)) => Ok(Value::I64(crate::result::checked_add(
            *a,
            *b,
            field.clone(),
        )?)),
        _ => finite(
            numeric(a).ok_or_else(|| Error::NumericFieldRequired {
                field: field.clone(),
            })? + numeric(v).ok_or_else(|| Error::NumericFieldRequired {
                field: field.clone(),
            })?,
            field,
        ),
    }
}
pub(crate) struct Groups {
    pub states: BTreeMap<Vec<Key>, Vec<Accumulator>>,
}
impl Groups {
    pub fn new() -> Self {
        Self {
            states: BTreeMap::new(),
        }
    }
    pub fn update(
        &mut self,
        key: Vec<Key>,
        measures: &[Measure],
        row: &Record,
        p: &Plan,
        b: &mut Budget,
        d: &mut Diagnostics,
    ) -> Result<(), Error> {
        if !self.states.contains_key(&key) {
            b.groups(self.states.len() + 1)?;
            b.reserve(group_bytes(&key) + measures.len() as u64 * 256)?;
            self.states.insert(
                key.clone(),
                measures.iter().map(|_| Accumulator::default()).collect(),
            );
        }
        for (s, m) in self
            .states
            .get_mut(&key)
            .expect("inserted group")
            .iter_mut()
            .zip(measures)
        {
            s.update(m, row, p, b, d)?;
        }
        Ok(())
    }
}
pub(crate) fn aggregate(
    p: &Plan,
    q: &Aggregate,
    b: &mut Budget,
    d: &mut Diagnostics,
) -> Result<(Vec<Row>, crate::parsers::ParseStats), Error> {
    let ds = q.group_by.as_deref().unwrap_or(&[]);
    let mut groups = Groups::new();
    let tz = p
        .spec
        .time
        .timezone
        .parse()
        .map_err(|_| Error::AnalysisUnsupported)?;
    let stats = p.scan(b, d, |batch, b, d| {
        for r in batch {
            d.begin_row();
            let mut key = vec![];
            if p.spec.time.bucket != TimeBucket::None {
                key.push(Key(Json::from(crate::window::start_of_bucket(
                    r.timestamp,
                    p.spec.time.bucket,
                    p.spec.time.week_start,
                    tz,
                )?)));
            }
            key.extend(group_key(&r, ds));
            groups.update(key, &q.select, &r, p, b, d)?;
            d.end_row();
        }
        Ok(())
    })?;
    // An ungrouped aggregate has one group even over zero records; bucketed empty ranges have none.
    if groups.states.is_empty() && ds.is_empty() && p.spec.time.bucket == TimeBucket::None {
        b.groups(1)?;
        b.reserve(q.select.len() as u64 * 256)?;
        groups.states.insert(
            vec![],
            q.select.iter().map(|_| Accumulator::default()).collect(),
        );
    }
    let mut rows = Vec::new();
    for (key, states) in &mut groups.states {
        b.check()?;
        let mut row = Row::new();
        let mut base = 0;
        if p.spec.time.bucket != TimeBucket::None {
            row.insert(
                Ident::new("bucket")?,
                Value::Timestamp(crate::timestamp::Timestamp::in_zone(
                    key[0].0.as_i64().expect("bucket key"),
                    tz,
                )?),
            );
            base = 1;
        }
        super::insert_dimensions(&mut row, &key[base..], ds, p)?;
        for (m, s) in q.select.iter().zip(states) {
            row.insert(measure_alias(m).clone(), s.finish(m)?);
        }
        super::push_row(&mut rows, row, b)?;
    }
    Ok((rows, stats))
}
