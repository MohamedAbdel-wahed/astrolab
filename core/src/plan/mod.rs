//! Source planning, effective-window pruning, projected batches and Polars lazy predicates.
pub(crate) mod predicate;
mod record;
mod store;
pub use record::Record;
pub(crate) use record::json_bytes as record_bytes;

use crate::{
    Error,
    clock::Clock,
    compact::{
        first_seen::IdentityField,
        manifest::{Manifest, Part},
    },
    config::{Config, LogParser, SourceConfig},
    error::{IoKind, LimitName},
    limits::{self, Limits},
    parsers::{self, Line, LineParser, LineReader, MoneyPolicy, ParseStats},
    paths::SourceDir,
    result::EffectiveWindow,
    spec::*,
};
use polars::prelude::{DataFrame, Expr, IntoLazy, LazyFrame, NamedFrom, Series, col, lit};
use predicate::Diagnostics;
use serde_json::{Map, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{Seek, SeekFrom},
    path::Path,
    sync::PoisonError,
};
use store::Store;

/// Maximum rows per lazy scan batch; byte reservations additionally bound wide records.
pub const BATCH_ROWS: usize = 256;

/// A configured source layout. `Flat` also supports legacy unpartitioned sources and fixtures.
pub enum Input {
    /// Files immediately inside an already-contained directory.
    Flat(SourceDir),
    /// UTC `dt=YYYY-MM-DD` directories inside an already-contained directory.
    Partitioned(SourceDir),
}
/// One day, or the one flat directory.
struct Partition {
    /// Empty for a flat directory.
    dt: String,
    /// Absent when the day survives only in compacted parts.
    dir: Option<SourceDir>,
    /// In scan order: the order of the raw file names.
    files: Vec<RawFile>,
}
/// One raw file and what was compacted out of it.
struct RawFile {
    name: String,
    /// Whether the file was there when the query was planned.
    listed: bool,
    /// The writer of an `events-<writer_id>.ndjson` file, in a configured events store.
    writer: Option<String>,
    /// Committed parts, in commit order. They are read before the file.
    parts: Vec<Part>,
}
/// Where the raw files are. `Partitioned(None)` is a store with no `events/raw` directory.
enum Raw {
    Flat(SourceDir),
    Partitioned(Option<SourceDir>),
}

/// The raw files of every day a retention must look through for earlier occurrences, listed with
/// the window's files, before the manifest was loaded.
struct History {
    raw: Option<SourceDir>,
    /// `(dt, raw file names)`.
    days: Vec<(String, Vec<String>)>,
    /// The last day that can hold an occurrence inside the window or before it; `None` when the
    /// query reads another time field, which the day of a line does not bound.
    last_day: Option<String>,
}
impl History {
    fn list(source: &Ident, root: &Path, last_day: Option<String>) -> Result<Self, Error> {
        let raw = store::raw_root(source, root)?;
        let mut days = Vec::new();
        if let Some(raw) = &raw {
            for name in raw.list()? {
                let Some(dt) = name.strip_prefix("dt=") else {
                    continue;
                };
                if last_day.as_deref().is_none_or(|last| dt <= last) {
                    let files = raw.child(&name, "*.ndjson")?.list()?;
                    days.push((dt.to_owned(), files));
                }
            }
        }
        Ok(Self {
            raw,
            days,
            last_day,
        })
    }
}

/// An immutable, validated source plan. No input row is read while constructing it.
pub struct Plan {
    /// The query whose fields and predicates this plan projects.
    pub spec: Spec,
    /// Original resolved query range; funnel step 1 is anchored here.
    pub window: EffectiveWindow,
    /// Actual scan bounds, including funnel look-ahead.
    pub effective_window: EffectiveWindow,
    /// Clamped resource ceilings, including the planning partition ceiling.
    pub limits: Limits,
    /// Projected fields, deterministically ordered.
    pub fields: BTreeSet<Ident>,
    /// Name of the query timestamp field.
    pub time_field: Ident,
    /// Number of selected physical partitions (a flat directory is one).
    pub partitions_scanned: u64,
    pub(crate) source: Ident,
    pub(crate) source_config: SourceConfig,
    pub(crate) now: i64,
    partitions: Vec<Partition>,
    store: Option<Store>,
    /// Present for a retention over the configured store.
    history: Option<History>,
    /// The operator's `max_record_bytes`, which decided what compaction kept.
    stored_record_bytes: u64,
    /// The store's [`Manifest::deletions`] before anything was listed.
    deletions: u64,
    /// What a plan over the configured store is made again from.
    config: Option<Box<Config>>,
}

