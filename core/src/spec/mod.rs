//! Strict spec v1.0 types and bounded deserialization.
use serde::{Deserialize, Deserializer, Serialize};
mod predicate;
mod primitives;
pub mod profile;
pub mod validate;
pub use primitives::{Ident, Scalar, ScalarType};
pub use validate::from_slice;

/// Closed SpecVersion values from spec v1.0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum SpecVersion {
    /// Wire value `1.0`.
    #[serde(rename = "1.0")]
    V1,
}

/// A validated spec v1.0 query. Deserialization checks shape and semantics.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, try_from = "SpecWire")]
pub struct Spec {
    /// Exact spec version. An engine rejects any version it does not implement; it never best-effort parses.
    pub spec_version: SpecVersion,
    /// Name of the named report this spec came from. Advisory: used for cache keys, telemetry and error attribution. Never used to resolve files or code paths.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_spec_report"
    )]
    pub report: Option<Ident>,
    /// Spec `source` field.
    pub source: Source,
    /// Spec `time` field.
    pub time: Time,
    /// Spec `query` field.
    pub query: Query,
    /// Spec `limits` field.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_spec_limits"
    )]
    pub limits: Option<SpecLimits>,
    /// Spec `output` field.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_spec_output"
    )]
    pub output: Option<Output>,
    /// Spec `cache` field.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_spec_cache"
    )]
    pub cache: Option<Cache>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SpecWire {
    /// Exact spec version. An engine rejects any version it does not implement; it never best-effort parses.
    spec_version: SpecVersion,
    /// Name of the named report this spec came from. Advisory: used for cache keys, telemetry and error attribution. Never used to resolve files or code paths.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_spec_report"
    )]
    report: Option<Ident>,
    /// Spec `source` field.
    source: Source,
    /// Spec `time` field.
    time: Time,
    /// Spec `query` field.
    query: Query,
    /// Spec `limits` field.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_spec_limits"
    )]
    limits: Option<SpecLimits>,
    /// Spec `output` field.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_spec_output"
    )]
    output: Option<Output>,
    /// Spec `cache` field.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_spec_cache"
    )]
    cache: Option<Cache>,
}

impl TryFrom<SpecWire> for Spec {
    type Error = crate::error::Error;
    fn try_from(w: SpecWire) -> Result<Self, Self::Error> {
        let spec = Self {
            spec_version: w.spec_version,
            report: w.report,
            source: w.source,
            time: w.time,
            query: w.query,
            limits: w.limits,
            output: w.output,
            cache: w.cache,
        };
        spec.validate_semantics()?;
        Ok(spec)
    }
}

/// Closed TimeBucket values from spec v1.0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum TimeBucket {
    /// Wire value `none`.
    #[serde(rename = "none")]
    None,
    /// Wire value `minute`.
    #[serde(rename = "minute")]
    Minute,
    /// Wire value `five_minutes`.
    #[serde(rename = "five_minutes")]
    FiveMinutes,
    /// Wire value `fifteen_minutes`.
    #[serde(rename = "fifteen_minutes")]
    FifteenMinutes,
    /// Wire value `hour`.
    #[serde(rename = "hour")]
    Hour,
    /// Wire value `day`.
    #[serde(rename = "day")]
    Day,
    /// Wire value `week`.
    #[serde(rename = "week")]
    Week,
    /// Wire value `month`.
    #[serde(rename = "month")]
    Month,
    /// Wire value `quarter`.
    #[serde(rename = "quarter")]
    Quarter,
    /// Wire value `year`.
    #[serde(rename = "year")]
    Year,
}

/// Closed TimeWeekStart values from spec v1.0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum TimeWeekStart {
    /// Wire value `monday`.
    #[serde(rename = "monday")]
    Monday,
    /// Wire value `sunday`.
    #[serde(rename = "sunday")]
    Sunday,
}

/// An unresolved relative window: exactly one unit and a count (semantics section 16). The
/// **core** resolves it in `time.timezone`; adapters never do calendar arithmetic (D16, A3).
/// The enum shape makes "exactly one unit" unrepresentable to violate, and it serializes as
/// `{"days":30}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum RelativeWindow {
    /// `{"minutes": 1..=525600}`.
    Minutes(#[serde(deserialize_with = "de_last_minutes")] u32),
    /// `{"hours": 1..=8760}`.
    Hours(#[serde(deserialize_with = "de_last_hours")] u32),
    /// `{"days": 1..=3650}`.
    Days(#[serde(deserialize_with = "de_last_days")] u32),
    /// `{"weeks": 1..=520}`.
    Weeks(#[serde(deserialize_with = "de_last_weeks")] u32),
    /// `{"months": 1..=120}`.
    Months(#[serde(deserialize_with = "de_last_months")] u32),
}

fn bounded_u32<'de, D: Deserializer<'de>>(d: D, max: u64) -> Result<u32, D::Error> {
    let value = integer(d)?;
    if !(1..=max).contains(&value) {
        return Err(serde::de::Error::custom("schema bound violated"));
    }
    u32::try_from(value).map_err(|_| serde::de::Error::custom("schema bound violated"))
}
fn de_last_minutes<'de, D: Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    bounded_u32(d, 525_600)
}
fn de_last_hours<'de, D: Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    bounded_u32(d, 8_760)
}
fn de_last_days<'de, D: Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    bounded_u32(d, 3_650)
}
fn de_last_weeks<'de, D: Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    bounded_u32(d, 520)
}
fn de_last_months<'de, D: Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    bounded_u32(d, 120)
}

/// The window half of `time`: absolute instants, or an unresolved relative window. The schema
/// makes these a `oneOf`; a spec carrying both `from`/`to` and `last` is refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TimeWindow {
    /// `from` inclusive, `to` exclusive, RFC 3339 with explicit offset.
    Absolute {
        /// Inclusive lower bound.
        from: String,
        /// Exclusive upper bound.
        to: String,
    },
    /// `last`, resolved by the core (see [`crate::window::resolve`]).
    Relative(RelativeWindow),
}

