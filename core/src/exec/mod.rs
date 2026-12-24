//! Bounded execution of the four v1 analyses over planned source batches.
mod aggregate;
mod funnel;
mod retention;
mod threshold;
mod value;

use crate::plan::predicate::Diagnostics;
use crate::{
    Error,
    error::LimitName,
    limits::{
        CancellationToken,
        runtime::{Budget, Permit},
    },
    plan::{Plan, measure_alias, measure_field},
    result::{Column, ColumnType, Meta, QueryResult, TZDATA_VERSION, Value},
    spec::*,
    timestamp::Timestamp,
};
use std::{cmp::Ordering, collections::BTreeMap};
use value::*;
type Row = BTreeMap<Ident, Value>;

/// A complete, externally maintained first-ever cohort-event index (D12). A query never builds
/// this from its window. Compaction can implement this interface over `first_seen.parquet`.
pub trait FirstSeenIndex {
    /// Earliest occurrence of `event` for this identity domain, or no indexed occurrence.
    fn first_seen(
        &self,
        event: &Ident,
        identity_field: &Ident,
        identity: &serde_json::Value,
    ) -> Option<Timestamp>;
}

/// Executes a plan with a caller-controlled cancellation token.
///
/// A retention asks `first_seen` for each identity's first-ever occurrence. With `None` it uses
/// the plan's own store: its committed index and the raw tails. A plan with neither (see
/// [`crate::plan::build_with_input`]) is [`Error::FirstSeenUnavailable`].
/// Errors return no result envelope and therefore no partial rows.
pub fn execute(
    plan: &Plan,
    token: CancellationToken,
    first_seen: Option<&dyn FirstSeenIndex>,
) -> Result<QueryResult, Error> {
    let _permit = Permit::acquire(plan.limits.max_concurrent_queries)?;
    let started = crate::clock::monotonic_start();
    let mut outcome = run(plan, token.clone(), first_seen, started);
    // A prune that ran meanwhile may have removed what the plan names: plan again. A prune
    // commits twice before deleting, so a plan made in between can be overtaken once more.
    let mut newer: Option<Plan> = None;
    for _ in 0..REPLANS {
        let current = newer.as_ref().unwrap_or(plan);
        if matches!(outcome, Err(Error::Timeout)) || !current.outdated()? {
            return outcome;
        }
        let Some(next) = current.again()? else {
            return outcome;
        };
        outcome = run(&next, token.clone(), first_seen, started);
        newer = Some(next);
    }
    if newer.as_ref().unwrap_or(plan).outdated()? {
        // Never an answer with rows missing.
        return Err(Error::IoError {
            source: plan.source.clone(),
            kind: crate::error::IoKind::Interrupted,
        });
    }
    outcome
}

/// How often one query is planned again.
const REPLANS: u32 = 3;

fn run(
    plan: &Plan,
    token: CancellationToken,
    first_seen: Option<&dyn FirstSeenIndex>,
    started: std::time::Instant,
) -> Result<QueryResult, Error> {
    let mut b = Budget::new(plan.limits.clone(), token.clone());
    let outcome = run_as(plan, &mut b, first_seen, started);
    let Err(error) = outcome else {
        return outcome;
    };
    // Threads ahead hold memory a scan on one thread does not, and a part read by column does not
    // charge its rows as a whole read does: where that can have decided, an exact scan does.
    let again = match error {
        Error::Timeout => false,
        Error::LimitExceeded {
            limit: LimitName::MaxMemoryMb,
            ..
        } => b.ahead_mattered,
        _ => b.approximate,
    };
    if !again {
        return Err(error);
    }
    let mut exact = Budget::new(plan.limits.clone(), token);
    exact.exact = true;
    match run_as(plan, &mut exact, first_seen, started) {
        Err(Error::Timeout) => Err(error),
        outcome => outcome,
    }
}