/// Plans the configured source.
///
/// Events are the raw layout written by `Ingestor` together with the parts its compaction manifest
/// lists. A store into which nothing has been ingested (`storage.root`, its `events/` or its
/// `events/raw/` does not exist; ingest creates all three) is an empty store, not an error. A log
/// source whose directory does not exist stays an error.
pub fn build(spec: &Spec, config: &Config, clock: &dyn Clock) -> Result<Plan, Error> {
    build_with_hook(spec, config, clock, &mut || {})
}
/// Test seam: runs `between` after the raw files are listed and before the manifest is loaded.
#[doc(hidden)]
pub fn build_with_hook(
    spec: &Spec,
    config: &Config,
    clock: &dyn Clock,
    between: &mut dyn FnMut(),
) -> Result<Plan, Error> {
    let (name, sc) = source(spec, config)?;
    // Before the listing: a prune that starts after this moves it.
    let deletions = match sc {
        SourceConfig::Events { .. } => Manifest::load(Path::new(&config.storage.root))
            .map(|m| m.deletions)
            .unwrap_or(0),
        _ => 0,
    };
    let (raw, root) = match sc {
        SourceConfig::Logs { .. } => (Raw::Flat(SourceDir::open(config, name.as_str())?), None),
        SourceConfig::Events { .. } => {
            let root = Path::new(&config.storage.root);
            (Raw::Partitioned(store::raw_root(&name, root)?), Some(root))
        }
        SourceConfig::Database { .. } => return Err(Error::AnalysisUnsupported),
    };
    let mut made = plan(spec, config, clock, raw, root, between)?;
    if root.is_some() {
        made.deletions = deletions;
        made.config = Some(Box::new(config.clone()));
    }
    Ok(made)
}
/// Plans an explicitly supplied, contained input directory using the source's configured parser.
/// Useful for a caller with a preselected source snapshot, and for reproducible fixtures. Only the
/// files in `input` are read: compacted data belongs to the configured store, see [`build`].
pub fn build_with_input(
    spec: &Spec,
    config: &Config,
    clock: &dyn Clock,
    input: Input,
) -> Result<Plan, Error> {
    let raw = match input {
        Input::Flat(dir) => Raw::Flat(dir),
        Input::Partitioned(dir) => Raw::Partitioned(Some(dir)),
    };
    plan(spec, config, clock, raw, None, &mut || {})
}
fn plan(
    spec: &Spec,
    config: &Config,
    clock: &dyn Clock,
    raw: Raw,
    root: Option<&Path>,
    between: &mut dyn FnMut(),
) -> Result<Plan, Error> {
    spec.validate()?;
    let (name, sc) = source(spec, config)?;
    let window = config.resolve_window(&spec.time, clock)?;
    let now = clock.now_micros();
    let mut effective_window = window;
    if let Query::Funnel(f) = &spec.query {
        if f.mode != FunnelMode::Ordered {
            return Err(Error::AnalysisUnsupported);
        }
        let end = window
            .to
            .micros()
            .checked_add((f.within_seconds * 1_000_000) as i64)
            .ok_or_else(time_error)?;
        effective_window.to = crate::timestamp::Timestamp::from_micros(end.min(now))?;
    }
    if let Query::Retention(r) = &spec.query {
        if r.offset_unit != RetentionOffsetUnit::Day {
            return Err(Error::AnalysisUnsupported);
        }
        // Returns are read up to the end of the latest day any cohort can be asked about,
        // capped at now: stopping at `time.to` would count the unread ones as churned.
        if let Some(&last) = r.offsets.iter().max()
            && window.from.micros() < window.to.micros()
        {
            let tz = spec
                .time
                .timezone
                .parse::<chrono_tz::Tz>()
                .map_err(|_| Error::AnalysisUnsupported)?;
            let day = chrono::DateTime::from_timestamp_micros(window.to.micros() - 1)
                .ok_or_else(time_error)?
                .with_timezone(&tz)
                .date_naive();
            let after = last
                .checked_add(1)
                .and_then(|days| day.checked_add_days(chrono::Days::new(days)));
            let end = match after {
                Some(after) => crate::window::midnight(Some(after), tz)?.min(now),
                None => now,
            };
            effective_window.to =
                crate::timestamp::Timestamp::from_micros(end.max(window.to.micros()))?;
        }
    }
    let limits = limits::clamp(spec.limits.clone(), &config.limits);
    let default_time = match sc {
        SourceConfig::Logs {
            parser: LogParser::NginxCombinedRequestTime,
            ..
        } => "time_local",
        _ => "ts",
    };
    let time_field = spec.time.field.clone().unwrap_or(Ident::new(default_time)?);
    let mut fields = BTreeSet::from([time_field.clone()]);
    collect_query_fields(&spec.query, &mut fields)?;
    let queryable = match sc {
        SourceConfig::Events { queryable, .. }
        | SourceConfig::Logs { queryable, .. }
        | SourceConfig::Database { queryable, .. } => queryable,
    };
    for field in &fields {
        if !queryable.is_empty() && !queryable.contains(field) {
            return Err(Error::FieldNotAllowed {
                field: field.clone(),
            });
        }
    }
    if let SourceConfig::Logs { parser, .. } = sc {
        for m in measures(&spec.query) {
            if matches!(
                m,
                Measure::Sum { .. } | Measure::Avg { .. } | Measure::Quantile { .. }
            ) && let Some(f) = measure_field(m)
            {
                let incompatible = match parser {
                    LogParser::NginxCombinedRequestTime => {
                        parsers::nginx::CANONICAL_FIELDS.contains(&f.as_str())
                            && !matches!(f.as_str(), "status" | "body_bytes_sent" | "request_time")
                    }
                    _ => matches!(
                        f.as_str(),
                        "ts" | "level" | "channel" | "message" | "context"
                    ),
                };
                if incompatible {
                    return Err(Error::NumericFieldRequired { field: f.clone() });
                }
            }
        }
    }
    let max_partitions = limits.max_partitions_scanned;
    let too_many = || Error::LimitExceeded {
        limit: LimitName::MaxPartitionsScanned,
        value: max_partitions,
    };
    // Before the manifest is loaded, like the window's files: see the `store` module docs.
    let history = match (&spec.query, root) {
        (Query::Retention(_), Some(root)) => {
            let last_day = (time_field.as_str() == default_time)
                .then(|| {
                    // Only an occurrence before a cohort event of the window matters.
                    let last = window.to.micros().saturating_sub(1);
                    chrono::DateTime::from_timestamp_micros(last)
                        .map(|t| t.date_naive().to_string())
                        .ok_or_else(time_error)
                })
                .transpose()?;
            Some(History::list(&name, root, last_day)?)
        }
        _ => None,
    };
    // The index holds the first `ts` of the three identity columns, nothing else.
    let indexed = matches!(&spec.query, Query::Retention(r)
        if IdentityField::from_name(r.identity.as_str()).is_some())
        && time_field.as_str() == default_time;
    // Keyed by dt, so days iterate in name order; a flat directory is the one key "".
    let mut days = BTreeMap::<String, Option<(SourceDir, Vec<String>)>>::new();
    let mut add = |dt: String, dir: SourceDir| -> Result<(), Error> {
        if days.len() as u64 >= max_partitions {
            return Err(too_many());
        }
        let files = dir.list()?;
        days.insert(dt, Some((dir, files)));
        Ok(())
    };
    // Which days a manifest may add to the listing: those of the window, or any.
    let mut wanted: Option<(String, String)> = None;
    let mut any_day = false;
    match raw {
        Raw::Flat(dir) => add(String::new(), dir)?,
        Raw::Partitioned(raw_dir) if time_field.as_str() == default_time => {
            let start = effective_window.from.micros().div_euclid(86_400_000_000);
            let end = effective_window
                .to
                .micros()
                .saturating_sub(1)
                .div_euclid(86_400_000_000);
            // Bound planned directories BEFORE materialising the date range or opening any row.
            let count = if effective_window.to.micros() <= effective_window.from.micros() {
                0
            } else {
                (end - start + 1) as u64
            };
            if count > max_partitions {
                return Err(too_many());
            }
            let date = |day: i64| {
                chrono::DateTime::from_timestamp(day * 86400, 0)
                    .map(|t| t.date_naive().to_string())
                    .ok_or_else(time_error)
            };
            if count > 0 {
                wanted = Some((date(start)?, date(end)?));
            }
            if let Some(raw_dir) = raw_dir {
                for day in start..=end {
                    let date = date(day)?;
                    match raw_dir.child(&format!("dt={date}"), "*.ndjson") {
                        Ok(dir) => add(date, dir)?,
                        Err(Error::IoError {
                            kind: IoKind::NotFound,
                            ..
                        }) => {}
                        Err(e) => return Err(e),
                    }
                }
            }
        }
        Raw::Partitioned(raw_dir) => {
            any_day = true;
            if let Some(raw_dir) = raw_dir {
                for name in raw_dir.list()? {
                    if let Some(dt) = name.strip_prefix("dt=") {
                        add(dt.to_owned(), raw_dir.child(&name, "*.ndjson")?)?;
                    }
                }
            }
        }
    }
    // Loaded once, and after the listing: see the `store` module docs.
    between();
    let store = root.map(|root| Store::load(root, indexed)).transpose()?;
    let mut parts = BTreeMap::<(&str, &str), Vec<Part>>::new();
    if let Some(store) = &store {
        let selected = |dt: &str| {
            any_day
                || wanted
                    .as_ref()
                    .is_some_and(|(from, to)| (from.as_str()..=to.as_str()).contains(&dt))
        };
        let manifest = &store.manifest;
        for part in manifest.parts.iter().filter(|p| selected(&p.dt)) {
            parts
                .entry((&part.dt, &part.writer_id))
                .or_default()
                .push(part.clone());
        }
        for dt in parts.keys().map(|(dt, _)| *dt).chain(
            manifest
                .raw
                .iter()
                .map(|c| c.dt.as_str())
                .filter(|dt| selected(dt)),
        ) {
            days.entry(dt.to_owned()).or_default();
        }
        if days.len() as u64 > max_partitions {
            return Err(too_many());
        }
    }
    let partitions: Vec<Partition> = days
        .into_iter()
        .map(|(dt, listing)| {
            let (dir, names) = match listing {
                Some((dir, names)) => (Some(dir), names),
                None => (None, Vec::new()),
            };
            let mut files = BTreeMap::new();
            for name in names {
                let writer = store.as_ref().and_then(|_| writer_of(&name));
                let file = RawFile {
                    name: name.clone(),
                    listed: true,
                    writer: writer.map(str::to_owned),
                    parts: Vec::new(),
                };
                files.insert(name, file);
            }
            for ((_, writer), listed_parts) in parts.iter().filter(|((day, _), _)| *day == dt) {
                // A writer whose raw file is gone keeps the place its file name had.
                let name = format!("events-{writer}.ndjson");
                files
                    .entry(name.clone())
                    .or_insert_with(|| RawFile {
                        name,
                        listed: false,
                        writer: Some((*writer).to_owned()),
                        parts: Vec::new(),
                    })
                    .parts = listed_parts.clone();
            }
            Partition {
                dt,
                dir,
                files: files.into_values().collect(),
            }
        })
        .collect();
    drop(parts);
    let partitions_scanned = partitions.len() as u64;
    Ok(Plan {
        spec: spec.clone(),
        window,
        effective_window,
        limits,
        fields,
        time_field,
        partitions_scanned,
        source: name,
        source_config: sc.clone(),
        now,
        partitions,
        store,
        history,
        stored_record_bytes: config.limits.max_record_bytes,
        deletions: 0,
        config: None,
    })
}
/// The instant a plan was made at, so that making it again resolves the same window.
struct At(i64);
impl Clock for At {
    fn now_micros(&self) -> i64 {
        self.0
    }
}
fn writer_of(file: &str) -> Option<&str> {
    file.strip_prefix("events-")?.strip_suffix(".ndjson")
}
fn source<'a>(spec: &Spec, c: &'a Config) -> Result<(Ident, &'a SourceConfig), Error> {
    let name = match &spec.source {
        Source::Events { name } => name.clone().unwrap_or(Ident::new("events")?),
        Source::Logs { name } | Source::Database { name, .. } => name.clone(),
    };
    let sc = c.sources.get(&name).ok_or_else(|| Error::SourceUnknown {
        source: name.clone(),
    })?;
    let compatible = matches!(
        (&spec.source, sc),
        (Source::Events { .. }, SourceConfig::Events { .. })
            | (Source::Logs { .. }, SourceConfig::Logs { .. })
            | (Source::Database { .. }, SourceConfig::Database { .. })
    );
    if !compatible {
        return Err(Error::SourceUnknown { source: name });
    }
    Ok((name, sc))
}
fn time_error() -> Error {
    Error::SpecInvalid {
        issue: crate::error::SpecIssue::TimeRange,
    }
}
pub(crate) fn measure_field(m: &Measure) -> Option<&Ident> {
    match m {
        Measure::Count { .. } => None,
        Measure::Sum { field, .. }
        | Measure::Avg { field, .. }
        | Measure::Min { field, .. }
        | Measure::Max { field, .. }
        | Measure::Quantile { field, .. }
        | Measure::CountDistinct { field, .. } => Some(field),
    }
}
pub(crate) fn measure_alias(m: &Measure) -> &Ident {
    match m {
        Measure::Count { alias, .. }
        | Measure::Sum { alias, .. }
        | Measure::Avg { alias, .. }
        | Measure::Min { alias, .. }
        | Measure::Max { alias, .. }
        | Measure::Quantile { alias, .. }
        | Measure::CountDistinct { alias, .. } => alias,
    }
}
pub(crate) fn measure_filter(m: &Measure) -> Option<&Filter> {
    match m {
        Measure::Count { filter, .. }
        | Measure::Sum { filter, .. }
        | Measure::Avg { filter, .. }
        | Measure::Min { filter, .. }
        | Measure::Max { filter, .. }
        | Measure::Quantile { filter, .. }
        | Measure::CountDistinct { filter, .. } => filter.as_ref(),
    }
}
fn measures(q: &Query) -> Vec<&Measure> {
    match q {
        Query::Aggregate(a) => a.select.iter().collect(),
        Query::Threshold(t) => vec![&t.measure],
        _ => vec![],
    }
}
fn filter_fields(f: &Filter, fields: &mut BTreeSet<Ident>) {
    match f {
        Filter::All { all } => {
            for f in all {
                filter_fields(f, fields)
            }
        }
        Filter::Any { any } => {
            for f in any {
                filter_fields(f, fields)
            }
        }
        Filter::Not { not } => filter_fields(not, fields),
        Filter::Leaf(l) => {
            fields.insert(predicate::leaf_field(l).clone());
        }
    }
}
pub(crate) fn dimensions(q: &Query) -> &[Dimension] {
    match q {
        Query::Aggregate(a) => a.group_by.as_deref(),
        Query::Funnel(f) => f.group_by.as_deref(),
        Query::Threshold(t) => t.group_by.as_deref(),
        _ => None,
    }
    .unwrap_or(&[])
}
fn query_filter(q: &Query) -> Option<&Filter> {
    match q {
        Query::Aggregate(a) => a.filter.as_ref(),
        Query::Funnel(f) => f.filter.as_ref(),
        Query::Retention(r) => r.filter.as_ref(),
        Query::Threshold(t) => t.filter.as_ref(),
    }
}
fn collect_query_fields(q: &Query, fields: &mut BTreeSet<Ident>) -> Result<(), Error> {
    for d in dimensions(q) {
        fields.insert(d.field.clone());
    }
    if let Some(f) = query_filter(q) {
        filter_fields(f, fields);
    }
    for m in measures(q) {
        if let Some(f) = measure_field(m) {
            fields.insert(f.clone());
        }
        if let Some(f) = measure_filter(m) {
            filter_fields(f, fields);
        }
    }
    match q {
        Query::Aggregate(a) if a.events.is_some() => {
            fields.insert(Ident::new("event")?);
        }
        Query::Threshold(t) if t.events.is_some() => {
            fields.insert(Ident::new("event")?);
        }
        Query::Funnel(f) => {
            fields.insert(f.identity.clone());
            for s in &f.steps {
                if let Some(f) = &s.filter {
                    filter_fields(f, fields);
                }
            }
            fields.insert(Ident::new("event")?);
        }
        Query::Retention(r) => {
            fields.insert(r.identity.clone());
            fields.insert(Ident::new("event")?);
        }
        _ => {}
    }
    Ok(())
}
impl Plan {
    /// Builds a lazy filter and projection for a bounded source batch. Leaves preserve exact
    /// JSON domains in scan kernels; boolean composition and time pushdown are Polars expressions.
    pub(crate) fn lazy_batch(
        &self,
        rows: &[Record],
        d: &mut Diagnostics,
    ) -> Result<LazyFrame, Error> {
        let mut columns: Vec<polars::prelude::Column> = vec![
            Series::new("_row".into(), (0..rows.len() as u32).collect::<Vec<_>>()).into(),
            Series::new(
                "_ts".into(),
                rows.iter().map(|r| r.timestamp).collect::<Vec<_>>(),
            )
            .into(),
        ];
        let mut masks = Vec::new();
        let expr = if let Some(f) = query_filter(&self.spec.query) {
            compile_filter(f, &mut masks)
        } else {
            lit(true)
        };
        let mut leaves = vec![Vec::with_capacity(rows.len()); masks.len()];
        let mut events = Vec::with_capacity(rows.len());
        for row in rows {
            d.begin_row();
            for (idx, l) in masks.iter().enumerate() {
                leaves[idx].push(predicate::eval_leaf(l, row, d));
            }
            let event_matches = match &self.spec.query {
                Query::Aggregate(a) => a.events.as_ref().is_none_or(|es| {
                    es.iter()
                        .any(|e| row.get("event").as_str() == Some(e.as_str()))
                }),
                Query::Threshold(t) => t.events.as_ref().is_none_or(|es| {
                    es.iter()
                        .any(|e| row.get("event").as_str() == Some(e.as_str()))
                }),
                _ => true,
            };
            // Collect warnings once per source row across every applicable predicate scope.
            // Kernels still evaluate their filters, but their diagnostic scratch is discarded.
            if event_matches
                && query_filter(&self.spec.query).is_none_or(|f| predicate::eval(f, row, d))
            {
                for measure in measures(&self.spec.query) {
                    if let Some(filter) = measure_filter(measure) {
                        predicate::eval(filter, row, d);
                    }
                }
                if let Query::Funnel(q) = &self.spec.query {
                    for step in &q.steps {
                        if row.get("event").as_str() == Some(step.event.as_str())
                            && let Some(filter) = &step.filter
                        {
                            predicate::eval(filter, row, d);
                        }
                    }
                }
            }
            d.end_row();
            events.push(event_matches);
        }
        for (i, mask) in leaves.into_iter().enumerate() {
            columns.push(Series::new(format!("_p{i}").into(), mask).into());
        }
        columns.push(Series::new("_events".into(), events).into());
        // Project the requested values only. Encoded JSON preserves heterogeneous source types;
        // custom analysis kernels consume the corresponding exact Record cells.
        let mut projection = vec![col("_row")];
        for (i, f) in self.fields.iter().enumerate() {
            let name = format!("_f{i}");
            let values: Vec<String> = rows.iter().map(|r| r.get(f.as_str()).to_string()).collect();
            columns.push(Series::new(name.clone().into(), values).into());
            projection.push(col(&name));
        }
        let df = DataFrame::new(rows.len(), columns).map_err(|_| Error::AnalysisUnsupported)?;
        Ok(df
            .lazy()
            .filter(
                col("_ts")
                    .gt_eq(lit(self.effective_window.from.micros()))
                    .and(col("_ts").lt(lit(self.effective_window.to.micros())))
                    .and(col("_events"))
                    .and(expr),
            )
            .select(projection))
    }
    /// Whether a prune has deleted something since this plan was made.
    pub(crate) fn outdated(&self) -> Result<bool, Error> {
        let Some(config) = &self.config else {
            return Ok(false);
        };
        Ok(Manifest::load(Path::new(&config.storage.root))?.deletions != self.deletions)
    }
    /// The same query planned again over what is there now; `None` for a plan of given files.
    pub(crate) fn again(&self) -> Result<Option<Plan>, Error> {
        self.config
            .as_ref()
            .map(|config| build(&self.spec, config, &At(self.now)))
            .transpose()
    }
    /// Whether parts have been pruned that only the index still remembers, and this query has no
    /// use for the index.
    pub(crate) fn history_pruned(&self) -> bool {
        self.store
            .as_ref()
            .is_some_and(|s| !s.indexed && s.manifest.pruned_before.is_some())
    }
    /// Whether this plan reads a store it can search for an identity's earlier occurrences.
    pub(crate) fn has_history(&self) -> bool {
        self.history.is_some() && self.store.is_some()
    }
    /// What the first-seen index holds for `values`, or `None` if the plan has no index to ask.
    pub(crate) fn indexed_first_seen<'a>(
        &self,
        event: &str,
        identity: &str,
        values: &'a BTreeSet<String>,
        budget: &crate::limits::runtime::Budget,
    ) -> Result<Option<BTreeMap<&'a str, crate::timestamp::Timestamp>>, Error> {
        let index = self.store.as_ref().and_then(|s| s.index.as_ref());
        let (Some(index), Some(field)) = (index, IdentityField::from_name(identity)) else {
            return Ok(None);
        };
        let mut index = index.lock().unwrap_or_else(PoisonError::into_inner);
        let found = index.lookup(event, field, values, &mut || budget.check())?;
        Ok(Some(found.found))
    }
    /// Hands `visit` the identity and time of every stored occurrence of `event` that the index
    /// does not cover: the raw tails of all days, and the parts too when there is no index. No
    /// filter and no money policy applies, and nothing is counted in the result's `meta`.
    pub(crate) fn history(
        &self,
        event: &str,
        identity: &str,
        budget: &mut crate::limits::runtime::Budget,
        visit: &mut dyn FnMut(&Value, i64),
    ) -> Result<(), Error> {
        let (Some(store), Some(history)) = (&self.store, &self.history) else {
            return Err(Error::FirstSeenUnavailable);
        };
        let parser = Parser::Events(parsers::ndjson::NdjsonParser::new(MoneyPolicy::none()));
        let mut into = Occurrences {
            event,
            identity,
            time_field: self.time_field.as_str(),
            budget,
            stats: ParseStats::default(),
            visit,
        };
        if store.index.is_none() {
            let last = history.last_day.as_deref();
            for part in &store.manifest.parts {
                if last.is_none_or(|last| part.dt.as_str() <= last) {
                    read_part(&store.part_dir(&part.dt)?, part, &parser, &mut into)?;
                }
            }
        }
        let Some(raw) = &history.raw else {
            return Ok(());
        };
        for (dt, names) in &history.days {
            into.budget.check()?;
            let dir = raw.child(&format!("dt={dt}"), "*.ndjson")?;
            for name in names {
                let consumed = writer_of(name).map(|writer| (store, writer, dt.as_str()));
                read_raw(
                    &self.source,
                    &dir,
                    name,
                    consumed,
                    self.stored_record_bytes,
                    &parser,
                    &mut into,
                )?;
            }
        }
        Ok(())
    }
    pub(crate) fn scan(
        &self,
        budget: &mut crate::limits::runtime::Budget,
        d: &mut Diagnostics,
        mut sink: impl FnMut(
            Vec<Record>,
            &mut crate::limits::runtime::Budget,
            &mut Diagnostics,
        ) -> Result<(), Error>,
    ) -> Result<ParseStats, Error> {
        d.missing = self.fields.iter().map(|f| f.as_str().to_owned()).collect();
        let mut scan = Scan {
            plan: self,
            budget,
            d,
            sink: &mut sink,
            stats: ParseStats::default(),
            batch: Vec::new(),
            batch_bytes: 0,
        };
        for partition in &self.partitions {
            let part_dir = match &self.store {
                Some(store) if partition.files.iter().any(|f| !f.parts.is_empty()) => {
                    Some(store.part_dir(&partition.dt)?)
                }
                _ => None,
            };
            for file in &partition.files {
                scan.budget.check()?;
                let parser = Parser::new(&self.source_config)?;
                if let Some(dir) = &part_dir {
                    for part in &file.parts {
                        read_part(dir, part, &parser, &mut scan)?;
                    }
                }
                if let Some(dir) = partition.dir.as_ref().filter(|_| file.listed) {
                    let consumed = match (&self.store, &file.writer) {
                        (Some(store), Some(writer)) => {
                            Some((store, writer.as_str(), partition.dt.as_str()))
                        }
                        _ => None,
                    };
                    read_raw(
                        &self.source,
                        dir,
                        &file.name,
                        consumed,
                        self.limits.max_record_bytes,
                        &parser,
                        &mut scan,
                    )?;
                }
            }
        }
        scan.finish()
    }
    fn deliver(
        &self,
        batch: &mut Vec<Record>,
        budget: &mut crate::limits::runtime::Budget,
        d: &mut Diagnostics,
        sink: &mut Sink<'_>,
    ) -> Result<(), Error> {
        budget.check()?;
        let selected = self
            .lazy_batch(batch, d)?
            .collect()
            .map_err(|_| Error::AnalysisUnsupported)?;
        let ids = selected
            .column("_row")
            .and_then(|c| c.u32())
            .map_err(|_| Error::AnalysisUnsupported)?;
        let mut keep = ids.into_no_null_iter().peekable();
        let mut out = Vec::new();
        for (i, row) in batch.drain(..).enumerate() {
            if keep.peek() == Some(&(i as u32)) {
                keep.next();
                out.push(row);
            }
        }
        // Declare column types from what the analysis actually received, so a result with no
        // rows (e.g. a threshold with no breach) still types its dimension and measure columns.
        let typed: Vec<&Ident> = dimensions(&self.spec.query)
            .iter()
            .map(|dim| &dim.field)
            .chain(
                measures(&self.spec.query)
                    .into_iter()
                    .filter_map(measure_field),
            )
            .collect();
        for row in &out {
            for field in &typed {
                d.observe(field.as_str(), row.get(field.as_str()));
            }
        }
        sink(out, budget, &mut Diagnostics::default())?;
        budget.check()
    }
}
type Sink<'a> = dyn FnMut(Vec<Record>, &mut crate::limits::runtime::Budget, &mut Diagnostics) -> Result<(), Error>
    + 'a;