/// Either an absolute time window or an unresolved relative one, plus bucketing. Relative windows
/// are resolved to absolute instants by the CORE (decision A3), never by an adapter.
///
/// On the wire this is one flat object: `field`, either (`from` and `to`) or `last`, `bucket`,
/// `timezone`, `week_start`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Time {
    /// Timestamp column. Omitted means the source's configured default (events: "ts"; nginx: "time_local").
    pub field: Option<Ident>,
    /// The window: absolute or relative.
    pub window: TimeWindow,
    /// Time granularity. "none" collapses the whole window into one row.
    pub bucket: TimeBucket,
    /// IANA zone name used for bucket boundaries. Validated against the tz database; an unknown zone is an error, never a silent fallback to UTC.
    pub timezone: String,
    /// Spec `week_start` field.
    pub week_start: TimeWeekStart,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TimeWire {
    #[serde(default, deserialize_with = "de_time_field")]
    field: Option<Ident>,
    #[serde(default, deserialize_with = "de_time_from")]
    from: Option<String>,
    #[serde(default, deserialize_with = "de_time_to")]
    to: Option<String>,
    #[serde(default, deserialize_with = "de_time_last")]
    last: Option<RelativeWindow>,
    #[serde(default = "default_time_bucket", deserialize_with = "de_time_bucket")]
    bucket: TimeBucket,
    #[serde(
        default = "default_time_timezone",
        deserialize_with = "de_time_timezone"
    )]
    timezone: String,
    #[serde(
        default = "default_time_week_start",
        deserialize_with = "de_time_week_start"
    )]
    week_start: TimeWeekStart,
}

impl<'de> Deserialize<'de> for Time {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use crate::error::SpecIssue;
        let wire = TimeWire::deserialize(deserializer)?;
        let window = match (wire.from, wire.to, wire.last) {
            (Some(from), Some(to), None) => TimeWindow::Absolute { from, to },
            (None, None, Some(last)) => TimeWindow::Relative(last),
            (_, _, Some(_)) => return Err(primitives::de_issue(SpecIssue::TimeWindowAmbiguous)),
            _ => return Err(primitives::de_issue(SpecIssue::TimeWindowIncomplete)),
        };
        Ok(Self {
            field: wire.field,
            window,
            bucket: wire.bucket,
            timezone: wire.timezone,
            week_start: wire.week_start,
        })
    }
}

impl Serialize for Time {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(None)?;
        if let Some(field) = &self.field {
            map.serialize_entry("field", field)?;
        }
        match &self.window {
            TimeWindow::Absolute { from, to } => {
                map.serialize_entry("from", from)?;
                map.serialize_entry("to", to)?;
            }
            TimeWindow::Relative(last) => map.serialize_entry("last", last)?,
        }
        map.serialize_entry("bucket", &self.bucket)?;
        map.serialize_entry("timezone", &self.timezone)?;
        map.serialize_entry("week_start", &self.week_start)?;
        map.end()
    }
}

/// Closed Dimension object from spec v1.0.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Dimension {
    /// Spec `field` field.
    pub field: Ident,
    /// Output column name. Omitted means the field name.
    #[serde(
        rename = "as",
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_dimension_alias"
    )]
    pub alias: Option<Ident>,
}

/// Per-query resource request. A caller may only LOWER a limit; the engine clamps every value to its configured maximum and reports the effective value in result meta. Omitted fields take the configured default.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpecLimits {
    /// Maximum accumulated aggregation states requested, capped at one billion.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_speclimits_max_distinct_states"
    )]
    pub max_distinct_states: Option<u64>,
    /// Maximum date partitions requested, capped at one hundred thousand.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_speclimits_max_partitions_scanned"
    )]
    pub max_partitions_scanned: Option<u64>,

    /// Spec `timeout_ms` field.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_speclimits_timeout_ms"
    )]
    pub timeout_ms: Option<u64>,
    /// Spec `max_memory_mb` field.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_speclimits_max_memory_mb"
    )]
    pub max_memory_mb: Option<u64>,
    /// Spec `max_rows_scanned` field.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_speclimits_max_rows_scanned"
    )]
    pub max_rows_scanned: Option<u64>,
    /// Spec `max_result_rows` field.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_speclimits_max_result_rows"
    )]
    pub max_result_rows: Option<u64>,
    /// Spec `max_group_cardinality` field.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_speclimits_max_group_cardinality"
    )]
    pub max_group_cardinality: Option<u64>,
}

/// Closed Cache object from spec v1.0.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cache {
    /// Spec `ttl_seconds` field.
    #[serde(deserialize_with = "de_cache_ttl_seconds")]
    pub ttl_seconds: u64,
    /// true bypasses a stored entry and rewrites it.
    #[serde(
        default = "default_cache_refresh",
        deserialize_with = "de_cache_refresh"
    )]
    pub refresh: bool,
}

/// Closed OrderByDir values from spec v1.0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum OrderByDir {
    /// Wire value `asc`.
    #[serde(rename = "asc")]
    Asc,
    /// Wire value `desc`.
    #[serde(rename = "desc")]
    Desc,
}

/// Closed OrderByNulls values from spec v1.0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum OrderByNulls {
    /// Wire value `first`.
    #[serde(rename = "first")]
    First,
    /// Wire value `last`.
    #[serde(rename = "last")]
    Last,
}

/// Closed OrderBy object from spec v1.0.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OrderBy {
    /// Must name a measure "as", a dimension output name, or the literal "bucket". Referential integrity is checked in Rust, which is the only place that knows the resolved column set.
    pub key: Ident,
    /// Spec `dir` field.
    #[serde(default = "default_orderby_dir", deserialize_with = "de_orderby_dir")]
    pub dir: OrderByDir,
    /// Spec `nulls` field.
    #[serde(
        default = "default_orderby_nulls",
        deserialize_with = "de_orderby_nulls"
    )]
    pub nulls: OrderByNulls,
}

/// Closed Step object from spec v1.0.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    /// Spec `event` field.
    pub event: Ident,
    /// Spec `filter` field.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_step_filter"
    )]
    pub filter: Option<Filter>,
}

