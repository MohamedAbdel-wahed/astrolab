//! The fluent builder. Its only output is a core [`Spec`]; the core validates it.
//!
//! A chain is a list of steps replayed when the spec is built. That lets the builder stay
//! synchronous: a report is looked up, and configuration read, only at the terminal call.
use std::{fmt, sync::Arc};

use astrolab::{
    config::{Config, SourceConfig},
    export,
    spec::{self, *},
};

use laravel::container::Inject;

use crate::{Astrolab, Error, ExportResult, IntoScalar, IntoSeconds, QueryResult, Reports};

/// A comparison operator taking one value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    /// Equal.
    Eq,
    /// Not equal.
    Ne,
    /// Less than.
    Lt,
    /// Less than or equal.
    Lte,
    /// Greater than.
    Gt,
    /// Greater than or equal.
    Gte,
    /// Contains a string.
    Contains,
    /// Starts with a string.
    StartsWith,
    /// Ends with a string.
    EndsWith,
}

type Step = Arc<dyn Fn(&mut State, &Config) -> Result<(), Error> + Send + Sync>;

/// A query under construction. Cloning is cheap, so a half-built chain can be shared.
#[derive(Clone, Default)]
pub struct Query {
    report: Option<String>,
    steps: Vec<Step>,
}

impl fmt::Debug for Query {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Query")
            .field("report", &self.report)
            .field("steps", &self.steps.len())
            .finish()
    }
}

/// Entry point of the security presets.
#[derive(Debug, Clone, Copy)]
pub struct Security;

impl Security {
    /// Failed logins per actor as a threshold over the source configured in `security.source`.
    /// Finish with `.threshold(20).per_minutes(10)`.
    pub fn failed_logins(self) -> Query {
        Query::new().step(|state, config| {
            let name = config
                .security
                .source
                .clone()
                .ok_or(Error::SecurityNotConfigured)?;
            state.source = match config.sources.get(&name) {
                Some(SourceConfig::Logs { .. }) => Source::Logs { name },
                Some(SourceConfig::Events { .. }) => Source::Events {
                    // The default store has no name in a spec.
                    name: (name.as_str() != "events").then_some(name),
                },
                _ => return Err(Error::SecurityNotConfigured),
            };
            let preset = &config.security.failed_logins;
            state.filters.push(Filter::Leaf(FilterLeaf::Eq {
                field: preset.outcome_field.clone(),
                value: Scalar::Str(preset.failed_value.clone()),
            }));
            state.select.push(Measure::Count {
                alias: Ident::new("failed_logins")?,
                filter: None,
            });
            state.group_by.push(Dimension {
                field: preset.actor_field.clone(),
                alias: None,
            });
            state.threshold = true;
            state.window_mode = Some(preset.window_mode);
            Ok(())
        })
    }
}

