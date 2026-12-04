//! Typed result cells and column-guided JSON decoding that preserves exact money.
use crate::{
    error::{Error, SpecIssue},
    limits::Limits,
    spec::{Ident, QueryKind, SpecVersion},
    timestamp::Timestamp,
};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::DeserializeSeed};
use std::collections::BTreeMap;

/// An in-process typed result cell. Wire strings require column metadata to recover
/// whether they are text, timestamps, or money, and to recover money currency and scale.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// An absent value.
    Null,
    /// A boolean.
    Bool(bool),
    /// An exact signed integer.
    I64(i64),
    /// A finite floating-point result.
    F64(f64),
    /// Text.
    Str(String),
    /// An instant (`i64` microseconds UTC, decision D17) that serializes as RFC 3339 with an
    /// explicit offset (decision A1). See [`Timestamp`] for the floor-division rule adapters
    /// must follow when converting from nanoseconds.
    Timestamp(Timestamp),
    /// Exact integer minor units with per-field metadata.
    Money {
        /// Signed integer minor units, serialized as a JSON string.
        minor: i64,
        /// Declared currency code.
        currency: String,
        /// Decimal minor-unit scale.
        scale: u8,
    },
}
impl Serialize for Value {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Null => s.serialize_none(),
            Self::Bool(v) => s.serialize_bool(*v),
            Self::I64(v) => s.serialize_i64(*v),
            Self::F64(v) if v.is_finite() => s.serialize_f64(*v),
            Self::F64(_) => Err(serde::ser::Error::custom("non-finite result")),
            Self::Str(v) => s.serialize_str(v),
            Self::Timestamp(v) => v.serialize(s),
            Self::Money { minor, .. } => s.serialize_str(&minor.to_string()),
        }
    }
}

/// Closed result-column types. Money metadata is mandatory only for money columns.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ColumnType {
    /// Text cells.
    String {},
    /// Signed integer cells.
    I64 {},
    /// Floating-point cells.
    F64 {},
    /// Exact minor-unit strings with their currency and scale.
    Money {
        /// Declared currency code.
        currency: String,
        /// Decimal minor-unit scale.
        scale: u8,
    },
    /// Boolean cells.
    Bool {},
    /// RFC 3339 timestamp strings.
    Timestamp {},
    /// Null-only cells.
    Null {},
}

/// A named result column, flattened to `name`, `type`, and money metadata on the wire.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Column {
    /// Output column name.
    pub name: Ident,
    /// Closed declared type, including currency and scale for money.
    #[serde(flatten)]
    pub column_type: ColumnType,
}
impl<'de> Deserialize<'de> for Column {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        // Deserialize the tagged union separately; combining flatten with
        // deny_unknown_fields in a derived deserializer would reject valid metadata.
        let mut object = serde_json::Map::<String, serde_json::Value>::deserialize(d)?;
        let name = object
            .remove("name")
            .ok_or_else(|| serde::de::Error::missing_field("name"))?;
        let name = serde_json::from_value(name)
            .map_err(|_| serde::de::Error::custom("invalid column name"))?;
        let column_type = serde_json::from_value(serde_json::Value::Object(object))
            .map_err(|_| serde::de::Error::custom("invalid column type or metadata"))?;
        Ok(Self { name, column_type })
    }
}
impl Column {
    /// Recovers a typed cell from JSON using this column's declared type.
    /// Money accepts only a signed integer string; a bare number is rejected.
    pub fn decode(&self, wire: serde_json::Value) -> Result<Value, Error> {
        use serde_json::Value as Json;
        let bad = || Error::SpecInvalid {
            issue: SpecIssue::ResultValue,
        };
        if wire.is_null() {
            return Ok(Value::Null);
        }
        Ok(match (&self.column_type, wire) {
            (ColumnType::String {}, Json::String(s)) => Value::Str(s),
            (ColumnType::Timestamp {}, Json::String(s)) => {
                Value::Timestamp(Timestamp::parse(&s).map_err(|_| bad())?)
            }
            (ColumnType::Bool {}, Json::Bool(b)) => Value::Bool(b),
            (ColumnType::I64 {}, Json::Number(n)) => Value::I64(n.as_i64().ok_or_else(bad)?),
            (ColumnType::F64 {}, Json::Number(n)) => {
                Value::F64(n.as_f64().filter(|v| v.is_finite()).ok_or_else(bad)?)
            }
            (ColumnType::Money { currency, scale }, Json::String(s)) => {
                let minor = s.parse::<i64>().map_err(|_| bad())?;
                if minor.to_string() != s {
                    return Err(bad());
                }
                Value::Money {
                    minor,
                    currency: currency.clone(),
                    scale: *scale,
                }
            }
            _ => return Err(bad()),
        })
    }
}
impl<'de> DeserializeSeed<'de> for &Column {
    type Value = Value;
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Value, D::Error> {
        self.decode(serde_json::Value::deserialize(d)?)
            .map_err(serde::de::Error::custom)
    }
}