/// Group-and-measure. Covers daily revenue, slowest endpoints, error rate by endpoint and ad-hoc counts.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Aggregate {
    /// Spec `events` field.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_aggregate_events"
    )]
    pub events: Option<Vec<Ident>>,
    /// Spec `filter` field.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_aggregate_filter"
    )]
    pub filter: Option<Filter>,
    /// Spec `select` field.
    #[serde(deserialize_with = "de_aggregate_select")]
    pub select: Vec<Measure>,
    /// Spec `group_by` field.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_aggregate_group_by"
    )]
    pub group_by: Option<Vec<Dimension>>,
    /// Spec `order_by` field.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_aggregate_order_by"
    )]
    pub order_by: Option<Vec<OrderBy>>,
    /// Spec `limit` field.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_aggregate_limit"
    )]
    pub limit: Option<u64>,
    /// Spec `offset` field.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_aggregate_offset"
    )]
    pub offset: Option<u64>,
}

/// Closed FunnelMode values from spec v1.0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum FunnelMode {
    /// Wire value `ordered`.
    #[serde(rename = "ordered")]
    Ordered,
    /// Wire value `any_order`.
    #[serde(rename = "any_order")]
    AnyOrder,
}

/// Ordered step completion within a time budget, per identity.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Funnel {
    /// Spec `steps` field.
    #[serde(deserialize_with = "de_funnel_steps")]
    pub steps: Vec<Step>,
    /// Field that identifies the actor across steps, e.g. "user_id".
    pub identity: Ident,
    /// Maximum elapsed time from step 1 to the last completed step. 1 second to 30 days.
    #[serde(deserialize_with = "de_funnel_within_seconds")]
    pub within_seconds: u64,
    /// "ordered" requires steps in sequence by timestamp; "any_order" requires only that all occurred in the window.
    #[serde(default = "default_funnel_mode", deserialize_with = "de_funnel_mode")]
    pub mode: FunnelMode,
    /// Spec `filter` field.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_funnel_filter"
    )]
    pub filter: Option<Filter>,
    /// Spec `group_by` field.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_funnel_group_by"
    )]
    pub group_by: Option<Vec<Dimension>>,
}

/// Closed RetentionCohortBucket values from spec v1.0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum RetentionCohortBucket {
    /// Wire value `day`.
    #[serde(rename = "day")]
    Day,
    /// Wire value `week`.
    #[serde(rename = "week")]
    Week,
    /// Wire value `month`.
    #[serde(rename = "month")]
    Month,
}

/// Closed RetentionOffsetUnit values from spec v1.0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum RetentionOffsetUnit {
    /// Wire value `day`.
    #[serde(rename = "day")]
    Day,
    /// Wire value `week`.
    #[serde(rename = "week")]
    Week,
    /// Wire value `month`.
    #[serde(rename = "month")]
    Month,
}

/// Cohort return behaviour at fixed offsets.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Retention {
    /// Event that places an identity into a cohort, e.g. "user_signed_up".
    pub cohort_event: Ident,
    /// Event counted as a return. Omitted means the cohort event itself.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_retention_return_event"
    )]
    pub return_event: Option<Ident>,
    /// Spec `identity` field.
    pub identity: Ident,
    /// Spec `cohort_bucket` field.
    pub cohort_bucket: RetentionCohortBucket,
    /// Spec `offsets` field.
    #[serde(deserialize_with = "de_retention_offsets")]
    pub offsets: Vec<u64>,
    /// Spec `offset_unit` field.
    #[serde(
        default = "default_retention_offset_unit",
        deserialize_with = "de_retention_offset_unit"
    )]
    pub offset_unit: RetentionOffsetUnit,
    /// Spec `filter` field.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_retention_filter"
    )]
    pub filter: Option<Filter>,
}

/// Closed ThresholdWindowMode values from spec v1.0.
///
/// Decision D15 (as revised by the owner) puts both modes in v1, for `threshold` only: fixed
/// windows aligned to the Unix epoch in UTC, and windows evaluated continuously over
/// `(t - window_seconds, t]`. Sliding is restricted to the `count` and `sum` measures (A9), which
/// [`Spec::validate`] enforces independently of the schema. There is no catch-all: any other
/// value is rejected, never defaulted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum ThresholdWindowMode {
    /// Wire value `tumbling`.
    #[serde(rename = "tumbling")]
    Tumbling,
    /// Wire value `sliding`.
    #[serde(rename = "sliding")]
    Sliding,
}

/// Closed ThresholdOp values from spec v1.0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum ThresholdOp {
    /// Wire value `gte`.
    #[serde(rename = "gte")]
    Gte,
    /// Wire value `gt`.
    #[serde(rename = "gt")]
    Gt,
    /// Wire value `lte`.
    #[serde(rename = "lte")]
    Lte,
    /// Wire value `lt`.
    #[serde(rename = "lt")]
    Lt,
}

/// Windowed breach detection. Backs security()->failedLogins()->threshold(20)->perMinutes(10) without letting a caller express the rule itself.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Threshold {
    /// Spec `events` field.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_threshold_events"
    )]
    pub events: Option<Vec<Ident>>,
    /// Spec `filter` field.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_threshold_filter"
    )]
    pub filter: Option<Filter>,
    /// Spec `measure` field.
    pub measure: Measure,
    /// The entity the threshold applies to, e.g. remote address or username.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_threshold_group_by"
    )]
    pub group_by: Option<Vec<Dimension>>,
    /// Spec `window_seconds` field.
    #[serde(deserialize_with = "de_threshold_window_seconds")]
    pub window_seconds: u64,
    /// Spec `window_mode` field.
    #[serde(
        default = "default_threshold_window_mode",
        deserialize_with = "de_threshold_window_mode"
    )]
    pub window_mode: ThresholdWindowMode,
    /// Spec `op` field.
    pub op: ThresholdOp,
    /// Spec `value` field.
    pub value: serde_json::Number,
    /// Spec `order_by` field.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_threshold_order_by"
    )]
    pub order_by: Option<Vec<OrderBy>>,
    /// Spec `limit` field.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_threshold_limit"
    )]
    pub limit: Option<u64>,
}

