//! The six conditions under which a rollup may answer a query (docs/architecture.md, "A rollup
//! may be read only when all six conditions hold"). Pure: no I/O, no building, no planning.
//! Anything uncertain is rejected, so the raw path runs.
//!
//! Besides the six, only `aggregate` queries are eligible, and `time.field` must be the
//! partition key the rollup was bucketed by. The caller picks a descriptor belonging to the
//! query's source and checks that the rollup's data covers the window; neither is decided here.
use crate::{
    plan::{dimensions, measure_alias, measure_field, measure_filter, predicate::leaf_field},
    result::EffectiveWindow,
    spec::{Aggregate, Filter, Ident, Measure, Query, Spec, TimeBucket, TimeWeekStart},
    window::start_of_bucket,
};
use chrono_tz::Tz;
use std::collections::{BTreeMap, BTreeSet};

/// The time grain a rollup is built at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grain {
    /// One row per local hour.
    Hourly,
    /// One row per local day.
    Daily,
}

/// A stored per-field aggregate from which a measure can be rebuilt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Stored {
    /// Sum of the non-null values.
    Sum,
    /// Number of non-null values, not of rows.
    Count,
    /// Smallest non-null value.
    Min,
    /// Largest non-null value.
    Max,
}

/// What a rollup was built from and what it kept.
#[derive(Debug, Clone)]
pub struct RollupDescriptor {
    /// Grain of each rollup row.
    pub grain: Grain,
    /// `time.timezone` it was bucketed in.
    pub timezone: String,
    /// Week start it was built with.
    pub week_start: TimeWeekStart,
    /// The source's partition-key timestamp field, which the rollup was bucketed by.
    pub partition_key: Ident,
    /// Fields retained with their exact values, nulls included.
    pub dimensions: BTreeSet<Ident>,
    /// Whether the number of rows is stored.
    pub row_count: bool,
    /// Stored aggregates by source field.
    pub measures: BTreeMap<Ident, BTreeSet<Stored>>,
}

/// Why a rollup may not answer a query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rejection {
    /// Funnel, retention and threshold need the raw rows.
    NotAggregate,
    /// `time.field` is not the partition key.
    TimeField,
    /// The bucket is finer than the rollup grain.
    Grain,
    /// A window end is not on a grain boundary.
    Alignment,
    /// The timezone differs.
    Timezone,
    /// The week start differs.
    WeekStart,
    /// `count_distinct` or `quantile`.
    MeasureNotRollupSafe {
        /// Output name of the measure.
        measure: Ident,
    },
    /// The rollup did not store what the measure needs.
    MeasureNotMaterialised {
        /// Output name of the measure.
        measure: Ident,
    },
    /// A `group_by` field was not retained.
    Dimension {
        /// The missing field.
        field: Ident,
    },
    /// A predicate reads a field that was not retained.
    Predicate {
        /// The missing field.
        field: Ident,
    },
}

impl Rejection {
    /// Stable machine-readable reason.
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotAggregate => "rollup_not_aggregate",
            Self::TimeField => "rollup_time_field",
            Self::Grain => "rollup_grain",
            Self::Alignment => "rollup_alignment",
            Self::Timezone => "rollup_timezone",
            Self::WeekStart => "rollup_week_start",
            Self::MeasureNotRollupSafe { .. } => "rollup_measure_unsafe",
            Self::MeasureNotMaterialised { .. } => "rollup_measure_missing",
            Self::Dimension { .. } => "rollup_dimension",
            Self::Predicate { .. } => "rollup_predicate",
        }
    }
}

impl std::fmt::Display for Rejection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code())?;
        match self {
            Self::MeasureNotRollupSafe { measure: name }
            | Self::MeasureNotMaterialised { measure: name }
            | Self::Dimension { field: name }
            | Self::Predicate { field: name } => write!(f, ": {}", name.as_str()),
            _ => Ok(()),
        }
    }
}

/// The answer to whether a rollup may be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Eligibility {
    /// All conditions hold.
    Eligible,
    /// The raw path must run.
    Rejected(Rejection),
}

/// Decides whether `rollup` may answer the validated `spec` over its resolved `window`. The
/// first failing condition is reported.
pub fn check(spec: &Spec, window: &EffectiveWindow, rollup: &RollupDescriptor) -> Eligibility {
    match conditions(spec, window, rollup) {
        Ok(()) => Eligibility::Eligible,
        Err(reason) => Eligibility::Rejected(reason),
    }
}