impl Query {
    /// An aggregate query over the default event store.
    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) fn for_report(name: &str) -> Self {
        Self {
            report: Some(name.to_owned()),
            steps: Vec::new(),
        }
    }

    /// A report name as the spec's advisory identifier: `daily-revenue` is `daily_revenue`.
    pub(crate) fn report_ident(name: &str) -> Result<Ident, Error> {
        Ok(Ident::new(name.replace('-', "_"))?)
    }

    /// A funnel over events.
    pub fn funnel<'a>(steps: impl IntoIterator<Item = &'a str>) -> Self {
        let steps: Vec<String> = steps.into_iter().map(str::to_owned).collect();
        Self::new().step(move |state, _| {
            state.kind = Some(Kind::Funnel);
            for event in &steps {
                state.funnel.push(spec::Step {
                    event: Ident::new(event.as_str())?,
                    filter: None,
                });
            }
            Ok(())
        })
    }

    /// Retention of the identities that sent `cohort_event`.
    pub fn retention(cohort_event: &str) -> Self {
        let event = cohort_event.to_owned();
        Self::new().step(move |state, _| {
            state.kind = Some(Kind::Retention);
            state.cohort_event = Some(Ident::new(event.as_str())?);
            Ok(())
        })
    }

    fn step(
        mut self,
        step: impl Fn(&mut State, &Config) -> Result<(), Error> + Send + Sync + 'static,
    ) -> Self {
        self.steps.push(Arc::new(step));
        self
    }

    fn set(self, apply: impl Fn(&mut State) + Send + Sync + 'static) -> Self {
        self.step(move |state, _| {
            apply(state);
            Ok(())
        })
    }

    // ---- scope ---------------------------------------------------------------------------------

    /// Attaches the advisory report name.
    pub fn named(self, name: &str) -> Self {
        let name = name.to_owned();
        self.step(move |state, _| {
            state.report = Some(Self::report_ident(&name)?);
            Ok(())
        })
    }

    /// Reads a configured log source.
    pub fn logs(self, source: &str) -> Self {
        let source = source.to_owned();
        self.step(move |state, _| {
            state.source = Source::Logs {
                name: Ident::new(source.as_str())?,
            };
            Ok(())
        })
    }

    /// Matches this event name; call again for more.
    pub fn events(self, name: &str) -> Self {
        let name = name.to_owned();
        self.step(move |state, _| {
            state.events.push(Ident::new(name.as_str())?);
            Ok(())
        })
    }

    // ---- filters -------------------------------------------------------------------------------

    /// Adds a filter; all filters must hold.
    pub fn filter(self, filter: Filter) -> Self {
        self.set(move |state| state.filters.push(filter.clone()))
    }

    /// `field == value`.
    pub fn where_(self, field: &str, value: impl IntoScalar) -> Self {
        self.where_op(field, Op::Eq, value)
    }

    /// `field <op> value`.
    pub fn where_op(self, field: &str, op: Op, value: impl IntoScalar) -> Self {
        let field = field.to_owned();
        let value = value.into_scalar();
        self.step(move |state, _| {
            let leaf = leaf(&field, op, value.clone()?)?;
            state.filters.push(leaf);
            Ok(())
        })
    }

    /// `field` is one of `values`.
    pub fn where_in<V: IntoScalar>(self, field: &str, values: impl IntoIterator<Item = V>) -> Self {
        self.set_membership(field, values, false)
    }

    /// `field` is none of `values`.
    pub fn where_not_in<V: IntoScalar>(
        self,
        field: &str,
        values: impl IntoIterator<Item = V>,
    ) -> Self {
        self.set_membership(field, values, true)
    }

    fn set_membership<V: IntoScalar>(
        self,
        field: &str,
        values: impl IntoIterator<Item = V>,
        negated: bool,
    ) -> Self {
        let field = field.to_owned();
        let values: Result<Vec<Scalar>, Error> =
            values.into_iter().map(IntoScalar::into_scalar).collect();
        self.step(move |state, _| {
            let field = Ident::new(field.as_str())?;
            let values = values.clone()?;
            state.filters.push(Filter::Leaf(if negated {
                FilterLeaf::NotIn { field, values }
            } else {
                FilterLeaf::In { field, values }
            }));
            Ok(())
        })
    }

    /// `low <= field <= high`.
    pub fn where_between(self, field: &str, low: impl IntoScalar, high: impl IntoScalar) -> Self {
        let field = field.to_owned();
        let (low, high) = (low.into_scalar(), high.into_scalar());
        self.step(move |state, _| {
            state.filters.push(Filter::Leaf(FilterLeaf::Between {
                field: Ident::new(field.as_str())?,
                low: low.clone()?,
                high: high.clone()?,
            }));
            Ok(())
        })
    }

    /// `field` is null or absent.
    pub fn where_null(self, field: &str) -> Self {
        let field = field.to_owned();
        self.step(move |state, _| {
            state.filters.push(Filter::Leaf(FilterLeaf::IsNull {
                field: Ident::new(field.as_str())?,
            }));
            Ok(())
        })
    }

    /// `field` is present and not null.
    pub fn where_not_null(self, field: &str) -> Self {
        let field = field.to_owned();
        self.step(move |state, _| {
            state.filters.push(Filter::Leaf(FilterLeaf::IsNotNull {
                field: Ident::new(field.as_str())?,
            }));
            Ok(())
        })
    }

    // ---- measures ------------------------------------------------------------------------------

    fn measure(
        self,
        field: Option<&str>,
        alias: String,
        build: impl Fn(Ident, Option<Ident>) -> Measure + Send + Sync + 'static,
    ) -> Self {
        let field = field.map(str::to_owned);
        self.step(move |state, _| {
            let field = field.as_deref().map(Ident::new).transpose()?;
            state.select.push(build(Ident::new(alias.as_str())?, field));
            Ok(())
        })
    }

    /// Row count, named `count`.
    pub fn count(self) -> Self {
        self.count_as("count")
    }

    /// Row count under `alias`.
    pub fn count_as(self, alias: &str) -> Self {
        self.measure(None, alias.to_owned(), |alias, _| Measure::Count {
            alias,
            filter: None,
        })
    }

    /// Count of the rows matching `filter`, under `alias`.
    pub fn count_if(self, alias: &str, filter: Filter) -> Self {
        self.measure(None, alias.to_owned(), move |alias, _| Measure::Count {
            alias,
            filter: Some(filter.clone()),
        })
    }

    /// Exact quantile `0 < q < 1` under `alias`.
    pub fn quantile(self, field: &str, q: f64, alias: &str) -> Self {
        let q = serde_json::Number::from_f64(q);
        let field = field.to_owned();
        let alias = alias.to_owned();
        self.step(move |state, _| {
            state.select.push(Measure::Quantile {
                alias: Ident::new(alias.as_str())?,
                field: Ident::new(field.as_str())?,
                q: q.clone().ok_or(Error::InvalidValue)?,
                filter: None,
            });
            Ok(())
        })
    }
}