/// The four analysis kinds, without their payloads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum QueryKind {
    /// `aggregate`.
    Aggregate,
    /// `funnel`.
    Funnel,
    /// `retention`.
    Retention,
    /// `threshold`.
    Threshold,
}

/// Analysis kind; each variant has a closed set of fields.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Query {
    /// Aggregate analysis.
    Aggregate(Aggregate),
    /// Funnel analysis.
    Funnel(Funnel),
    /// Retention analysis.
    Retention(Retention),
    /// Threshold analysis.
    Threshold(Threshold),
}

impl Query {
    /// The analysis kind, which selects the reserved result columns (semantics section 12).
    pub fn kind(&self) -> QueryKind {
        match self {
            Self::Aggregate(_) => QueryKind::Aggregate,
            Self::Funnel(_) => QueryKind::Funnel,
            Self::Retention(_) => QueryKind::Retention,
            Self::Threshold(_) => QueryKind::Threshold,
        }
    }
}

/// Closed Source union.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", deny_unknown_fields)]
pub enum Source {
    /// Wire `events` variant.
    #[serde(rename = "events")]
    Events {
        /// Named event store from config. Omitted means the default store.
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "de_source0_name"
        )]
        name: Option<Ident>,
    },
    /// Wire `logs` variant.
    #[serde(rename = "logs")]
    Logs {
        /// Named log source from config, e.g. "nginx". The engine resolves its base dir, parser and rotation policy from config alone.
        name: Ident,
    },
    /// Wire `database` variant.
    #[serde(rename = "database")]
    Database {
        /// Named read-only connection from config.
        name: Ident,
        /// Must appear in that connection's configured table allowlist. Never interpolated: used to select a pre-registered, parameterised statement.
        table: Ident,
    },
}

/// Closed Measure union.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "fn", deny_unknown_fields)]
pub enum Measure {
    /// Wire `count` variant.
    #[serde(rename = "count")]
    Count {
        /// Spec `as` field.
        #[serde(rename = "as")]
        alias: Ident,
        /// Restricts THIS measure only. Still a closed filter tree: no arithmetic is introduced. Enables a total and a filtered subtotal in one scan.
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "de_measure0_filter"
        )]
        filter: Option<Filter>,
    },
    /// Wire `count_distinct` variant.
    #[serde(rename = "count_distinct")]
    CountDistinct {
        /// Spec `as` field.
        #[serde(rename = "as")]
        alias: Ident,
        /// Spec `field` field.
        field: Ident,
        /// Restricts THIS measure only. Still a closed filter tree: no arithmetic is introduced. Enables a total and a filtered subtotal in one scan.
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "de_measure1_filter"
        )]
        filter: Option<Filter>,
    },
    /// Wire `sum` variant.
    #[serde(rename = "sum")]
    Sum {
        /// Spec `as` field.
        #[serde(rename = "as")]
        alias: Ident,
        /// Spec `field` field.
        field: Ident,
        /// Restricts THIS measure only. Still a closed filter tree: no arithmetic is introduced. Enables a total and a filtered subtotal in one scan.
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "de_measure1_filter"
        )]
        filter: Option<Filter>,
    },
    /// Wire `avg` variant.
    #[serde(rename = "avg")]
    Avg {
        /// Spec `as` field.
        #[serde(rename = "as")]
        alias: Ident,
        /// Spec `field` field.
        field: Ident,
        /// Restricts THIS measure only. Still a closed filter tree: no arithmetic is introduced. Enables a total and a filtered subtotal in one scan.
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "de_measure1_filter"
        )]
        filter: Option<Filter>,
    },
    /// Wire `min` variant.
    #[serde(rename = "min")]
    Min {
        /// Spec `as` field.
        #[serde(rename = "as")]
        alias: Ident,
        /// Spec `field` field.
        field: Ident,
        /// Restricts THIS measure only. Still a closed filter tree: no arithmetic is introduced. Enables a total and a filtered subtotal in one scan.
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "de_measure1_filter"
        )]
        filter: Option<Filter>,
    },
    /// Wire `max` variant.
    #[serde(rename = "max")]
    Max {
        /// Spec `as` field.
        #[serde(rename = "as")]
        alias: Ident,
        /// Spec `field` field.
        field: Ident,
        /// Restricts THIS measure only. Still a closed filter tree: no arithmetic is introduced. Enables a total and a filtered subtotal in one scan.
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "de_measure1_filter"
        )]
        filter: Option<Filter>,
    },
    /// Wire `quantile` variant.
    #[serde(rename = "quantile")]
    Quantile {
        /// Spec `as` field.
        #[serde(rename = "as")]
        alias: Ident,
        /// Spec `field` field.
        field: Ident,
        /// Quantile in (0,1). Exclusive bounds: q=0 and q=1 are min and max, which have their own functions.
        #[serde(deserialize_with = "de_measure2_q")]
        q: serde_json::Number,
        /// Restricts THIS measure only. Still a closed filter tree: no arithmetic is introduced. Enables a total and a filtered subtotal in one scan.
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "de_measure2_filter"
        )]
        filter: Option<Filter>,
    },
}

/// Closed Compression values from spec v1.0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Compression {
    /// Wire value `none`.
    #[serde(rename = "none")]
    None,
    /// Wire value `gzip`.
    #[serde(rename = "gzip")]
    Gzip,
    /// Wire value `zstd`.
    #[serde(rename = "zstd")]
    Zstd,
}