/// The state of one pass over a plan: every record, whether it comes from a raw line or from a
/// part, is counted, filtered by time, projected and batched here.
struct Scan<'a, 'b> {
    plan: &'a Plan,
    budget: &'a mut crate::limits::runtime::Budget,
    d: &'a mut Diagnostics,
    sink: &'a mut Sink<'b>,
    stats: ParseStats,
    batch: Vec<Record>,
    batch_bytes: u64,
}
/// Whoever takes the records of the shared readers.
trait Reading {
    fn budget(&mut self) -> &mut crate::limits::runtime::Budget;
    fn stats(&mut self) -> &mut ParseStats;
    /// Takes one classified record; `None` is a skipped one.
    fn record(&mut self, map: Option<Map<String, Value>>) -> Result<(), Error>;
}

/// Reads one part. Its lines were classified when they were compacted, all but the money
/// policy, which is applied here.
fn read_part(
    dir: &SourceDir,
    part: &Part,
    parser: &Parser,
    into: &mut impl Reading,
) -> Result<(), Error> {
    let Parser::Events(parser) = parser else {
        return Err(Error::AnalysisUnsupported);
    };
    let (rows, reserved) = store::read_part(dir, part, into.budget())?;
    // The lines no row was made of, counted once per part.
    let stats = into.stats();
    stats.skipped_lines = stats.skipped_lines.saturating_add(part.skipped_lines);
    stats.oversize_lines = stats.oversize_lines.saturating_add(part.oversize_lines);
    for row in rows {
        into.budget().check()?;
        let row = parser.admit(row, into.stats())?;
        into.record(row.map(record::event_map))?;
    }
    into.budget().release(reserved);
    Ok(())
}