macro_rules! field_measures {
    ($($name:ident, $named:ident, $variant:ident, $suffix:literal);* $(;)?) => {
        impl Query {$(
            #[doc = concat!("`", $suffix, "` of `field`, named `<field>_", $suffix, "`.")]
            pub fn $name(self, field: &str) -> Self {
                self.$named(field, &format!("{field}_{}", $suffix))
            }

            #[doc = concat!("`", $suffix, "` of `field` under `alias`.")]
            pub fn $named(self, field: &str, alias: &str) -> Self {
                self.measure(Some(field), alias.to_owned(), |alias, field| Measure::$variant {
                    alias,
                    field: field.expect("field measure"),
                    filter: None,
                })
            }
        )*}
    };
}

field_measures! {
    sum, sum_as, Sum, "sum";
    avg, avg_as, Avg, "avg";
    min, min_as, Min, "min";
    max, max_as, Max, "max";
    count_distinct, count_distinct_as, CountDistinct, "count_distinct";
}

impl Query {
    // ---- grouping, ordering, paging ------------------------------------------------------------

    /// Groups by `field`; call again for more.
    pub fn group_by(self, field: &str) -> Self {
        self.dimension(field, None)
    }

    /// Groups by `field`, naming the output column `alias`.
    pub fn group_by_as(self, field: &str, alias: &str) -> Self {
        self.dimension(field, Some(alias.to_owned()))
    }

    fn dimension(self, field: &str, alias: Option<String>) -> Self {
        let field = field.to_owned();
        self.step(move |state, _| {
            state.group_by.push(Dimension {
                field: Ident::new(field.as_str())?,
                alias: alias.as_deref().map(Ident::new).transpose()?,
            });
            Ok(())
        })
    }

    /// Orders ascending by an output column.
    pub fn order_by(self, key: &str) -> Self {
        self.order(key, OrderByDir::Asc)
    }