/// The reserved result column types, i.e. the only types a fixed column can have.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReservedType {
    /// Text.
    String,
    /// Signed integer.
    I64,
    /// Float.
    F64,
    /// Boolean.
    Bool,
    /// RFC 3339 timestamp.
    Timestamp,
    /// The same type as the query's measure column (threshold `peak`).
    Measure,
}
impl ReservedType {
    /// The wire column type for this reserved type. `measure` is the type of the query's
    /// measure column and is used only by [`ReservedType::Measure`].
    pub fn column_type(self, measure: &ColumnType) -> ColumnType {
        match self {
            Self::Measure => measure.clone(),
            Self::String => ColumnType::String {},
            Self::I64 => ColumnType::I64 {},
            Self::F64 => ColumnType::F64 {},
            Self::Bool => ColumnType::Bool {},
            Self::Timestamp => ColumnType::Timestamp {},
        }
    }
}

/// A result column the engine emits itself for a query kind (semantics sections 7 and 12).
/// A measure `as` or a `group_by` output name equal to one of these is rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReservedColumn {
    /// The exact, case-sensitive column name.
    pub name: &'static str,
    /// Its declared type in `meta.columns`.
    pub ty: ReservedType,
}
const fn col(name: &'static str, ty: ReservedType) -> ReservedColumn {
    ReservedColumn { name, ty }
}
const BUCKET: &[ReservedColumn] = &[col("bucket", ReservedType::Timestamp)];
const FUNNEL: &[ReservedColumn] = &[
    col("step", ReservedType::I64),
    col("event", ReservedType::String),
    col("identities", ReservedType::I64),
    col("conversion_from_start", ReservedType::F64),
    col("conversion_from_previous", ReservedType::F64),
];
const RETENTION: &[ReservedColumn] = &[
    col("cohort", ReservedType::Timestamp),
    col("offset", ReservedType::I64),
    col("cohort_size", ReservedType::I64),
    col("returned", ReservedType::I64),
    col("rate", ReservedType::F64),
    // D14: true when any identity was excluded from this offset because its day had not
    // fully elapsed, so `cohort_size` is smaller than the cohort. Never null.
    col("censored", ReservedType::Bool),
];
// Semantics section 12 reserves the sliding-mode columns too, whatever the mode, so a name
// that is legal today cannot become a collision when sliding windows are implemented.
const THRESHOLD: &[ReservedColumn] = &[
    col("window_start", ReservedType::Timestamp),
    col("window_end", ReservedType::Timestamp),
    col("breached", ReservedType::Bool),
    col("first_breach_at", ReservedType::Timestamp),
    col("peak", ReservedType::Measure),
    col("peak_window_start", ReservedType::Timestamp),
    col("peak_window_end", ReservedType::Timestamp),
];

/// The reserved output columns of `kind`. For `aggregate`, `bucket` exists (and is reserved)
/// only when `time.bucket != "none"`, which `bucket_active` states. Funnel, retention and
/// threshold never carry `bucket`: they have their own grain.
pub fn reserved_columns(kind: QueryKind, bucket_active: bool) -> &'static [ReservedColumn] {
    match kind {
        QueryKind::Aggregate if bucket_active => BUCKET,
        QueryKind::Aggregate => &[],
        QueryKind::Funnel => FUNNEL,
        QueryKind::Retention => RETENTION,
        QueryKind::Threshold => THRESHOLD,
    }
}