/// Closed Output union.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "format", deny_unknown_fields)]
pub enum Output {
    /// Wire `rows` variant.
    #[serde(rename = "rows")]
    Rows {},
    /// Wire `csv` variant.
    #[serde(rename = "csv")]
    Csv {
        /// One path component. No separators, no "..", no leading dot. Resolved inside the configured export dir and written 0640.
        #[serde(deserialize_with = "de_output1_filename")]
        filename: String,
        /// Spec `compression` field.
        #[serde(
            default = "default_output1_compression",
            deserialize_with = "de_output1_compression"
        )]
        compression: Compression,
        /// Spec `overwrite` field.
        #[serde(
            default = "default_output1_overwrite",
            deserialize_with = "de_output1_overwrite"
        )]
        overwrite: bool,
    },
    /// Wire `parquet` variant.
    #[serde(rename = "parquet")]
    Parquet {
        /// One path component. No separators, no "..", no leading dot. Resolved inside the configured export dir and written 0640.
        #[serde(deserialize_with = "de_output1_filename")]
        filename: String,
        /// Spec `compression` field.
        #[serde(
            default = "default_output1_compression",
            deserialize_with = "de_output1_compression"
        )]
        compression: Compression,
        /// Spec `overwrite` field.
        #[serde(
            default = "default_output1_overwrite",
            deserialize_with = "de_output1_overwrite"
        )]
        overwrite: bool,
    },
    /// Wire `ndjson` variant.
    #[serde(rename = "ndjson")]
    Ndjson {
        /// One path component. No separators, no "..", no leading dot. Resolved inside the configured export dir and written 0640.
        #[serde(deserialize_with = "de_output1_filename")]
        filename: String,
        /// Spec `compression` field.
        #[serde(
            default = "default_output1_compression",
            deserialize_with = "de_output1_compression"
        )]
        compression: Compression,
        /// Spec `overwrite` field.
        #[serde(
            default = "default_output1_overwrite",
            deserialize_with = "de_output1_overwrite"
        )]
        overwrite: bool,
    },
}

/// Closed FilterLeaf union.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", deny_unknown_fields)]
pub enum FilterLeaf {
    /// Wire `eq` variant.
    #[serde(rename = "eq")]
    Eq {
        /// Spec `field` field.
        field: Ident,
        /// Spec `value` field.
        value: Scalar,
    },
    /// Wire `ne` variant.
    #[serde(rename = "ne")]
    Ne {
        /// Spec `field` field.
        field: Ident,
        /// Spec `value` field.
        value: Scalar,
    },
    /// Wire `lt` variant.
    #[serde(rename = "lt")]
    Lt {
        /// Spec `field` field.
        field: Ident,
        /// Spec `value` field.
        value: Scalar,
    },
    /// Wire `lte` variant.
    #[serde(rename = "lte")]
    Lte {
        /// Spec `field` field.
        field: Ident,
        /// Spec `value` field.
        value: Scalar,
    },
    /// Wire `gt` variant.
    #[serde(rename = "gt")]
    Gt {
        /// Spec `field` field.
        field: Ident,
        /// Spec `value` field.
        value: Scalar,
    },
    /// Wire `gte` variant.
    #[serde(rename = "gte")]
    Gte {
        /// Spec `field` field.
        field: Ident,
        /// Spec `value` field.
        value: Scalar,
    },
    /// Wire `contains` variant.
    #[serde(rename = "contains")]
    Contains {
        /// Spec `field` field.
        field: Ident,
        /// Spec `value` field.
        value: Scalar,
    },
    /// Wire `starts_with` variant.
    #[serde(rename = "starts_with")]
    StartsWith {
        /// Spec `field` field.
        field: Ident,
        /// Spec `value` field.
        value: Scalar,
    },
    /// Wire `ends_with` variant.
    #[serde(rename = "ends_with")]
    EndsWith {
        /// Spec `field` field.
        field: Ident,
        /// Spec `value` field.
        value: Scalar,
    },
    /// Wire `in` variant.
    #[serde(rename = "in")]
    In {
        /// Spec `field` field.
        field: Ident,
        /// Spec `values` field.
        #[serde(deserialize_with = "de_filterleaf1_values")]
        values: Vec<Scalar>,
    },
    /// Wire `not_in` variant.
    #[serde(rename = "not_in")]
    NotIn {
        /// Spec `field` field.
        field: Ident,
        /// Spec `values` field.
        #[serde(deserialize_with = "de_filterleaf1_values")]
        values: Vec<Scalar>,
    },
    /// Wire `between` variant.
    #[serde(rename = "between")]
    Between {
        /// Spec `field` field.
        field: Ident,
        /// Spec `low` field.
        low: Scalar,
        /// Spec `high` field.
        high: Scalar,
    },
    /// Wire `is_null` variant.
    #[serde(rename = "is_null")]
    IsNull {
        /// Spec `field` field.
        field: Ident,
    },
    /// Wire `is_not_null` variant.
    #[serde(rename = "is_not_null")]
    IsNotNull {
        /// Spec `field` field.
        field: Ident,
    },
}

/// Recursive boolean filter, with at most three combinators above a leaf.
///
/// Deserialization is hand-written (not `#[serde(untagged)]`) because an untagged enum swallows
/// the precise reason of a failing child and reports a generic "no variant matched". Dispatch is
/// on the object's keys, and each branch is strict about unknown fields.
#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum Filter {
    /// A conjunction of one to eight children.
    All {
        /// Child predicates.
        all: Vec<Filter>,
    },
    /// A disjunction of one to eight children.
    Any {
        /// Child predicates.
        any: Vec<Filter>,
    },
    /// A negated predicate.
    Not {
        /// Child predicate.
        not: Box<Filter>,
    },
    /// A single comparison.
    Leaf(FilterLeaf),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AllWire {
    all: Vec<Filter>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AnyWire {
    any: Vec<Filter>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NotWire {
    not: Box<Filter>,
}
impl Filter {
    fn from_json(value: serde_json::Value) -> Result<Self, serde_json::Error> {
        let serde_json::Value::Object(map) = &value else {
            return Err(serde::de::Error::custom("filter must be an object"));
        };
        if map.contains_key("all") {
            Ok(Self::All {
                all: serde_json::from_value::<AllWire>(value)?.all,
            })
        } else if map.contains_key("any") {
            Ok(Self::Any {
                any: serde_json::from_value::<AnyWire>(value)?.any,
            })
        } else if map.contains_key("not") {
            Ok(Self::Not {
                not: serde_json::from_value::<NotWire>(value)?.not,
            })
        } else {
            Ok(Self::Leaf(serde_json::from_value::<FilterLeaf>(value)?))
        }
    }
}
impl<'de> Deserialize<'de> for Filter {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        // The message already starts with any `astrolab:<code>` marker; keep it verbatim.
        Self::from_json(value).map_err(|error| serde::de::Error::custom(error.to_string()))
    }
}

fn de_spec_report<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Ident>, D::Error> {
    let value: Ident = <Ident>::deserialize(deserializer)?;
    Ok(Some(value))
}

fn de_spec_limits<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<SpecLimits>, D::Error> {
    let value: SpecLimits = <SpecLimits>::deserialize(deserializer)?;
    Ok(Some(value))
}

fn de_spec_output<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Output>, D::Error> {
    let value: Output = <Output>::deserialize(deserializer)?;
    Ok(Some(value))
}

fn de_spec_cache<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Cache>, D::Error> {
    let value: Cache = <Cache>::deserialize(deserializer)?;
    Ok(Some(value))
}

fn de_time_field<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Ident>, D::Error> {
    let value: Ident = <Ident>::deserialize(deserializer)?;
    Ok(Some(value))
}

fn de_time_from<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    let value: String = <String>::deserialize(deserializer)?;
    if value.chars().count() > 40 || !valid_timestamp(&value) {
        return Err(serde::de::Error::custom("schema bound violated"));
    }
    Ok(Some(value))
}