/// Reads a raw file; with `consumed` (the store, the writer and the day), from where its parts
/// end.
fn read_raw(
    source: &Ident,
    dir: &SourceDir,
    name: &str,
    consumed: Option<(&Store, &str, &str)>,
    max_record_bytes: u64,
    parser: &Parser,
    into: &mut impl Reading,
) -> Result<(), Error> {
    let io = |e: std::io::Error| Error::IoError {
        source: source.clone(),
        kind: e.kind().into(),
    };
    // One descriptor for the fingerprint and the tail, so both see the same file.
    let mut file = match dir.open_file(name) {
        Ok(file) => file.into_file(),
        // Removed by a prune, which only removes what was consumed to the end: nothing is left.
        Err(Error::IoError {
            kind: IoKind::NotFound,
            ..
        }) if consumed
            .is_some_and(|(store, writer, dt)| store.manifest.was_deleted(writer, dt)) =>
        {
            return Ok(());
        }
        Err(e) => return Err(e),
    };
    if let Some((store, writer, dt)) = consumed {
        let offset = store.manifest.resume_offset_edges(writer, dt, &mut file)?;
        file.seek(SeekFrom::Start(offset)).map_err(io)?;
    }
    let mut lines = LineReader::new(file, max_record_bytes);
    loop {
        into.budget().check()?;
        match lines.next_line().map_err(io)? {
            None => return Ok(()),
            Some(Line::TooLong) => {
                into.stats().skipped_lines += 1;
                into.stats().oversize_lines += 1;
            }
            Some(Line::Text(line)) => {
                let map = parser.parse(line, into.stats())?;
                into.record(map)?;
            }
        }
    }
}

