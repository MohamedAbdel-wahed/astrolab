use crate::{
    Error,
    config::{MoneyField, SourceConfig},
    result::{ColumnType, Value},
    spec::{Dimension, Ident},
};
use serde_json::Value as Json;
use std::{
    cmp::Ordering,
    collections::{BTreeMap, HashMap},
};
#[derive(Debug, Clone)]
pub(crate) struct Key(pub Json);
impl PartialEq for Key {
    fn eq(&self, o: &Self) -> bool {
        self.cmp(o) == Ordering::Equal
    }
}
impl Eq for Key {}
impl PartialOrd for Key {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Key {
    fn cmp(&self, o: &Self) -> Ordering {
        fn rank(v: &Json) -> u8 {
            match v {
                Json::Null => 5,
                Json::Bool(_) => 0,
                Json::Number(_) => 1,
                Json::String(_) => 2,
                _ => 3,
            }
        }
        rank(&self.0)
            .cmp(&rank(&o.0))
            .then_with(|| match (&self.0, &o.0) {
                (Json::Number(a), Json::Number(b)) => crate::plan::predicate::number_cmp(a, b),
                (Json::String(a), Json::String(b)) => a.as_bytes().cmp(b.as_bytes()),
                (Json::Bool(a), Json::Bool(b)) => a.cmp(b),
                _ => self.0.to_string().cmp(&o.0.to_string()),
            })
    }
}
pub(crate) fn money(sc: &SourceConfig) -> &BTreeMap<Ident, MoneyField> {
    match sc {
        SourceConfig::Events { money, .. }
        | SourceConfig::Logs { money, .. }
        | SourceConfig::Database { money, .. } => money,
    }
}
pub(crate) fn from_json(j: &Json, money: Option<&MoneyField>) -> Result<Value, Error> {
    if j.is_null() {
        return Ok(Value::Null);
    }
    if let Some(m) = money {
        return Ok(Value::Money {
            minor: j.as_i64().ok_or(Error::SpecInvalid {
                issue: crate::error::SpecIssue::ResultValue,
            })?,
            currency: m.currency.clone(),
            scale: m.scale,
        });
    }
    match j {
        Json::Null => Ok(Value::Null),
        Json::Bool(b) => Ok(Value::Bool(*b)),
        Json::String(s) => Ok(Value::Str(s.clone())),
        Json::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(Value::I64(i))
            } else {
                n.as_f64()
                    .filter(|f| f.is_finite())
                    .map(Value::F64)
                    .ok_or(Error::SpecInvalid {
                        issue: crate::error::SpecIssue::ResultValue,
                    })
            }
        }
        _ => Err(Error::SpecInvalid {
            issue: crate::error::SpecIssue::ResultValue,
        }),
    }
}
pub(crate) fn column_type(v: &Value) -> ColumnType {
    match v {
        Value::Null => ColumnType::Null {},
        Value::Bool(_) => ColumnType::Bool {},
        Value::I64(_) => ColumnType::I64 {},
        Value::F64(_) => ColumnType::F64 {},
        Value::Str(_) => ColumnType::String {},
        Value::Timestamp(_) => ColumnType::Timestamp {},
        Value::Money {
            currency, scale, ..
        } => ColumnType::Money {
            currency: currency.clone(),
            scale: *scale,
        },
    }
}
pub(crate) fn compare(a: &Value, b: &Value) -> Ordering {
    match (a, b) {
        (Value::Null, Value::Null) => Ordering::Equal,
        (Value::Null, _) => Ordering::Greater,
        (_, Value::Null) => Ordering::Less,
        (Value::I64(a), Value::I64(b))
        | (Value::Money { minor: a, .. }, Value::Money { minor: b, .. }) => a.cmp(b),
        (Value::F64(a), Value::F64(b)) => a.total_cmp(b),
        (Value::I64(a), Value::F64(b)) => crate::plan::predicate::number_cmp(
            &(*a).into(),
            &serde_json::Number::from_f64(*b).expect("finite result"),
        ),
        (Value::F64(_), Value::I64(_)) => compare(b, a).reverse(),
        (Value::Str(a), Value::Str(b)) => a.as_bytes().cmp(b.as_bytes()),
        (Value::Bool(a), Value::Bool(b)) => a.cmp(b),
        (Value::Timestamp(a), Value::Timestamp(b)) => a.micros().cmp(&b.micros()),
        _ => format!("{a:?}").cmp(&format!("{b:?}")),
    }
}
pub(crate) fn dimension_name(d: &Dimension) -> &Ident {
    d.alias.as_ref().unwrap_or(&d.field)
}
pub(crate) fn group_key(r: &crate::plan::Record, ds: &[Dimension]) -> Vec<Key> {
    ds.iter()
        .map(|d| Key(r.get(d.field.as_str()).clone()))
        .collect()
}
pub(crate) fn group_bytes(keys: &[Key]) -> u64 {
    256 + keys
        .iter()
        .map(|k| 128 + crate::plan::record_bytes(&k.0))
        .sum::<u64>()
}

/// Numbers the distinct keys in the order they are first seen.
#[derive(Default)]
pub(crate) struct Names {
    /// Nearly every identity is a string, and those are not compared one by one.
    strings: HashMap<String, u32>,
    others: BTreeMap<Key, u32>,
}
impl Names {
    /// The number of `value`; `add` is asked first if it is new.
    pub fn number(
        &mut self,
        value: &Json,
        add: impl FnOnce() -> Result<(), Error>,
    ) -> Result<u32, Error> {
        if let Some(number) = self.get(value) {
            return Ok(number);
        }
        add()?;
        let number = next(self.strings.len() + self.others.len())?;
        match value.as_str() {
            Some(text) => self.strings.insert(text.to_owned(), number),
            None => self.others.insert(Key(value.clone()), number),
        };
        Ok(number)
    }
    /// As [`Names::number`], for a string.
    pub fn number_text(
        &mut self,
        text: &str,
        add: impl FnOnce() -> Result<(), Error>,
    ) -> Result<u32, Error> {
        if let Some(number) = self.strings.get(text) {
            return Ok(*number);
        }
        add()?;
        let number = next(self.strings.len() + self.others.len())?;
        self.strings.insert(text.to_owned(), number);
        Ok(number)
    }
    pub fn get(&self, value: &Json) -> Option<u32> {
        match value.as_str() {
            Some(text) => self.strings.get(text),
            None => self.others.get(&Key(value.clone())),
        }
        .copied()
    }
    pub fn iter(&self) -> impl Iterator<Item = (Key, u32)> + '_ {
        let strings = self.strings.iter();
        strings
            .map(|(text, number)| (Key(Json::String(text.clone())), *number))
            .chain(
                self.others
                    .iter()
                    .map(|(key, number)| (key.clone(), *number)),
            )
    }
}
/// The number after `count` others.
pub(crate) fn next(count: usize) -> Result<u32, Error> {
    u32::try_from(count).map_err(|_| Error::AnalysisUnsupported)
}