    /// Orders descending by an output column.
    pub fn order_by_desc(self, key: &str) -> Self {
        self.order(key, OrderByDir::Desc)
    }

    fn order(self, key: &str, dir: OrderByDir) -> Self {
        let key = key.to_owned();
        self.step(move |state, _| {
            state.order_by.push(OrderBy {
                key: Ident::new(key.as_str())?,
                dir,
                nulls: OrderByNulls::Last,
            });
            Ok(())
        })
    }

    /// Keeps at most `rows` rows.
    pub fn limit(self, rows: u64) -> Self {
        self.set(move |state| state.limit = Some(rows))
    }

    /// Skips `rows` rows.
    pub fn offset(self, rows: u64) -> Self {
        self.set(move |state| state.offset = Some(rows))
    }

    // ---- time ----------------------------------------------------------------------------------

    /// `from` inclusive, `to` exclusive, as RFC 3339 text or a `laravel::time::Timestamp`.
    pub fn between(self, from: impl ToString, to: impl ToString) -> Self {
        let (from, to) = (from.to_string(), to.to_string());
        self.set(move |state| {
            state.window = Some(TimeWindow::Absolute {
                from: from.clone(),
                to: to.clone(),
            });
        })
    }

    fn last(self, window: RelativeWindow) -> Self {
        self.set(move |state| state.window = Some(TimeWindow::Relative(window)))
    }

    /// The last `n` minutes, resolved by the core.
    pub fn last_minutes(self, n: u32) -> Self {
        self.last(RelativeWindow::Minutes(n))
    }

    /// The last `n` hours, resolved by the core.
    pub fn last_hours(self, n: u32) -> Self {
        self.last(RelativeWindow::Hours(n))
    }

    /// The last `n` days, resolved by the core.
    pub fn last_days(self, n: u32) -> Self {
        self.last(RelativeWindow::Days(n))
    }

    /// The last `n` weeks, resolved by the core.
    pub fn last_weeks(self, n: u32) -> Self {
        self.last(RelativeWindow::Weeks(n))
    }

    /// The last `n` months, resolved by the core.
    pub fn last_months(self, n: u32) -> Self {
        self.last(RelativeWindow::Months(n))
    }

    /// The timestamp column to filter on.
    pub fn time_field(self, field: &str) -> Self {
        let field = field.to_owned();
        self.step(move |state, _| {
            state.time_field = Some(Ident::new(field.as_str())?);
            Ok(())
        })
    }

    /// IANA zone for bucket boundaries.
    pub fn timezone(self, zone: &str) -> Self {
        let zone = zone.to_owned();
        self.set(move |state| state.timezone.clone_from(&zone))
    }

    /// First day of a week bucket.
    pub fn week_start(self, day: TimeWeekStart) -> Self {
        self.set(move |state| state.week_start = day)
    }

    /// Time bucket of an aggregate, or the cohort grain of a retention.
    pub fn bucket(self, bucket: TimeBucket) -> Self {
        self.set(move |state| state.bucket = bucket)
    }

    /// Hourly buckets.
    pub fn hourly(self) -> Self {
        self.bucket(TimeBucket::Hour)
    }

    /// Daily buckets.
    pub fn daily(self) -> Self {
        self.bucket(TimeBucket::Day)
    }

    /// Weekly buckets.
    pub fn weekly(self) -> Self {
        self.bucket(TimeBucket::Week)
    }

    /// Monthly buckets.
    pub fn monthly(self) -> Self {
        self.bucket(TimeBucket::Month)
    }

    // ---- funnel, retention, threshold ----------------------------------------------------------

    /// The field identifying the actor.
    pub fn identity(self, field: &str) -> Self {
        let field = field.to_owned();
        self.step(move |state, _| {
            state.identity = Some(Ident::new(field.as_str())?);
            Ok(())
        })
    }

    /// Funnel time budget, e.g. `1.days()`.
    pub fn within(self, duration: impl IntoSeconds) -> Self {
        let seconds = duration.into_seconds();
        self.step(move |state, _| {
            state.within = Some(seconds.clone()?);
            Ok(())
        })
    }