fn de_time_to<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    de_time_from(deserializer)
}

fn de_time_last<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<RelativeWindow>, D::Error> {
    Ok(Some(RelativeWindow::deserialize(deserializer)?))
}

fn default_time_bucket() -> TimeBucket {
    TimeBucket::None
}

fn de_time_bucket<'de, D: Deserializer<'de>>(deserializer: D) -> Result<TimeBucket, D::Error> {
    let value: TimeBucket = <TimeBucket>::deserialize(deserializer)?;
    Ok(value)
}

fn default_time_timezone() -> String {
    "UTC".into()
}

fn de_time_timezone<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    let value: String = <String>::deserialize(deserializer)?;
    if !valid_zone_shape(&value) {
        return Err(serde::de::Error::custom("schema bound violated"));
    }
    Ok(value)
}

fn default_time_week_start() -> TimeWeekStart {
    TimeWeekStart::Monday
}

fn de_time_week_start<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<TimeWeekStart, D::Error> {
    let value: TimeWeekStart = <TimeWeekStart>::deserialize(deserializer)?;
    Ok(value)
}

fn de_dimension_alias<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Ident>, D::Error> {
    let value: Ident = <Ident>::deserialize(deserializer)?;
    Ok(Some(value))
}

fn de_speclimits_timeout_ms<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<u64>, D::Error> {
    let value: u64 = integer(deserializer)?;
    if !(1..=3600000).contains(&value) {
        return Err(serde::de::Error::custom("schema bound violated"));
    }
    Ok(Some(value))
}

fn de_speclimits_max_memory_mb<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<u64>, D::Error> {
    let value: u64 = integer(deserializer)?;
    if !(16..=65536).contains(&value) {
        return Err(serde::de::Error::custom("schema bound violated"));
    }
    Ok(Some(value))
}

fn de_speclimits_max_rows_scanned<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<u64>, D::Error> {
    let value: u64 = integer(deserializer)?;
    if !(1..=100000000000).contains(&value) {
        return Err(serde::de::Error::custom("schema bound violated"));
    }
    Ok(Some(value))
}

fn de_speclimits_max_result_rows<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<u64>, D::Error> {
    let value: u64 = integer(deserializer)?;
    if !(1..=10000000).contains(&value) {
        return Err(serde::de::Error::custom("schema bound violated"));
    }
    Ok(Some(value))
}

fn de_speclimits_max_group_cardinality<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<u64>, D::Error> {
    let value: u64 = integer(deserializer)?;
    if !(1..=50000000).contains(&value) {
        return Err(serde::de::Error::custom("schema bound violated"));
    }
    Ok(Some(value))
}

fn de_cache_ttl_seconds<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
    let value: u64 = integer(deserializer)?;
    if !(1..=2592000).contains(&value) {
        return Err(serde::de::Error::custom("schema bound violated"));
    }
    Ok(value)
}

fn default_cache_refresh() -> bool {
    false
}

fn de_cache_refresh<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    let value: bool = <bool>::deserialize(deserializer)?;
    Ok(value)
}

fn default_orderby_dir() -> OrderByDir {
    OrderByDir::Asc
}

fn de_orderby_dir<'de, D: Deserializer<'de>>(deserializer: D) -> Result<OrderByDir, D::Error> {
    let value: OrderByDir = <OrderByDir>::deserialize(deserializer)?;
    Ok(value)
}

fn default_orderby_nulls() -> OrderByNulls {
    OrderByNulls::Last
}

fn de_orderby_nulls<'de, D: Deserializer<'de>>(deserializer: D) -> Result<OrderByNulls, D::Error> {
    let value: OrderByNulls = <OrderByNulls>::deserialize(deserializer)?;
    Ok(value)
}

fn de_step_filter<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Filter>, D::Error> {
    let value: Filter = <Filter>::deserialize(deserializer)?;
    Ok(Some(value))
}

fn de_aggregate_events<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Vec<Ident>>, D::Error> {
    let value: Vec<Ident> = <Vec<Ident>>::deserialize(deserializer)?;
    if value.is_empty()
        || value.len() > 64
        || value.iter().collect::<std::collections::HashSet<_>>().len() != value.len()
    {
        return Err(serde::de::Error::custom("schema bound violated"));
    }
    Ok(Some(value))
}

fn de_aggregate_filter<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Filter>, D::Error> {
    let value: Filter = <Filter>::deserialize(deserializer)?;
    Ok(Some(value))
}

fn de_aggregate_select<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<Measure>, D::Error> {
    let value: Vec<Measure> = <Vec<Measure>>::deserialize(deserializer)?;
    if value.is_empty() || value.len() > 16 {
        return Err(serde::de::Error::custom("schema bound violated"));
    }
    Ok(value)
}