/// The range a query actually read, which is not always the spec's `time.from`/`time.to`: a
/// funnel reads up to `within_seconds` past `time.to` (D11, A2). Both ends are RFC 3339 on the
/// wire and `i64` microseconds internally. `from` is inclusive and `to` exclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EffectiveWindow {
    /// Inclusive start of the scanned range.
    pub from: Timestamp,
    /// Exclusive end of the scanned range.
    pub to: Timestamp,
}

/// The pinned IANA tz database version this build buckets with (decision D16), the value for
/// `meta.tzdata_version`. It is the version compiled into `chrono-tz`, never the host's.
pub const TZDATA_VERSION: &str = chrono_tz::IANA_TZDB_VERSION;

/// Query execution metadata, including the column schema and effective ceilings.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Meta {
    /// Spec contract used for this result.
    pub spec_version: SpecVersion,
    /// Ordered schema for every result column.
    pub columns: Vec<Column>,
    /// Exact engine release.
    pub engine_version: String,
    /// Successfully parsed records considered before filtering.
    pub rows_scanned: u64,
    /// Input lines that could not be parsed.
    pub skipped_lines: u64,
    /// Execution duration in milliseconds.
    pub duration_ms: u64,
    /// Whether the result came from cache.
    pub cache_hit: bool,
    /// Number of partitions actually read.
    pub partitions_scanned: u64,
    /// Rollup grain used, or null for a raw scan.
    pub rollup_used: Option<String>,
    /// Whether an explicitly bounded result was truncated.
    pub truncated: bool,
    /// Resource ceilings after clamping caller requests to configuration.
    pub effective_limits: Limits,
    /// The range actually scanned (A2), so a caller can tell what question was answered.
    pub effective_window: EffectiveWindow,
    /// The pinned tz database the core bucketed with (D16), e.g. `2026b`.
    pub tzdata_version: String,
    /// Events dropped because their identity field was null or absent (D10).
    pub skipped_null_identity: u64,
    /// Non-fatal execution observations.
    pub warnings: Vec<String>,
}

/// A complete result with typed cells and metadata; decoding uses `meta.columns`.
#[derive(Debug, Clone, Serialize)]
#[serde(deny_unknown_fields)]
pub struct QueryResult {
    /// Ordered result rows, each keyed by its checked column name.
    pub rows: Vec<BTreeMap<Ident, Value>>,
    /// Execution and column metadata.
    pub meta: Meta,
}
impl<'de> Deserialize<'de> for QueryResult {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            rows: Vec<BTreeMap<Ident, serde_json::Value>>,
            meta: Meta,
        }
        let wire = Wire::deserialize(d)?;
        let columns: BTreeMap<_, _> = wire.meta.columns.iter().map(|c| (&c.name, c)).collect();
        if columns.len() != wire.meta.columns.len() {
            return Err(serde::de::Error::custom("duplicate result column"));
        }
        let mut rows = Vec::with_capacity(wire.rows.len());
        for row in wire.rows {
            if row.len() != columns.len() {
                return Err(serde::de::Error::custom("result column count mismatch"));
            }
            let mut decoded = BTreeMap::new();
            for (name, value) in row {
                let column = columns
                    .get(&name)
                    .ok_or_else(|| serde::de::Error::custom("undeclared result column"))?;
                let value = column.decode(value).map_err(serde::de::Error::custom)?;
                decoded.insert(name, value);
            }
            rows.push(decoded);
        }
        Ok(Self {
            rows,
            meta: wire.meta,
        })
    }
}

/// Adds two exact money amounts without wrapping. Overflow names only the checked field.
pub fn checked_add(left: i64, right: i64, field: Ident) -> Result<i64, Error> {
    left.checked_add(right)
        .ok_or(Error::ArithmeticOverflow { field })
}