/// The occurrences of one event, for [`Plan::history`].
struct Occurrences<'a> {
    event: &'a str,
    identity: &'a str,
    time_field: &'a str,
    budget: &'a mut crate::limits::runtime::Budget,
    /// Discarded: history is not part of the result's `meta`.
    stats: ParseStats,
    visit: &'a mut dyn FnMut(&Value, i64),
}
impl Reading for Occurrences<'_> {
    fn budget(&mut self) -> &mut crate::limits::runtime::Budget {
        self.budget
    }
    fn stats(&mut self) -> &mut ParseStats {
        &mut self.stats
    }
    fn record(&mut self, map: Option<Map<String, Value>>) -> Result<(), Error> {
        if let Some(map) = map
            && record::lookup(&map, "event").as_str() == Some(self.event)
            && let Some(ts) = record::timestamp(&map, self.time_field)
        {
            (self.visit)(record::lookup(&map, self.identity), ts);
        }
        Ok(())
    }
}

impl Reading for Scan<'_, '_> {
    fn budget(&mut self) -> &mut crate::limits::runtime::Budget {
        self.budget
    }
    fn stats(&mut self) -> &mut ParseStats {
        &mut self.stats
    }
    fn record(&mut self, map: Option<Map<String, Value>>) -> Result<(), Error> {
        let Some(map) = map else {
            self.stats.skipped_lines += 1;
            return Ok(());
        };
        let plan = self.plan;
        self.stats.rows_scanned += 1;
        self.budget.rows(self.stats.rows_scanned)?;
        // A missing alternate timestamp cannot satisfy the range.
        let Some(ts) = record::timestamp(&map, plan.time_field.as_str()) else {
            return Ok(());
        };
        if ts < plan.effective_window.from.micros() || ts >= plan.effective_window.to.micros() {
            return Ok(());
        }
        let fields = plan
            .fields
            .iter()
            .map(|f| {
                (
                    f.as_str().to_owned(),
                    record::lookup(&map, f.as_str()).clone(),
                )
            })
            .collect::<BTreeMap<_, _>>();
        for (f, v) in &fields {
            if !v.is_null() {
                self.d.missing.remove(f);
            }
        }
        let row = Record {
            timestamp: ts,
            writer_id: map
                .get("writer_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            ingest_seq: map
                .get("ingest_seq")
                .and_then(Value::as_u64)
                .unwrap_or(self.stats.rows_scanned),
            fields,
        };
        // Reserve source batch, its JSON encoding and Arrow representation.
        let bytes = row.bytes().saturating_mul(4);
        self.budget.reserve(bytes)?;
        self.batch_bytes += bytes;
        self.batch.push(row);
        if self.batch.len() == BATCH_ROWS || self.batch_bytes >= 1_048_576 {
            self.flush()?;
        }
        Ok(())
    }
}
impl Scan<'_, '_> {
    fn flush(&mut self) -> Result<(), Error> {
        self.plan
            .deliver(&mut self.batch, self.budget, self.d, self.sink)?;
        self.budget.release(self.batch_bytes);
        self.batch_bytes = 0;
        Ok(())
    }
    fn finish(mut self) -> Result<ParseStats, Error> {
        if !self.batch.is_empty() {
            self.flush()?;
        }
        self.budget.check()?;
        Ok(self.stats)
    }
}
fn compile_filter<'a>(f: &'a Filter, leaves: &mut Vec<&'a FilterLeaf>) -> Expr {
    match f {
        Filter::All { all } => all
            .iter()
            .fold(lit(true), |e, f| e.and(compile_filter(f, leaves))),
        Filter::Any { any } => any
            .iter()
            .fold(lit(false), |e, f| e.or(compile_filter(f, leaves))),
        Filter::Not { not } => compile_filter(not, leaves).not(),
        Filter::Leaf(l) => {
            let i = leaves.len();
            leaves.push(l);
            col(format!("_p{i}"))
        }
    }
}
enum Parser {
    Events(parsers::ndjson::NdjsonParser),
    // Boxed: the nginx parser (compiled endpoint rules and format) is several times larger than
    // the others. Built once per input file, so the allocation is immaterial.
    Nginx(Box<parsers::nginx::NginxParser>),
    Laravel(parsers::laravel::LaravelParser),
    Jsonl(parsers::jsonl::JsonlParser),
}
impl Parser {
    fn new(sc: &SourceConfig) -> Result<Self, Error> {
        Ok(match sc {
            SourceConfig::Events { .. } => Self::Events(parsers::ndjson::NdjsonParser::new(
                MoneyPolicy::from_source(sc),
            )),
            SourceConfig::Logs {
                parser: LogParser::NginxCombinedRequestTime,
                log_format,
                endpoint_rules,
                unmatched_endpoint,
                ..
            } => Self::Nginx(Box::new(parsers::nginx::NginxParser::with_format(
                log_format
                    .as_deref()
                    .unwrap_or(parsers::nginx::COMBINED_REQUEST_TIME),
                endpoint_rules.clone(),
                *unmatched_endpoint,
            )?)),
            SourceConfig::Logs {
                parser: LogParser::Laravel,
                ..
            } => Self::Laravel(parsers::laravel::LaravelParser::from_source(sc)?),
            SourceConfig::Logs { field_map, .. } => {
                let map = match field_map {
                    Some(m) => parsers::jsonl::JsonlFieldMap::new(
                        &m.ts, &m.level, &m.channel, &m.message, "context",
                    )?,
                    None => Default::default(),
                };
                Self::Jsonl(parsers::jsonl::JsonlParser::from_source(sc, map)?)
            }
            _ => return Err(Error::AnalysisUnsupported),
        })
    }
    fn parse(
        &self,
        line: &[u8],
        stats: &mut ParseStats,
    ) -> Result<Option<Map<String, Value>>, Error> {
        match self {
            Self::Events(p) => Ok(p.parse_line(line, stats)?.map(record::event_map)),
            Self::Nginx(p) => Ok(p.parse_line(line, stats)?.map(record::nginx_map)),
            Self::Laravel(p) => Ok(p.parse_line(line, stats)?.map(record::log_map)),
            Self::Jsonl(p) => Ok(p.parse_line(line, stats)?.map(record::log_map)),
        }
    }
}