    /// Funnel steps in any order.
    pub fn any_order(self) -> Self {
        self.set(|state| state.mode = Some(FunnelMode::AnyOrder))
    }

    /// Event counted as a return; the cohort event when not set.
    pub fn return_event(self, event: &str) -> Self {
        let event = event.to_owned();
        self.step(move |state, _| {
            state.return_event = Some(Ident::new(event.as_str())?);
            Ok(())
        })
    }

    /// Retention offsets in days.
    pub fn days(self, offsets: impl IntoIterator<Item = u64>) -> Self {
        self.offsets(offsets, RetentionOffsetUnit::Day)
    }

    /// Retention offsets in weeks.
    pub fn weeks(self, offsets: impl IntoIterator<Item = u64>) -> Self {
        self.offsets(offsets, RetentionOffsetUnit::Week)
    }

    /// Retention offsets in months.
    pub fn months(self, offsets: impl IntoIterator<Item = u64>) -> Self {
        self.offsets(offsets, RetentionOffsetUnit::Month)
    }

    fn offsets(self, offsets: impl IntoIterator<Item = u64>, unit: RetentionOffsetUnit) -> Self {
        let offsets: Vec<u64> = offsets.into_iter().collect();
        self.set(move |state| state.offsets = Some((offsets.clone(), unit)))
    }

    /// Breach when the windowed measure is at least `value`.
    pub fn threshold(self, value: impl IntoScalar) -> Self {
        self.threshold_op(ThresholdOp::Gte, value)
    }

    /// Breach when the windowed measure compares to `value` by `op`.
    pub fn threshold_op(self, op: ThresholdOp, value: impl IntoScalar) -> Self {
        let value = value.into_scalar();
        self.step(move |state, _| {
            let Scalar::Number(number) = value.clone()? else {
                return Err(Error::InvalidValue);
            };
            state.threshold = true;
            state.breach = Some((op, number));
            Ok(())
        })
    }

    fn window_seconds(self, seconds: u64) -> Self {
        self.set(move |state| state.window_seconds = Some(seconds))
    }

    /// Threshold window of `n` seconds.
    pub fn per_seconds(self, n: u64) -> Self {
        self.window_seconds(n)
    }

    /// Threshold window of `n` minutes.
    pub fn per_minutes(self, n: u64) -> Self {
        self.window_seconds(n.saturating_mul(60))
    }

    /// Threshold window of `n` hours.
    pub fn per_hours(self, n: u64) -> Self {
        self.window_seconds(n.saturating_mul(3600))
    }

    /// Continuously evaluated threshold window.
    pub fn sliding(self) -> Self {
        self.set(|state| state.window_mode = Some(ThresholdWindowMode::Sliding))
    }

    /// Fixed threshold windows.
    pub fn tumbling(self) -> Self {
        self.set(|state| state.window_mode = Some(ThresholdWindowMode::Tumbling))
    }

    // ---- log presets ---------------------------------------------------------------------------

    /// p95 `request_time` and request count per `endpoint`, slowest first.
    pub fn slowest_endpoints(self, n: u64) -> Self {
        self.set(|state| {
            state.select.clear();
            state.group_by.clear();
            state.order_by.clear();
        })
        .quantile("request_time", 0.95, "p95_request_time")
        .count_as("requests")
        .group_by("endpoint")
        .order_by_desc("p95_request_time")
        .limit(n)
    }

    /// `requests` and `errors` (`status >= 400`) as two measures; the spec has no division.
    pub fn error_rate(self) -> Self {
        self.set(|state| {
            state.select.clear();
            state.order_by.clear();
        })
        .count_as("requests")
        .step(|state, _| {
            state.select.push(Measure::Count {
                alias: Ident::new("errors")?,
                filter: Some(leaf("status", Op::Gte, 400.into_scalar()?)?),
            });
            Ok(())
        })
        .order_by_desc("errors")
    }

