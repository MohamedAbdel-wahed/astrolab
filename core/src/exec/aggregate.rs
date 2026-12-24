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
use std::collections::{BTreeMap, BTreeSet, HashMap};

pub(crate) struct Accumulator {
    count: i64,
    value: Value,
    value_bytes: u64,
    samples: Vec<f64>,
    distinct: BTreeSet<Key>,
    probe: Vec<Key>,
}
impl Default for Accumulator {
    fn default() -> Self {
        Self {
            count: 0,
            value: Value::Null,
            value_bytes: 0,
            samples: Vec::new(),
            distinct: BTreeSet::new(),
            probe: Vec::new(),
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
            // Looked up through one reused key: most values have been seen.
            set_key(&mut self.probe, 0, j);
            if !self.distinct.contains(&self.probe[0]) {
                let key = Key(j.clone());
                b.state(group_bytes(std::slice::from_ref(&key)))?;
                self.distinct.insert(key);
            }
            return Ok(());
        }
        let field = measure_field(m).expect("field measure");
        let money = money(&p.source_config).get(field);
        // A running integer sum is added to where it is, without building a value per row.
        if let Measure::Sum { .. } = m
            && let Some(x) = j.as_i64()
        {
            match (&mut self.value, money) {
                (Value::Money { minor: total, .. }, Some(_)) | (Value::I64(total), None) => {
                    self.count += 1;
                    *total = crate::result::checked_add(*total, x, field.clone())?;
                    return Ok(());
                }
                _ => {}
            }
        }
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
                let x = numeric(&value).ok_or_else(|| Error::NumericFieldRequired {
                    field: field.clone(),
                })?;
                // Charged as held: eight bytes a sample, when the vector grows.
                if self.samples.len() == self.samples.capacity() {
                    let more = self.samples.capacity().max(8);
                    b.reserve(more as u64 * 8)?;
                    self.samples.reserve_exact(more);
                }
                self.samples.push(x);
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
                if self.samples.is_empty() {
                    return Ok(Value::Null);
                }
                let h = (self.samples.len() - 1) as f64 * q.as_f64().expect("validated quantile");
                let i = h.floor() as usize;
                let f = h - i as f64;
                // The two neighbouring order statistics, without sorting everything.
                let (_, &mut a, above) = self.samples.select_nth_unstable_by(i, f64::total_cmp);
                let next = above.iter().copied().min_by(f64::total_cmp).unwrap_or(a);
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
/// Puts `value` in `key[at]`, reusing the text already there.
pub(crate) fn set_key(key: &mut Vec<Key>, at: usize, value: &Json) {
    match key.get_mut(at) {
        None => key.push(Key(value.clone())),
        Some(Key(Json::String(held))) if value.is_string() => {
            held.clear();
            held.push_str(value.as_str().unwrap_or_default());
        }
        Some(slot) => {
            if slot.0 != *value {
                slot.0 = value.clone();
            }
        }
    }
}
/// Where buckets start, remembered per stretch of time in which the zone's offset is constant and
/// no bucket can begin, so that a time zone is not consulted for every row.
pub(crate) struct Buckets {
    bucket: TimeBucket,
    week_start: TimeWeekStart,
    tz: chrono_tz::Tz,
    /// The length of a stretch in microseconds: one that no bucket of this size starts inside.
    step: i64,
    known: HashMap<i64, Option<i64>>,
}
/// 1973-01-01: before it some zones had offsets that are not whole quarter hours.
const REGULAR_FROM: i64 = 94_694_400_000_000;
/// The most stretches remembered.
const KNOWN: usize = 1 << 16;
impl Buckets {
    pub fn new(bucket: TimeBucket, week_start: TimeWeekStart, tz: chrono_tz::Tz) -> Self {
        let minutes = match bucket {
            TimeBucket::None | TimeBucket::Minute => 1,
            TimeBucket::FiveMinutes => 5,
            _ => 15,
        };
        Self {
            bucket,
            week_start,
            tz,
            step: minutes * 60_000_000,
            known: HashMap::new(),
        }
    }
    pub fn start_of(&mut self, micros: i64) -> Result<i64, Error> {
        let exact =
            |micros| crate::window::start_of_bucket(micros, self.bucket, self.week_start, self.tz);
        if micros < REGULAR_FROM || self.bucket == TimeBucket::None {
            return exact(micros);
        }
        let from = micros - micros.rem_euclid(self.step);
        if let Some(Some(start)) = self.known.get(&from) {
            return Ok(*start);
        }
        if let Some(None) = self.known.get(&from) {
            return exact(micros);
        }
        // Constant if both ends agree: a change of offset and back inside a stretch does not
        // happen.
        let (first, last) = (exact(from)?, exact(from + self.step - 1)?);
        if self.known.len() == KNOWN {
            self.known.clear();
        }
        self.known.insert(from, (first == last).then_some(first));
        if first == last {
            Ok(first)
        } else {
            exact(micros)
        }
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
        key: &[Key],
        measures: &[Measure],
        row: &Record,
        p: &Plan,
        b: &mut Budget,
        d: &mut Diagnostics,
    ) -> Result<(), Error> {
        // One lookup and no copy for a group that exists.
        if let Some(states) = self.states.get_mut(key) {
            return update(states, measures, row, p, b, d);
        }
        b.groups(self.states.len() + 1)?;
        b.reserve(group_bytes(key) + measures.len() as u64 * 256)?;
        let states = self
            .states
            .entry(key.to_vec())
            .or_insert_with(|| measures.iter().map(|_| Accumulator::default()).collect());
        update(states, measures, row, p, b, d)
    }
}
fn update(
    states: &mut [Accumulator],
    measures: &[Measure],
    row: &Record,
    p: &Plan,
    b: &mut Budget,
    d: &mut Diagnostics,
) -> Result<(), Error> {
    for (s, m) in states.iter_mut().zip(measures) {
        s.update(m, row, p, b, d)?;
    }
    Ok(())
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
    let bucketed = p.spec.time.bucket != TimeBucket::None;
    let mut buckets = Buckets::new(p.spec.time.bucket, p.spec.time.week_start, tz);
    // The key of the row in hand, written over from row to row.
    let mut key: Vec<Key> = Vec::new();
    let mut bucket = None;
    let stats = p.scan(b, d, |batch, b, d| {
        for r in batch {
            d.begin_row();
            if bucketed {
                let start = buckets.start_of(r.timestamp)?;
                if bucket != Some(start) {
                    let start_key = Key(Json::from(start));
                    match key.first_mut() {
                        Some(first) => *first = start_key,
                        None => key.push(start_key),
                    }
                    bucket = Some(start);
                }
            }
            let base = usize::from(bucketed);
            for (i, dim) in ds.iter().enumerate() {
                set_key(&mut key, base + i, r.get(dim.field.as_str()));
            }
            groups.update(&key, &q.select, &r, p, b, d)?;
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The remembered starts are those the time zone gives, around changes of offset too.
    #[test]
    fn a_remembered_bucket_start_is_the_computed_one() {
        let buckets = [
            TimeBucket::Minute,
            TimeBucket::FiveMinutes,
            TimeBucket::FifteenMinutes,
            TimeBucket::Hour,
            TimeBucket::Day,
            TimeBucket::Week,
            TimeBucket::Month,
        ];
        let zones = [
            chrono_tz::UTC,
            chrono_tz::Africa::Cairo,
            chrono_tz::America::Havana,
            chrono_tz::America::Santiago,
            chrono_tz::Asia::Kathmandu,
            chrono_tz::Australia::Lord_Howe,
            chrono_tz::Africa::Monrovia,
            chrono_tz::Europe::Amsterdam,
        ];
        // 1971, and changes of offset in 2023 to 2026.
        let moments: [i64; 9] = [
            40_000_000,
            1_679_788_800,
            1_698_541_200,
            1_696_089_600,
            1_682_553_600,
            1_693_699_200,
            1_710_046_800,
            1_712_415_600,
            1_773_000_000,
        ];
        let mut seed = 7_u64;
        for bucket in buckets {
            for tz in zones {
                let mut cache = Buckets::new(bucket, TimeWeekStart::Monday, tz);
                for moment in moments {
                    for _ in 0..200 {
                        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                        // Within two days of the moment, so that stretches are met again.
                        let micros =
                            (moment - 172_800) * 1_000_000 + (seed >> 16) as i64 % 345_600_000_000;
                        assert_eq!(
                            cache.start_of(micros).ok(),
                            crate::window::start_of_bucket(
                                micros,
                                bucket,
                                TimeWeekStart::Monday,
                                tz
                            )
                            .ok(),
                            "{bucket:?} {tz} {micros}"
                        );
                    }
                }
            }
        }
    }
}
