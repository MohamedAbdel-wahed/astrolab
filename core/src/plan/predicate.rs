//! Exact two-valued predicate evaluation shared by scan and per-measure filters.
use super::Record;
use crate::{
    result::ColumnType,
    spec::{Filter, FilterLeaf, Scalar},
};
use serde_json::Value;
use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet},
};

/// Counts mismatching rows once per filtered field, irrespective of duplicate leaves.
#[derive(Default)]
pub(crate) struct Diagnostics {
    pub mismatches: BTreeMap<String, u64>,
    /// Scalar type observed per projected field over the records that reached the analysis.
    /// Lets an empty result still declare the type of a dimension or measure column.
    field_types: BTreeMap<String, ColumnType>,
    pub missing: BTreeSet<String>,
    row_mismatches: BTreeSet<String>,
}
impl Diagnostics {
    pub fn begin_row(&mut self) {
        self.row_mismatches.clear();
    }
    pub fn end_row(&mut self) {
        for field in &self.row_mismatches {
            *self.mismatches.entry(field.clone()).or_default() += 1;
        }
    }
    /// Records the scalar type of one non-null value. Integers widen to floats; any other
    /// disagreement keeps the first type seen, and a result row that really mixes them fails
    /// loudly when `meta.columns` is checked against its cells.
    pub fn observe(&mut self, field: &str, value: &Value) {
        let seen = match value {
            Value::Bool(_) => ColumnType::Bool {},
            Value::Number(n) if n.is_i64() => ColumnType::I64 {},
            Value::Number(_) => ColumnType::F64 {},
            Value::String(_) => ColumnType::String {},
            _ => return,
        };
        match self.field_types.get_mut(field) {
            None => {
                self.field_types.insert(field.to_owned(), seen);
            }
            Some(known) => {
                if matches!((&*known, &seen), (ColumnType::I64 {}, ColumnType::F64 {})) {
                    *known = ColumnType::F64 {};
                }
            }
        }
    }
    /// The type observed for `field`, if any non-null scalar was seen.
    pub fn observed_type(&self, field: &str) -> Option<&ColumnType> {
        self.field_types.get(field)
    }
    fn mismatch(&mut self, field: &str) {
        self.row_mismatches.insert(field.to_owned());
    }
}
pub(crate) fn leaf_field(leaf: &FilterLeaf) -> &crate::spec::Ident {
    match leaf {
        FilterLeaf::Eq { field, .. }
        | FilterLeaf::Ne { field, .. }
        | FilterLeaf::Lt { field, .. }
        | FilterLeaf::Lte { field, .. }
        | FilterLeaf::Gt { field, .. }
        | FilterLeaf::Gte { field, .. }
        | FilterLeaf::Contains { field, .. }
        | FilterLeaf::StartsWith { field, .. }
        | FilterLeaf::EndsWith { field, .. }
        | FilterLeaf::In { field, .. }
        | FilterLeaf::NotIn { field, .. }
        | FilterLeaf::Between { field, .. }
        | FilterLeaf::IsNull { field }
        | FilterLeaf::IsNotNull { field } => field,
    }
}
/// Compare numeric domains without losing integer precision to binary64 rounding.
pub(crate) fn number_cmp(a: &serde_json::Number, b: &serde_json::Number) -> Ordering {
    match (a.as_i64(), b.as_i64()) {
        (Some(a), Some(b)) => a.cmp(&b),
        (Some(a), None) => int_float_cmp(a, b.as_f64().unwrap_or(f64::INFINITY)),
        (None, Some(b)) => int_float_cmp(b, a.as_f64().unwrap_or(f64::INFINITY)).reverse(),
        _ => a
            .as_f64()
            .unwrap_or(f64::INFINITY)
            .partial_cmp(&b.as_f64().unwrap_or(f64::INFINITY))
            .expect("JSON numbers cannot be NaN"),
    }
}
fn int_float_cmp(i: i64, f: f64) -> Ordering {
    if f >= 9_223_372_036_854_775_808.0 {
        return Ordering::Less;
    }
    if f < -9_223_372_036_854_775_808.0 {
        return Ordering::Greater;
    }
    i.cmp(&(f as i64))
        .then_with(|| 0.0f64.partial_cmp(&f.fract()).unwrap_or(Ordering::Equal))
}
fn compare(v: &Value, s: &Scalar) -> Option<Ordering> {
    match (v, s) {
        (Value::String(a), Scalar::Str(b)) => Some(a.as_bytes().cmp(b.as_bytes())),
        (Value::Number(a), Scalar::Number(b)) => Some(number_cmp(a, b)),
        (Value::Bool(a), Scalar::Bool(b)) => Some(a.cmp(b)),
        _ => None,
    }
}
pub(crate) fn eval_leaf(leaf: &FilterLeaf, row: &Record, d: &mut Diagnostics) -> bool {
    let field = leaf_field(leaf).as_str();
    let v = row.get(field);
    if let FilterLeaf::IsNull { .. } = leaf {
        return v.is_null();
    }
    if let FilterLeaf::IsNotNull { .. } = leaf {
        return !v.is_null();
    }
    // not_in is the negation of membership, including on null (section 13's explicit exception).
    if v.is_null() {
        return matches!(leaf, FilterLeaf::NotIn { .. });
    }
    let mut cmp = |s: &Scalar| {
        let c = compare(v, s);
        if c.is_none() {
            d.mismatch(field);
        }
        c
    };
    match leaf {
        FilterLeaf::Eq { value, .. } => cmp(value) == Some(Ordering::Equal),
        FilterLeaf::Ne { value, .. } => cmp(value).is_some_and(|o| o != Ordering::Equal),
        FilterLeaf::Lt { value, .. } => cmp(value) == Some(Ordering::Less),
        FilterLeaf::Lte { value, .. } => cmp(value).is_some_and(|o| o != Ordering::Greater),
        FilterLeaf::Gt { value, .. } => cmp(value) == Some(Ordering::Greater),
        FilterLeaf::Gte { value, .. } => cmp(value).is_some_and(|o| o != Ordering::Less),
        FilterLeaf::Between { low, high, .. } => {
            let a = cmp(low);
            let b = cmp(high);
            a.is_some_and(|o| o != Ordering::Less) && b.is_some_and(|o| o != Ordering::Greater)
        }
        FilterLeaf::In { values, .. } | FilterLeaf::NotIn { values, .. } => {
            let comparisons: Vec<_> = values.iter().map(&mut cmp).collect();
            if comparisons.iter().any(Option::is_none) {
                return false;
            }
            let found = comparisons.contains(&Some(Ordering::Equal));
            if matches!(leaf, FilterLeaf::NotIn { .. }) {
                !found
            } else {
                found
            }
        }
        FilterLeaf::Contains { value, .. }
        | FilterLeaf::StartsWith { value, .. }
        | FilterLeaf::EndsWith { value, .. } => {
            if cmp(value).is_none() {
                return false;
            }
            let (Value::String(a), Scalar::Str(b)) = (v, value) else {
                return false;
            };
            match leaf {
                FilterLeaf::Contains { .. } => a.contains(b),
                FilterLeaf::StartsWith { .. } => a.starts_with(b),
                _ => a.ends_with(b),
            }
        }
        _ => false,
    }
}
pub(crate) fn eval(filter: &Filter, row: &Record, d: &mut Diagnostics) -> bool {
    match filter {
        // Evaluate every child, so warnings do not depend on boolean short-circuiting.
        Filter::All { all } => all.iter().fold(true, |acc, f| eval(f, row, d) & acc),
        Filter::Any { any } => any.iter().fold(false, |acc, f| eval(f, row, d) | acc),
        Filter::Not { not } => !eval(not, row, d),
        Filter::Leaf(l) => eval_leaf(l, row, d),
    }
}