fn de_aggregate_group_by<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Vec<Dimension>>, D::Error> {
    let value: Vec<Dimension> = <Vec<Dimension>>::deserialize(deserializer)?;
    if value.len() > 8 {
        return Err(serde::de::Error::custom("schema bound violated"));
    }
    Ok(Some(value))
}

fn de_aggregate_order_by<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Vec<OrderBy>>, D::Error> {
    let value: Vec<OrderBy> = <Vec<OrderBy>>::deserialize(deserializer)?;
    if value.len() > 4 {
        return Err(serde::de::Error::custom("schema bound violated"));
    }
    Ok(Some(value))
}

fn de_aggregate_limit<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<u64>, D::Error> {
    let value: u64 = integer(deserializer)?;
    if !(1..=1000000).contains(&value) {
        return Err(serde::de::Error::custom("schema bound violated"));
    }
    Ok(Some(value))
}

fn de_aggregate_offset<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<u64>, D::Error> {
    let value: u64 = integer(deserializer)?;
    if value > 10000000 {
        return Err(serde::de::Error::custom("schema bound violated"));
    }
    Ok(Some(value))
}

fn de_funnel_steps<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<Step>, D::Error> {
    let value: Vec<Step> = <Vec<Step>>::deserialize(deserializer)?;
    if value.len() < 2 || value.len() > 10 {
        return Err(serde::de::Error::custom("schema bound violated"));
    }
    Ok(value)
}

fn de_funnel_within_seconds<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
    let value: u64 = integer(deserializer)?;
    if !(1..=2592000).contains(&value) {
        return Err(serde::de::Error::custom("schema bound violated"));
    }
    Ok(value)
}

fn default_funnel_mode() -> FunnelMode {
    FunnelMode::Ordered
}

fn de_funnel_mode<'de, D: Deserializer<'de>>(deserializer: D) -> Result<FunnelMode, D::Error> {
    let value: FunnelMode = <FunnelMode>::deserialize(deserializer)?;
    Ok(value)
}

fn de_funnel_filter<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Filter>, D::Error> {
    let value: Filter = <Filter>::deserialize(deserializer)?;
    Ok(Some(value))
}

fn de_funnel_group_by<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Vec<Dimension>>, D::Error> {
    let value: Vec<Dimension> = <Vec<Dimension>>::deserialize(deserializer)?;
    if value.len() > 4 {
        return Err(serde::de::Error::custom("schema bound violated"));
    }
    Ok(Some(value))
}

fn de_retention_return_event<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Ident>, D::Error> {
    let value: Ident = <Ident>::deserialize(deserializer)?;
    Ok(Some(value))
}

fn de_retention_offsets<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u64>, D::Error> {
    let numbers = Vec::<serde_json::Number>::deserialize(deserializer)?;
    let value: Vec<u64> = numbers
        .iter()
        .map(|n| {
            number_u64(n).ok_or_else(|| serde::de::Error::custom("expected nonnegative integer"))
        })
        .collect::<Result<_, D::Error>>()?;
    if value.is_empty() || value.len() > 24 || value.iter().any(|n| *n > 365) {
        return Err(serde::de::Error::custom("schema bound violated"));
    }
    Ok(value)
}

fn default_retention_offset_unit() -> RetentionOffsetUnit {
    RetentionOffsetUnit::Day
}

fn de_retention_offset_unit<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<RetentionOffsetUnit, D::Error> {
    let value: RetentionOffsetUnit = <RetentionOffsetUnit>::deserialize(deserializer)?;
    Ok(value)
}

fn de_retention_filter<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Filter>, D::Error> {
    let value: Filter = <Filter>::deserialize(deserializer)?;
    Ok(Some(value))
}

fn de_threshold_events<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Vec<Ident>>, D::Error> {
    let value: Vec<Ident> = <Vec<Ident>>::deserialize(deserializer)?;
    if value.is_empty()
        || value.len() > 64
        || value.iter().collect::<std::collections::HashSet<_>>().len() != value.len()
    {
        return Err(serde::de::Error::custom("schema bound violated"));
    }
    Ok(Some(value))
}

fn de_threshold_filter<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Filter>, D::Error> {
    let value: Filter = <Filter>::deserialize(deserializer)?;
    Ok(Some(value))
}

fn de_threshold_group_by<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Vec<Dimension>>, D::Error> {
    let value: Vec<Dimension> = <Vec<Dimension>>::deserialize(deserializer)?;
    if value.len() > 4 {
        return Err(serde::de::Error::custom("schema bound violated"));
    }
    Ok(Some(value))
}

fn de_threshold_window_seconds<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<u64, D::Error> {
    let value: u64 = integer(deserializer)?;
    if !(1..=86400).contains(&value) {
        return Err(serde::de::Error::custom("schema bound violated"));
    }
    Ok(value)
}

fn default_threshold_window_mode() -> ThresholdWindowMode {
    ThresholdWindowMode::Tumbling
}

fn de_threshold_window_mode<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<ThresholdWindowMode, D::Error> {
    let value: ThresholdWindowMode = <ThresholdWindowMode>::deserialize(deserializer)?;
    Ok(value)
}

fn de_threshold_order_by<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Vec<OrderBy>>, D::Error> {
    let value: Vec<OrderBy> = <Vec<OrderBy>>::deserialize(deserializer)?;
    if value.len() > 4 {
        return Err(serde::de::Error::custom("schema bound violated"));
    }
    Ok(Some(value))
}

fn de_threshold_limit<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<u64>, D::Error> {
    let value: u64 = integer(deserializer)?;
    if !(1..=1000000).contains(&value) {
        return Err(serde::de::Error::custom("schema bound violated"));
    }
    Ok(Some(value))
}

fn de_source0_name<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Ident>, D::Error> {
    let value: Ident = <Ident>::deserialize(deserializer)?;
    Ok(Some(value))
}