    /// Replaces the grouping with `endpoint`.
    pub fn by_endpoint(self) -> Self {
        self.set(|state| state.group_by.clear())
            .group_by("endpoint")
    }

    // ---- limits, cache, output -----------------------------------------------------------------

    /// Lowers limits for this query; the core clamps them to the configured ceilings.
    pub fn with_limits(self, limits: SpecLimits) -> Self {
        self.set(move |state| state.limits = Some(limits.clone()))
    }

    /// Asks for the answer to be cached for `ttl`. **Not supported yet:** nothing caches
    /// in-process, so running such a query returns [`Error::CacheUnsupported`].
    pub fn cached(self, ttl: impl IntoSeconds) -> Self {
        let ttl = ttl.into_seconds();
        self.step(move |state, _| {
            state.cache = Some(Cache {
                ttl_seconds: ttl.clone()?,
                refresh: false,
            });
            Ok(())
        })
    }

    /// Sets the spec's output. A file output is run with [`Query::export`], not [`Query::get`].
    pub fn output(self, output: Output) -> Self {
        self.set(move |state| state.output = Some(output.clone()))
    }

    // ---- terminals -----------------------------------------------------------------------------

    /// The spec this chain describes, validated by the core. A query from `Astrolab::report` has
    /// no spec until [`Query::get`] looks the report up.
    pub fn to_spec(&self, config: &Config) -> Result<Spec, Error> {
        if let Some(name) = &self.report {
            return Err(Error::UnknownReport {
                name: astrolab::error::SafeName::from_bytes(name.as_bytes()),
            });
        }
        let mut state = State::default();
        for step in &self.steps {
            step(&mut state, config)?;
        }
        let spec = state.into_spec()?;
        spec.validate()?;
        Ok(spec)
    }

    /// Replaces a report name with the registered report's chain followed by this one.
    pub(crate) fn resolved(self, reports: &Reports) -> Result<Self, Error> {
        let Some(name) = &self.report else {
            return Ok(self);
        };
        let base = reports.get(name)?.query(Self::new()).named(name);
        Ok(Self {
            report: base.report,
            steps: base.steps.into_iter().chain(self.steps).collect(),
        })
    }

    /// Runs the query through the application's [`Astrolab`] service.
    ///
    /// # Panics
    ///
    /// Panics outside an application context, as `laravel::resolve` does.
    pub async fn get(&self) -> Result<QueryResult, Error> {
        let (astrolab, spec) = self.built().await?;
        astrolab.execute(spec).await
    }

    /// Runs the query and writes the answer to `filename` under `storage.export_dir`. The
    /// extension picks the format (`.csv` or `.ndjson`). A file that is there already is left
    /// alone, unless an earlier [`Query::output`] set `overwrite`.
    ///
    /// # Panics
    ///
    /// Panics outside an application context, as `laravel::resolve` does.
    pub async fn export(&self, filename: &str) -> Result<ExportResult, Error> {
        let (astrolab, mut spec) = self.built().await?;
        let (compression, overwrite) = export::file_output(&spec)
            .map_or((Compression::None, false), |output| {
                (output.compression, output.overwrite)
            });
        spec.output = Some(export::output_for(filename, compression, overwrite)?);
        astrolab.export(spec).await
    }

    /// The service and the validated spec, with a named report looked up.
    async fn built(&self) -> Result<(Inject<Astrolab>, Spec), Error> {
        let astrolab = laravel::resolve::<Astrolab>()
            .await
            .map_err(|_| Error::NotRegistered)?;
        let mut query = self.clone();
        if query.report.is_some() {
            let reports = laravel::resolve::<Reports>().await.map_err(|error| {
                match error.downcast_ref::<Error>() {
                    Some(error) => error.clone(),
                    None => Error::NotRegistered,
                }
            })?;
            query = query.resolved(&reports)?;
        }
        let spec = query.to_spec(astrolab.config())?;
        Ok((astrolab, spec))
    }
}

