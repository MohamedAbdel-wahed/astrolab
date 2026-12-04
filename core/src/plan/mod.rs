//! Source planning, effective-window pruning, projected batches and Polars lazy predicates.
pub(crate) mod predicate;
mod record;
pub use record::Record;
pub(crate) use record::json_bytes as record_bytes;

use crate::{
    Error,
    clock::Clock,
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
    path::Path,
};

/// Maximum rows per lazy scan batch; byte reservations additionally bound wide records.
pub const BATCH_ROWS: usize = 256;

/// A configured source layout. `Flat` also supports legacy unpartitioned sources and fixtures.
pub enum Input {
    /// Files immediately inside an already-contained directory.
    Flat(SourceDir),
    /// UTC `dt=YYYY-MM-DD` directories inside an already-contained directory.
    Partitioned(SourceDir),
}
struct Partition {
    dir: SourceDir,
    files: Vec<String>,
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
}

/// Plans the configured source. Events use the raw layout written by `Ingestor`.
pub fn build(spec: &Spec, config: &Config, clock: &dyn Clock) -> Result<Plan, Error> {
    let (name, sc) = source(spec, config)?;
    let input = match sc {
        SourceConfig::Logs { .. } => Input::Flat(SourceDir::open(config, name.as_str())?),
        SourceConfig::Events { .. } => {
            let root = SourceDir::open_dir(name.clone(), Path::new(&config.storage.root), "*")?;
            Input::Partitioned(root.child("events", "*")?.child("raw", "dt=*")?)
        }
        SourceConfig::Database { .. } => return Err(Error::AnalysisUnsupported),
    };
    build_with_input(spec, config, clock, input)
}
/// Plans an explicitly supplied, contained input directory using the source's configured parser.
/// Useful for a caller with a preselected source snapshot, and for reproducible fixtures.
pub fn build_with_input(
    spec: &Spec,
    config: &Config,
    clock: &dyn Clock,
    input: Input,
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
    if let Query::Retention(r) = &spec.query
        && r.offset_unit != RetentionOffsetUnit::Day
    {
        return Err(Error::AnalysisUnsupported);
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
    let mut partitions = Vec::new();
    let mut add = |dir: SourceDir| -> Result<(), Error> {
        if partitions.len() as u64 >= limits.max_partitions_scanned {
            return Err(Error::LimitExceeded {
                limit: LimitName::MaxPartitionsScanned,
                value: limits.max_partitions_scanned,
            });
        }
        let files = dir.list()?;
        partitions.push(Partition { dir, files });
        Ok(())
    };
    match input {
        Input::Flat(dir) => add(dir)?,
        Input::Partitioned(root) if time_field.as_str() == default_time => {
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
            if count > limits.max_partitions_scanned {
                return Err(Error::LimitExceeded {
                    limit: LimitName::MaxPartitionsScanned,
                    value: limits.max_partitions_scanned,
                });
            }
            for day in start..=end {
                let date = chrono::DateTime::from_timestamp(day * 86400, 0)
                    .ok_or_else(time_error)?
                    .date_naive();
                match root.child(&format!("dt={date}"), "*.ndjson") {
                    Ok(dir) => add(dir)?,
                    Err(Error::IoError {
                        kind: IoKind::NotFound,
                        ..
                    }) => {}
                    Err(e) => return Err(e),
                }
            }
        }
        Input::Partitioned(root) => {
            for name in root.list()? {
                if name.starts_with("dt=") {
                    add(root.child(&name, "*.ndjson")?)?;
                }
            }
        }
    }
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
    })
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
        let mut stats = ParseStats::default();
        let mut batch = Vec::new();
        let mut batch_bytes = 0;
        d.missing = self.fields.iter().map(|f| f.as_str().to_owned()).collect();
        for partition in &self.partitions {
            for file in &partition.files {
                budget.check()?;
                let reader = partition.dir.open_file(file)?.into_file();
                let parser = Parser::new(&self.source_config)?;
                let mut lines = LineReader::new(reader, self.limits.max_record_bytes);
                loop {
                    budget.check()?;
                    match lines.next_line().map_err(|e| Error::IoError {
                        source: self.source.clone(),
                        kind: e.kind().into(),
                    })? {
                        None => break,
                        Some(Line::TooLong) => {
                            stats.skipped_lines += 1;
                            stats.oversize_lines += 1;
                        }
                        Some(Line::Text(line)) => {
                            if let Some(map) = parser.parse(line, &mut stats)? {
                                stats.rows_scanned += 1;
                                budget.rows(stats.rows_scanned)?;
                                let ts = record::timestamp(&map, self.time_field.as_str());
                                // A missing alternate timestamp cannot satisfy the range.
                                let Some(ts) = ts else {
                                    continue;
                                };
                                if ts < self.effective_window.from.micros()
                                    || ts >= self.effective_window.to.micros()
                                {
                                    continue;
                                }
                                let fields = self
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
                                        d.missing.remove(f);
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
                                        .unwrap_or(stats.rows_scanned),
                                    fields,
                                };
                                // Reserve source batch, its JSON encoding and Arrow representation.
                                let bytes = row.bytes().saturating_mul(4);
                                budget.reserve(bytes)?;
                                batch_bytes += bytes;
                                batch.push(row);
                                if batch.len() == BATCH_ROWS || batch_bytes >= 1_048_576 {
                                    self.deliver(&mut batch, budget, d, &mut sink)?;
                                    budget.release(batch_bytes);
                                    batch_bytes = 0;
                                }
                            } else {
                                stats.skipped_lines += 1;
                            }
                        }
                    }
                }
            }
        }
        if !batch.is_empty() {
            self.deliver(&mut batch, budget, d, &mut sink)?;
            budget.release(batch_bytes);
        }
        budget.check()?;
        Ok(stats)
    }
    fn deliver(
        &self,
        batch: &mut Vec<Record>,
        budget: &mut crate::limits::runtime::Budget,
        d: &mut Diagnostics,
        sink: &mut impl FnMut(
            Vec<Record>,
            &mut crate::limits::runtime::Budget,
            &mut Diagnostics,
        ) -> Result<(), Error>,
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