fn de_measure0_filter<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Filter>, D::Error> {
    let value: Filter = <Filter>::deserialize(deserializer)?;
    Ok(Some(value))
}

fn de_measure1_filter<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Filter>, D::Error> {
    let value: Filter = <Filter>::deserialize(deserializer)?;
    Ok(Some(value))
}

fn de_measure2_q<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<serde_json::Number, D::Error> {
    let number = serde_json::Number::deserialize(deserializer)?;
    // The exact decimal must be in (0,1) AND so must its binary64 value: JSON Schema validators
    // (and every adapter) read `q` as a double, so `1e-400` is 0 and `0.99999999999999999999` is 1
    // to them. Both checks are needed; the double one is the stricter at the extremes.
    let as_double = number.as_f64().filter(|v| *v > 0.0 && *v < 1.0);
    if !positive_fraction(&number) || as_double.is_none() {
        return Err(serde::de::Error::custom("quantile must be in (0,1)"));
    }
    Ok(number)
}

fn de_measure2_filter<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Filter>, D::Error> {
    let value: Filter = <Filter>::deserialize(deserializer)?;
    Ok(Some(value))
}

fn de_output1_filename<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    let value: String = <String>::deserialize(deserializer)?;
    if !valid_filename(&value) {
        return Err(serde::de::Error::custom("schema bound violated"));
    }
    Ok(value)
}

fn default_output1_compression() -> Compression {
    Compression::None
}

fn de_output1_compression<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Compression, D::Error> {
    let value: Compression = <Compression>::deserialize(deserializer)?;
    Ok(value)
}

fn default_output1_overwrite() -> bool {
    false
}

fn de_output1_overwrite<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    let value: bool = <bool>::deserialize(deserializer)?;
    Ok(value)
}

fn de_filterleaf1_values<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<Scalar>, D::Error> {
    let value: Vec<Scalar> = <Vec<Scalar>>::deserialize(deserializer)?;
    // The schema bounds the list as written (1..=100); duplicates are removed afterwards and
    // have no semantic effect (semantics section 13). First occurrence wins, order is kept.
    if value.is_empty() || value.len() > 100 {
        return Err(serde::de::Error::custom("schema bound violated"));
    }
    let mut unique: Vec<Scalar> = Vec::with_capacity(value.len());
    for scalar in value {
        if !unique.iter().any(|kept| kept.same_value(&scalar)) {
            unique.push(scalar);
        }
    }
    Ok(unique)
}

fn integer<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
    let n = serde_json::Number::deserialize(deserializer)?;
    number_u64(&n).ok_or_else(|| serde::de::Error::custom("expected nonnegative integer"))
}
// A schema `integer` is accepted here only when written as an integer token: `1.0` and `1e0`
// are integer-valued under JSON Schema but are rejected by the wire profile (section 14), so
// this is the profile's stricter rule applied again at the type level, for `Spec` values that
// reach serde without going through `from_slice`.
fn number_u64(n: &serde_json::Number) -> Option<u64> {
    let text = n.as_str();
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if negative {
        return digits.bytes().all(|b| b == b'0').then_some(0);
    }
    digits.parse().ok()
}

fn valid_zone_shape(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.as_bytes()[0].is_ascii_alphabetic()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_+./-".contains(&b))
}
fn valid_filename(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.as_bytes()[0].is_ascii_alphanumeric()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        && !s.contains("..")
}

// chrono deliberately accepts a space in place of T; RFC 3339's grammar does not.
pub(crate) fn valid_timestamp(s: &str) -> bool {
    use chrono::Timelike;
    let bytes = s.as_bytes();
    if bytes.len() < 20
        || !s.is_ascii()
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || !matches!(bytes[10], b'T' | b't')
        || bytes[13] != b':'
        || bytes[16] != b':'
        || ![0..4, 5..7, 8..10, 11..13, 14..16, 17..19]
            .iter()
            .all(|r| bytes[r.clone()].iter().all(u8::is_ascii_digit))
    {
        return false;
    }
    let mut index = 19;
    if bytes[index] == b'.' {
        index += 1;
        let start = index;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
        }
        if start == index {
            return false;
        }
    }
    let zone = &bytes[index..];
    let valid_zone = matches!(zone, [b'Z' | b'z'])
        || (zone.len() == 6
            && matches!(zone[0], b'+' | b'-')
            && zone[3] == b':'
            && [1, 2, 4, 5].iter().all(|i| zone[*i].is_ascii_digit()));
    // RFC 3339 allows second 60 only for a leap second, which is 23:59:60 UTC; chrono takes it in
    // any minute.
    valid_zone
        && chrono::DateTime::parse_from_rfc3339(s).is_ok_and(|parsed| {
            let utc = parsed.naive_utc();
            &bytes[17..19] != b"60" || (utc.hour(), utc.minute()) == (23, 59)
        })
}

// Compare the decimal magnitude exactly, without rounding a quantile into 0 or 1.
fn positive_fraction(number: &serde_json::Number) -> bool {
    let text = number.as_str();
    if text.starts_with('-') {
        return false;
    }
    let (mantissa, exponent) = text.split_once(['e', 'E']).unwrap_or((text, "0"));
    let fraction = mantissa.split_once('.').map_or(0, |(_, f)| f.len());
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let significant = digits.trim_start_matches('0');
    if significant.is_empty() {
        return false;
    }
    let Ok(exponent) = exponent.parse::<i64>() else {
        return exponent.starts_with('-');
    };
    exponent
        .saturating_add(significant.len() as i64)
        .saturating_sub(fraction as i64)
        <= 0
}

fn de_speclimits_max_distinct_states<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<Option<u64>, D::Error> {
    let n = integer(d)?;
    if !(1..=1_000_000_000).contains(&n) {
        return Err(serde::de::Error::custom("schema bound violated"));
    }
    Ok(Some(n))
}
fn de_speclimits_max_partitions_scanned<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<Option<u64>, D::Error> {
    let n = integer(d)?;
    if !(1..=100_000).contains(&n) {
        return Err(serde::de::Error::custom("schema bound violated"));
    }
    Ok(Some(n))
}