fn leaf(field: &str, op: Op, value: Scalar) -> Result<Filter, Error> {
    let field = Ident::new(field)?;
    Ok(Filter::Leaf(match op {
        Op::Eq => FilterLeaf::Eq { field, value },
        Op::Ne => FilterLeaf::Ne { field, value },
        Op::Lt => FilterLeaf::Lt { field, value },
        Op::Lte => FilterLeaf::Lte { field, value },
        Op::Gt => FilterLeaf::Gt { field, value },
        Op::Gte => FilterLeaf::Gte { field, value },
        Op::Contains => FilterLeaf::Contains { field, value },
        Op::StartsWith => FilterLeaf::StartsWith { field, value },
        Op::EndsWith => FilterLeaf::EndsWith { field, value },
    }))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Funnel,
    Retention,
}

/// Everything a chain has said, before it becomes one of the four query kinds.
struct State {
    report: Option<Ident>,
    source: Source,
    kind: Option<Kind>,
    threshold: bool,
    time_field: Option<Ident>,
    window: Option<TimeWindow>,
    bucket: TimeBucket,
    timezone: String,
    week_start: TimeWeekStart,
    events: Vec<Ident>,
    filters: Vec<Filter>,
    select: Vec<Measure>,
    group_by: Vec<Dimension>,
    order_by: Vec<OrderBy>,
    limit: Option<u64>,
    offset: Option<u64>,
    funnel: Vec<spec::Step>,
    identity: Option<Ident>,
    within: Option<u64>,
    mode: Option<FunnelMode>,
    cohort_event: Option<Ident>,
    return_event: Option<Ident>,
    offsets: Option<(Vec<u64>, RetentionOffsetUnit)>,
    breach: Option<(ThresholdOp, serde_json::Number)>,
    window_seconds: Option<u64>,
    window_mode: Option<ThresholdWindowMode>,
    limits: Option<SpecLimits>,
    cache: Option<Cache>,
    output: Option<Output>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            report: None,
            source: Source::Events { name: None },
            kind: None,
            threshold: false,
            time_field: None,
            window: None,
            bucket: TimeBucket::None,
            timezone: "UTC".into(),
            week_start: TimeWeekStart::Monday,
            events: Vec::new(),
            filters: Vec::new(),
            select: Vec::new(),
            group_by: Vec::new(),
            order_by: Vec::new(),
            limit: None,
            offset: None,
            funnel: Vec::new(),
            identity: None,
            within: None,
            mode: None,
            cohort_event: None,
            return_event: None,
            offsets: None,
            breach: None,
            window_seconds: None,
            window_mode: None,
            limits: None,
            cache: None,
            output: None,
        }
    }
}

fn some<T>(items: Vec<T>) -> Option<Vec<T>> {
    (!items.is_empty()).then_some(items)
}