fn conditions(
    spec: &Spec,
    window: &EffectiveWindow,
    rollup: &RollupDescriptor,
) -> Result<(), Rejection> {
    let Query::Aggregate(query) = &spec.query else {
        return Err(Rejection::NotAggregate);
    };
    let time = &spec.time;
    // An omitted `time.field` is the source's partition key.
    if time
        .field
        .as_ref()
        .is_some_and(|field| *field != rollup.partition_key)
    {
        return Err(Rejection::TimeField);
    }
    if !grain_fits(time.bucket, rollup.grain) {
        return Err(Rejection::Grain);
    }
    // Compared as written: an alias of the same zone is not known to be the same zone.
    if time.timezone != rollup.timezone {
        return Err(Rejection::Timezone);
    }
    let zone: Tz = time.timezone.parse().map_err(|_| Rejection::Timezone)?;
    if time.week_start != rollup.week_start {
        return Err(Rejection::WeekStart);
    }
    let unit = match rollup.grain {
        Grain::Hourly => TimeBucket::Hour,
        Grain::Daily => TimeBucket::Day,
    };
    for end in [window.from, window.to] {
        let start = start_of_bucket(end.micros(), unit, time.week_start, zone);
        if !start.is_ok_and(|start| start == end.micros()) {
            return Err(Rejection::Alignment);
        }
    }
    for measure in &query.select {
        materialised(measure, rollup)?;
    }
    if let Some(dimension) = dimensions(&spec.query)
        .iter()
        .find(|d| !rollup.dimensions.contains(&d.field))
    {
        return Err(Rejection::Dimension {
            field: dimension.field.clone(),
        });
    }
    predicates(query, rollup)
}

/// Whether every `bucket` is a whole number of rollup rows.
fn grain_fits(bucket: TimeBucket, grain: Grain) -> bool {
    match bucket {
        TimeBucket::Minute | TimeBucket::FiveMinutes | TimeBucket::FifteenMinutes => false,
        TimeBucket::Hour => grain == Grain::Hourly,
        TimeBucket::None
        | TimeBucket::Day
        | TimeBucket::Week
        | TimeBucket::Month
        | TimeBucket::Quarter
        | TimeBucket::Year => true,
    }
}

fn materialised(measure: &Measure, rollup: &RollupDescriptor) -> Result<(), Rejection> {
    let needed: &[Stored] = match measure {
        Measure::CountDistinct { .. } | Measure::Quantile { .. } => {
            return Err(Rejection::MeasureNotRollupSafe {
                measure: measure_alias(measure).clone(),
            });
        }
        Measure::Count { .. } => &[],
        Measure::Sum { .. } => &[Stored::Sum],
        Measure::Avg { .. } => &[Stored::Sum, Stored::Count],
        Measure::Min { .. } => &[Stored::Min],
        Measure::Max { .. } => &[Stored::Max],
    };
    let stored = match measure_field(measure) {
        // `count` counts rows and reads no field.
        None => rollup.row_count,
        Some(field) => rollup
            .measures
            .get(field)
            .is_some_and(|parts| needed.iter().all(|part| parts.contains(part))),
    };
    if stored {
        Ok(())
    } else {
        Err(Rejection::MeasureNotMaterialised {
            measure: measure_alias(measure).clone(),
        })
    }
}

/// The query filter, every per-measure filter and the `events` list.
fn predicates(query: &Aggregate, rollup: &RollupDescriptor) -> Result<(), Rejection> {
    let mut pending: Vec<&Filter> = query
        .filter
        .iter()
        .chain(query.select.iter().filter_map(measure_filter))
        .collect();
    while let Some(filter) = pending.pop() {
        match filter {
            Filter::All { all: children } | Filter::Any { any: children } => {
                pending.extend(children);
            }
            Filter::Not { not } => pending.push(not),
            Filter::Leaf(leaf) => retained(leaf_field(leaf), rollup)?,
        }
    }
    if query.events.is_some() {
        retained(&Ident::new("event").expect("valid identifier"), rollup)?;
    }
    Ok(())
}

fn retained(field: &Ident, rollup: &RollupDescriptor) -> Result<(), Rejection> {
    if rollup.dimensions.contains(field) {
        Ok(())
    } else {
        Err(Rejection::Predicate {
            field: field.clone(),
        })
    }
}