/// Test seam: [`execute`] without the retries, saying what the query was charged at most.
#[doc(hidden)]
pub fn execute_measured(plan: &Plan) -> Result<(QueryResult, u64), Error> {
    let mut b = Budget::new(plan.limits.clone(), CancellationToken::default());
    let result = run_as(plan, &mut b, None, crate::clock::monotonic_start())?;
    Ok((result, b.peak_bytes))
}

fn run_as(
    plan: &Plan,
    b: &mut Budget,
    first_seen: Option<&dyn FirstSeenIndex>,
    started: std::time::Instant,
) -> Result<QueryResult, Error> {
    b.since(started);
    b.check()?;
    let mut d = Diagnostics::default();
    let (mut rows, stats, skipped) = match &plan.spec.query {
        Query::Aggregate(q) => {
            let (r, s) = aggregate::aggregate(plan, q, b, &mut d)?;
            (r, s, 0)
        }
        Query::Funnel(q) => funnel::funnel(plan, q, b, &mut d)?,
        Query::Retention(q) => retention::retention(plan, q, first_seen, b, &mut d)?,
        Query::Threshold(q) => {
            let (r, s) = threshold::threshold(plan, q, b, &mut d)?;
            (r, s, 0)
        }
    };
    order_and_page(&mut rows, plan);
    b.results(rows.len())?;
    b.check()?;
    let columns = columns(plan, &mut rows, &d)?;
    let mut warnings = vec![];
    for field in d.missing {
        warnings.push(format!(
            "field {field} absent from every record in the effective window"
        ));
    }
    for (field, count) in d.mismatches {
        warnings.push(format!(
            "predicate type mismatch for field {field}: {count} rows"
        ));
    }
    if stats.money_nulled > 0 {
        warnings.push(format!(
            "invalid money values nulled: {}",
            stats.money_nulled
        ));
    }
    if stats.money_skipped > 0 {
        warnings.push(format!(
            "records skipped for invalid money: {}",
            stats.money_skipped
        ));
    }
    if stats.oversize_lines > 0 {
        warnings.push(format!(
            "records skipped for max_record_bytes: {}",
            stats.oversize_lines
        ));
    }
    let meta = Meta {
        spec_version: plan.spec.spec_version,
        columns,
        engine_version: env!("CARGO_PKG_VERSION").into(),
        rows_scanned: stats.rows_scanned,
        skipped_lines: stats.skipped_lines,
        duration_ms: b.elapsed_ms(),
        cache_hit: false,
        partitions_scanned: plan.partitions_scanned,
        rollup_used: None,
        truncated: false,
        effective_limits: plan.limits.clone(),
        effective_window: plan.effective_window,
        tzdata_version: TZDATA_VERSION.into(),
        skipped_null_identity: skipped,
        warnings,
    };
    let result = QueryResult { rows, meta };
    let size = serde_json::to_vec(&result)
        .map_err(|_| Error::SpecInvalid {
            issue: crate::error::SpecIssue::ResultValue,
        })?
        .len() as u64;
    if size > plan.limits.max_response_bytes {
        return Err(Error::ResultTooLarge {
            value: plan.limits.max_response_bytes,
        });
    }
    Ok(result)
}
pub(crate) fn insert_dimensions(
    row: &mut Row,
    key: &[Key],
    ds: &[Dimension],
    p: &Plan,
) -> Result<(), Error> {
    for (k, d) in key.iter().zip(ds) {
        row.insert(
            dimension_name(d).clone(),
            from_json(&k.0, money(&p.source_config).get(&d.field))?,
        );
    }
    Ok(())
}
pub(crate) fn push_row(rows: &mut Vec<Row>, row: Row, b: &mut Budget) -> Result<(), Error> {
    b.reserve(
        256 + row
            .iter()
            .map(|(k, v)| {
                192 + k.as_str().len() as u64
                    + match v {
                        Value::Str(s) => s.capacity() as u64,
                        _ => 64,
                    }
            })
            .sum::<u64>(),
    )?;
    rows.push(row);
    Ok(())
}
fn order_and_page(rows: &mut Vec<Row>, p: &Plan) {
    let (order, limit, offset) = match &p.spec.query {
        Query::Aggregate(a) => (
            a.order_by.as_deref().unwrap_or(&[]),
            a.limit,
            a.offset.unwrap_or(0),
        ),
        Query::Threshold(t) => (t.order_by.as_deref().unwrap_or(&[]), t.limit, 0),
        _ => return,
    };
    let ds = crate::plan::dimensions(&p.spec.query);
    let time_key = match &p.spec.query {
        Query::Aggregate(_) if p.spec.time.bucket != TimeBucket::None => Some("bucket"),
        Query::Threshold(t) if t.window_mode == ThresholdWindowMode::Tumbling => {
            Some("window_start")
        }
        _ => None,
    };
    fn get<'a>(r: &'a Row, k: &str) -> &'a Value {
        r.iter()
            .find(|(n, _)| n.as_str() == k)
            .map(|(_, v)| v)
            .unwrap_or(&Value::Null)
    }
    rows.sort_unstable_by(|a, b| {
        let mut cmp = Ordering::Equal;
        for o in order {
            let x = get(a, o.key.as_str());
            let y = get(b, o.key.as_str());
            let c = match (x == &Value::Null, y == &Value::Null) {
                (true, true) => Ordering::Equal,
                (true, false) => {
                    if o.nulls == OrderByNulls::First {
                        Ordering::Less
                    } else {
                        Ordering::Greater
                    }
                }
                (false, true) => {
                    if o.nulls == OrderByNulls::First {
                        Ordering::Greater
                    } else {
                        Ordering::Less
                    }
                }
                _ => {
                    if o.dir == OrderByDir::Desc {
                        compare(x, y).reverse()
                    } else {
                        compare(x, y)
                    }
                }
            };
            cmp = cmp.then(c);
        }
        if order.is_empty()
            && let Some(k) = time_key
        {
            cmp = cmp.then_with(|| compare(get(a, k), get(b, k)));
        }
        for dim in ds {
            cmp = cmp.then_with(|| {
                compare(
                    get(a, dimension_name(dim).as_str()),
                    get(b, dimension_name(dim).as_str()),
                )
            });
        }
        if let Some(k) = time_key {
            cmp = cmp.then_with(|| compare(get(a, k), get(b, k)));
        }
        cmp
    });
    let n = (offset as usize).min(rows.len());
    rows.drain(..n);
    if let Some(limit) = limit {
        rows.truncate(limit as usize);
    }
}
fn fixed(names: &[(&str, ColumnType)]) -> Result<Vec<Column>, Error> {
    names
        .iter()
        .map(|(n, t)| {
            Ok(Column {
                name: Ident::new(*n)?,
                column_type: t.clone(),
            })
        })
        .collect()
}
fn measure_type(m: &Measure, p: &Plan, rows: &[Row], name: &Ident, d: &Diagnostics) -> ColumnType {
    match m {
        Measure::Count { .. } | Measure::CountDistinct { .. } => ColumnType::I64 {},
        Measure::Avg { .. } | Measure::Quantile { .. } => ColumnType::F64 {},
        _ => {
            if let Some(m) = measure_field(m).and_then(|f| money(&p.source_config).get(f)) {
                return ColumnType::Money {
                    currency: m.currency.clone(),
                    scale: m.scale,
                };
            }
            infer_type(rows, name, measure_field(m), d)
        }
    }
}
/// A column's type from its cells, else from the scalar type observed in the source field. The
/// fallback is what gives a zero-row result typed columns rather than `null`.
fn infer_type(rows: &[Row], name: &Ident, field: Option<&Ident>, d: &Diagnostics) -> ColumnType {
    let mut ty = ColumnType::Null {};
    for row in rows {
        if let Some(v) = row.get(name)
            && *v != Value::Null
        {
            let next = column_type(v);
            if matches!(ty, ColumnType::Null {}) || ty == next {
                ty = next;
            } else if matches!(
                (&ty, &next),
                (ColumnType::I64 {}, ColumnType::F64 {}) | (ColumnType::F64 {}, ColumnType::I64 {})
            ) {
                ty = ColumnType::F64 {};
            }
        }
    }
    if matches!(ty, ColumnType::Null {})
        && let Some(seen) = field.and_then(|f| d.observed_type(f.as_str()))
    {
        ty = seen.clone();
    }
    ty
}
fn columns(p: &Plan, rows: &mut [Row], d: &Diagnostics) -> Result<Vec<Column>, Error> {
    use ColumnType as T;
    let mut cols = vec![];
    let dims = |cols: &mut Vec<Column>| {
        for dim in crate::plan::dimensions(&p.spec.query) {
            let name = dimension_name(dim).clone();
            let ty = if let Some(m) = money(&p.source_config).get(&dim.field) {
                T::Money {
                    currency: m.currency.clone(),
                    scale: m.scale,
                }
            } else {
                infer_type(rows, &name, Some(&dim.field), d)
            };
            cols.push(Column {
                name,
                column_type: ty,
            });
        }
    };
    match &p.spec.query {
        Query::Aggregate(a) => {
            if p.spec.time.bucket != TimeBucket::None {
                cols.extend(fixed(&[("bucket", T::Timestamp {})])?);
            }
            dims(&mut cols);
            for m in &a.select {
                let name = measure_alias(m).clone();
                let ty = measure_type(m, p, rows, &name, d);
                cols.push(Column {
                    name,
                    column_type: ty,
                });
            }
        }
        Query::Funnel(_) => {
            cols.extend(fixed(&[
                ("step", T::I64 {}),
                ("event", T::String {}),
                ("identities", T::I64 {}),
                ("conversion_from_start", T::F64 {}),
                ("conversion_from_previous", T::F64 {}),
            ])?);
            dims(&mut cols);
        }
        Query::Retention(_) => cols.extend(fixed(&[
            ("cohort", T::Timestamp {}),
            ("offset", T::I64 {}),
            ("cohort_size", T::I64 {}),
            ("returned", T::I64 {}),
            ("rate", T::F64 {}),
            ("censored", T::Bool {}),
        ])?),
        Query::Threshold(t) => {
            let peak_name = Ident::new("peak")?;
            let ty = measure_type(
                &t.measure,
                p,
                rows,
                if t.window_mode == ThresholdWindowMode::Sliding {
                    &peak_name
                } else {
                    measure_alias(&t.measure)
                },
                d,
            );
            if t.window_mode == ThresholdWindowMode::Tumbling {
                cols.extend(fixed(&[
                    ("window_start", T::Timestamp {}),
                    ("window_end", T::Timestamp {}),
                ])?);
                dims(&mut cols);
                cols.push(Column {
                    name: measure_alias(&t.measure).clone(),
                    column_type: ty,
                });
            } else {
                dims(&mut cols);
                cols.extend(fixed(&[
                    ("first_breach_at", T::Timestamp {}),
                    ("peak", ty),
                    ("peak_window_start", T::Timestamp {}),
                    ("peak_window_end", T::Timestamp {}),
                ])?);
            }
            cols.extend(fixed(&[("breached", T::Bool {})])?);
        }
    }
    // Numeric unions have a single declared f64 schema; incompatible scalar unions fail loudly.
    for row in rows {
        for col in &cols {
            let cell = row.get_mut(&col.name).expect("complete row");
            if matches!(col.column_type, T::F64 {})
                && let Value::I64(i) = cell
            {
                *cell = Value::F64(*i as f64);
            }
            if *cell != Value::Null && column_type(cell) != col.column_type {
                return Err(Error::SpecInvalid {
                    issue: crate::error::SpecIssue::ResultValue,
                });
            }
        }
    }
    Ok(cols)
}