/// Refuses the first call that was made but that this kind of query has no place for.
fn refuse(calls: &[(&'static str, bool)]) -> Result<(), Error> {
    match calls.iter().find(|(_, made)| *made) {
        Some(&(method, _)) => Err(Error::NotApplicable { method }),
        None => Ok(()),
    }
}

impl State {
    fn into_spec(mut self) -> Result<Spec, Error> {
        let window = self.window.take().ok_or(Error::MissingTimeWindow)?;
        let filter = match self.filters.len() {
            0 => None,
            1 => self.filters.pop(),
            _ => Some(Filter::All {
                all: std::mem::take(&mut self.filters),
            }),
        };
        let funnel_only = [
            ("within", self.within.is_some()),
            ("any_order", self.mode.is_some()),
        ];
        let retention_only = [
            ("return_event", self.return_event.is_some()),
            ("days", self.offsets.is_some()),
        ];
        let threshold_only = [
            ("threshold", self.threshold),
            ("per_minutes", self.window_seconds.is_some()),
            ("sliding", self.window_mode.is_some()),
        ];
        let measured = [
            ("events", !self.events.is_empty()),
            ("measure", !self.select.is_empty()),
            ("order_by", !self.order_by.is_empty()),
            ("limit", self.limit.is_some()),
            ("offset", self.offset.is_some()),
        ];
        let identity = [("identity", self.identity.is_some())];
        let mut bucket = self.bucket;
        let query = match self.kind {
            Some(Kind::Funnel) => {
                refuse(&measured)?;
                refuse(&retention_only)?;
                refuse(&threshold_only)?;
                spec::Query::Funnel(Funnel {
                    steps: self.funnel,
                    identity: self.identity.ok_or(Error::Incomplete {
                        missing: "identity",
                    })?,
                    within_seconds: self.within.ok_or(Error::Incomplete { missing: "within" })?,
                    mode: self.mode.unwrap_or(FunnelMode::Ordered),
                    filter,
                    group_by: some(self.group_by),
                })
            }
            Some(Kind::Retention) => {
                refuse(&measured)?;
                refuse(&funnel_only)?;
                refuse(&threshold_only)?;
                refuse(&[("group_by", !self.group_by.is_empty())])?;
                // For retention the bucket calls pick the cohort grain.
                let cohort_bucket = match std::mem::replace(&mut bucket, TimeBucket::None) {
                    TimeBucket::Day => RetentionCohortBucket::Day,
                    TimeBucket::Week => RetentionCohortBucket::Week,
                    TimeBucket::Month => RetentionCohortBucket::Month,
                    TimeBucket::None => {
                        return Err(Error::Incomplete { missing: "weekly" });
                    }
                    _ => return Err(Error::NotApplicable { method: "bucket" }),
                };
                let (offsets, offset_unit) =
                    self.offsets.ok_or(Error::Incomplete { missing: "days" })?;
                spec::Query::Retention(Retention {
                    cohort_event: self.cohort_event.ok_or(Error::Incomplete {
                        missing: "retention",
                    })?,
                    return_event: self.return_event,
                    identity: self.identity.ok_or(Error::Incomplete {
                        missing: "identity",
                    })?,
                    cohort_bucket,
                    offsets,
                    offset_unit,
                    filter,
                })
            }
            None if self.threshold => {
                refuse(&funnel_only)?;
                refuse(&retention_only)?;
                refuse(&identity)?;
                refuse(&[("offset", self.offset.is_some())])?;
                let mut select = self.select.into_iter();
                let (Some(measure), None) = (select.next(), select.next()) else {
                    return Err(Error::Incomplete {
                        missing: "exactly one measure",
                    });
                };
                let (op, value) = self.breach.ok_or(Error::Incomplete {
                    missing: "threshold",
                })?;
                spec::Query::Threshold(Threshold {
                    events: some(self.events),
                    filter,
                    measure,
                    group_by: some(self.group_by),
                    window_seconds: self.window_seconds.ok_or(Error::Incomplete {
                        missing: "per_minutes",
                    })?,
                    window_mode: self.window_mode.unwrap_or(ThresholdWindowMode::Tumbling),
                    op,
                    value,
                    order_by: some(self.order_by),
                    limit: self.limit,
                })
            }
            None => {
                refuse(&funnel_only)?;
                refuse(&retention_only)?;
                refuse(&threshold_only)?;
                refuse(&identity)?;
                spec::Query::Aggregate(Aggregate {
                    events: some(self.events),
                    filter,
                    select: self.select,
                    group_by: some(self.group_by),
                    order_by: some(self.order_by),
                    limit: self.limit,
                    offset: self.offset,
                })
            }
        };
        Ok(Spec {
            spec_version: SpecVersion::V1,
            report: self.report,
            source: self.source,
            time: Time {
                field: self.time_field,
                window,
                bucket,
                timezone: self.timezone,
                week_start: self.week_start,
            },
            query,
            limits: self.limits,
            output: self.output,
            cache: self.cache,
        })
    }
}
