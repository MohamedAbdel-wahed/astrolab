//! Turns the answer to any query into what a page draws: charts chosen by the shape of the query,
//! and always a table with every number. It does no arithmetic on results beyond placing them.
use std::collections::{BTreeMap, BTreeSet, HashMap};

use astrolab::{
    config::{Config, SourceConfig},
    result::{Column, ColumnType, Value},
    spec::{Ident, Measure, Query, Source, Spec, TimeBucket},
    timestamp::Timestamp,
};
use chrono_tz::Tz;
use serde::Serialize;

use super::{format, timeline};
use crate::QueryResult;

const MAX_TABLE_ROWS: usize = 500;
const MAX_SERIES: usize = 5;
const MAX_BARS: usize = 12;

/// The colour of a series that means something: its name in lower case, and the slot it names in
/// the stylesheet. In the order to list them.
pub(crate) type Slots = &'static [(&'static str, &'static str)];

#[derive(Debug, Default)]
pub(crate) struct Data {
    pub figures: Vec<(String, String)>,
    pub charts: Vec<Chart>,
    pub funnels: Vec<(String, Vec<Step>)>,
    pub cohorts: Option<Cohorts>,
    pub table: Table,
    pub notes: Vec<String>,
    pub timezone: String,
}

#[derive(Debug)]
pub(crate) struct Chart {
    pub title: String,
    pub shown: usize,
    pub total: usize,
    pub body: Body,
}

#[derive(Debug)]
pub(crate) enum Body {
    Bars(Vec<Bar>),
    Time {
        data: ChartData,
        /// Where each column of the chart begins.
        starts: Vec<timeline::Point>,
    },
}

/// What the script reads from `data-chart`.
#[derive(Debug, Serialize)]
pub(crate) struct ChartData {
    pub r#type: &'static str,
    pub x: Vec<String>,
    pub when: Vec<String>,
    pub series: Vec<Series>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub links: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
}

#[derive(Debug, Serialize)]
pub(crate) struct Series {
    pub name: String,
    pub values: Vec<Option<serde_json::Value>>,
    pub texts: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slot: Option<&'static str>,
}

#[derive(Debug, Clone)]
pub(crate) struct Bar {
    pub name: String,
    pub value: f64,
    pub text: String,
    /// Percent of the longest bar.
    pub width: f64,
    /// `last one 3 minutes ago`, on the overview.
    pub last: Option<String>,
}

#[derive(Debug)]
pub(crate) struct Step {
    pub name: String,
    pub text: String,
    pub width: f64,
    pub from_start: String,
    pub from_previous: String,
}

#[derive(Debug)]
pub(crate) struct Cohorts {
    pub rows: Vec<Cohort>,
    pub offsets: Vec<i64>,
}

#[derive(Debug)]
pub(crate) struct Cohort {
    pub name: String,
    pub size: String,
    pub cells: BTreeMap<i64, Cell>,
}

#[derive(Debug)]
pub(crate) struct Cell {
    pub text: String,
    pub level: u8,
    pub title: String,
    pub open: bool,
}

#[derive(Debug, Default)]
pub(crate) struct Table {
    /// Label, and whether it is a column of numbers.
    pub columns: Vec<(String, bool)>,
    pub rows: Vec<Vec<String>>,
    pub total: usize,
    /// The bucket each row is in, for a result over time.
    pub starts: Vec<Option<Timestamp>>,
    /// Where the first cell of each row leads, where a page says so.
    pub links: Vec<Option<String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    Time,
    Dimension,
    Measure,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Function {
    Count,
    CountDistinct,
    Sum,
    Avg,
    Min,
    Max,
    Quantile,
}

impl Function {
    /// A missing bucket means zero for these. For the others it means there is no value.
    fn zero_when_missing(self) -> bool {
        matches!(self, Self::Count | Self::CountDistinct | Self::Sum)
    }
}

struct Shown {
    name: Ident,
    label: String,
    timestamp: bool,
    role: Role,
    /// Currency and scale.
    money: Option<(String, u8)>,
    function: Option<Function>,
}

type Row = BTreeMap<Ident, Value>;

/// `spec` is the question `result` answers; `config` says which fields are money.
pub(crate) fn present(
    spec: &Spec,
    config: &Config,
    result: &QueryResult,
    slots: Slots,
) -> Option<Data> {
    let rows = &result.rows;
    if rows.is_empty() {
        return None;
    }
    let zone = format::zone(&spec.time.timezone);
    let columns = columns(spec, config, &result.meta.columns);
    let bucket = (spec.time.bucket != TimeBucket::None).then_some(spec.time.bucket);
    let logs = matches!(spec.source, Source::Logs { .. });

    let mut data = Data {
        table: table(rows, &columns, bucket, zone),
        notes: notes(result, logs),
        timezone: spec.time.timezone.clone(),
        ..Data::default()
    };
    match &spec.query {
        Query::Funnel(_) => data.funnels = funnels(rows, &columns, zone),
        Query::Retention(_) => data.cohorts = Some(cohorts(rows, zone)),
        Query::Aggregate(_) => match bucket {
            Some(bucket) if columns.iter().any(|c| c.name.as_str() == "bucket") => {
                data.charts = over_time(result, &columns, bucket, zone, slots);
            }
            _ => summary(rows, &columns, zone, &mut data),
        },
        Query::Threshold(_) => {}
    }
    Some(data)
}

/// What the core calls its own columns, in the reader's words.
fn relabel(query: &Query, name: &str) -> Option<&'static str> {
    Some(match (query, name) {
        (Query::Funnel(_), "identities") => "People",
        (Query::Funnel(_), "conversion_from_start") => "Of the start",
        (Query::Funnel(_), "conversion_from_previous") => "Of the step before",
        (Query::Retention(_), "cohort") => "Started",
        (Query::Retention(_), "offset") => "Day",
        (Query::Retention(_), "cohort_size") => "People",
        (Query::Retention(_), "returned") => "Came back",
        (Query::Retention(_), "rate") => "Share",
        (Query::Retention(_), "censored") => "Still open",
        (Query::Threshold(_), "window_start") => "From",
        (Query::Threshold(_), "window_end") => "To",
        (Query::Threshold(_), "breached") => "Over the limit",
        (Query::Aggregate(_), "bucket") => "Time",
        _ => return None,
    })
}

/// Alias, function and field of a measure.
fn measure(measure: &Measure) -> (&Ident, Function, Option<&Ident>) {
    match measure {
        Measure::Count { alias, .. } => (alias, Function::Count, None),
        Measure::CountDistinct { alias, field, .. } => {
            (alias, Function::CountDistinct, Some(field))
        }
        Measure::Sum { alias, field, .. } => (alias, Function::Sum, Some(field)),
        Measure::Avg { alias, field, .. } => (alias, Function::Avg, Some(field)),
        Measure::Min { alias, field, .. } => (alias, Function::Min, Some(field)),
        Measure::Max { alias, field, .. } => (alias, Function::Max, Some(field)),
        Measure::Quantile { alias, field, .. } => (alias, Function::Quantile, Some(field)),
    }
}

/// The money declaration of a field of an event store.
fn declared_money(spec: &Spec, config: &Config, field: &Ident) -> Option<(String, u8)> {
    let Source::Events { name } = &spec.source else {
        return None;
    };
    let name = name.as_ref().map_or("events", Ident::as_str);
    let (_, source) = config.sources.iter().find(|(n, _)| n.as_str() == name)?;
    let SourceConfig::Events { money, .. } = source else {
        return None;
    };
    money
        .get(field)
        .map(|declared| (declared.currency.clone(), declared.scale))
}

fn columns(spec: &Spec, config: &Config, returned: &[Column]) -> Vec<Shown> {
    let (measures, groups): (Vec<_>, _) = match &spec.query {
        Query::Aggregate(q) => (q.select.iter().collect(), q.group_by.as_deref()),
        Query::Threshold(q) => (vec![&q.measure], q.group_by.as_deref()),
        Query::Funnel(q) => (Vec::new(), q.group_by.as_deref()),
        Query::Retention(_) => (Vec::new(), None),
    };
    let grouped: BTreeSet<&Ident> = groups
        .unwrap_or_default()
        .iter()
        .map(|by| by.alias.as_ref().unwrap_or(&by.field))
        .collect();

    let mut columns: Vec<Shown> = returned
        .iter()
        .map(|column| {
            let found = measures
                .iter()
                .map(|m| measure(m))
                .find(|(alias, ..)| **alias == column.name);
            // The average or a quantile of money comes back as a number of minor units.
            let money = match &column.column_type {
                ColumnType::Money { currency, scale } => Some((currency.clone(), *scale)),
                _ => found
                    .filter(|(_, f, _)| !matches!(f, Function::Count | Function::CountDistinct))
                    .and_then(|(_, _, field)| declared_money(spec, config, field?)),
            };
            let role = match &column.column_type {
                ColumnType::Timestamp {} => Role::Time,
                _ if grouped.contains(&column.name) => Role::Dimension,
                ColumnType::I64 {} | ColumnType::F64 {} | ColumnType::Money { .. } => Role::Measure,
                _ => Role::Dimension,
            };
            let name = column.name.as_str();
            Shown {
                name: column.name.clone(),
                label: relabel(&spec.query, name)
                    .map_or_else(|| format::label(name), str::to_owned),
                timestamp: matches!(column.column_type, ColumnType::Timestamp {}),
                role,
                money,
                function: found.map(|(_, f, _)| f),
            }
        })
        .collect();
    // Time first, then what the rows are about, then the numbers.
    columns.sort_by_key(|column| column.role as u8);
    columns
}

fn cell<'a>(row: &'a Row, column: &Shown) -> &'a Value {
    row.get(&column.name).unwrap_or(&Value::Null)
}

fn named<'a>(columns: &'a [Shown], row: &'a Row, name: &str) -> &'a Value {
    columns
        .iter()
        .find(|c| c.name.as_str() == name)
        .map_or(&Value::Null, |c| cell(row, c))
}

/// A number to place in a chart; money is its minor units.
fn numeric(value: &Value) -> Option<f64> {
    match value {
        #[allow(clippy::cast_precision_loss)]
        Value::I64(v) | Value::Money { minor: v, .. } => Some(*v as f64),
        Value::F64(v) => Some(*v),
        _ => None,
    }
}

fn integer_of(value: &Value) -> i64 {
    match value {
        Value::I64(v) => *v,
        _ => 0,
    }
}

fn text(value: &Value, column: &Shown, bucket: Option<TimeBucket>, zone: Tz) -> String {
    let measured = column.role == Role::Measure;
    let money = column.money.as_ref().filter(|_| measured);
    let rate = measured
        && column.function.is_none()
        && ["conversion_from_start", "conversion_from_previous", "rate"]
            .contains(&column.name.as_str());
    match value {
        Value::Null => "none".to_owned(),
        Value::Bool(true) => "yes".to_owned(),
        Value::Bool(false) => "no".to_owned(),
        Value::Str(v) => v.clone(),
        Value::Timestamp(at) => match bucket {
            Some(bucket) if column.name.as_str() == "bucket" => {
                let at = format::instant(*at).with_timezone(&zone);
                timeline::long_label(&at, bucket)
            }
            _ if column.name.as_str() == "cohort" => format::time(*at, zone, "%-d %b %Y"),
            _ => format::time(*at, zone, "%-d %b %Y, %H:%M"),
        },
        Value::I64(v) | Value::Money { minor: v, .. } => match money {
            Some((currency, scale)) => format::money(*v, currency, *scale),
            #[allow(clippy::cast_precision_loss)]
            None if rate => format::percent(*v as f64),
            None if measured => format::integer(v),
            None => v.to_string(),
        },
        Value::F64(v) => match money {
            Some((currency, scale)) => format::money_average(*v, currency, *scale),
            None if rate => format::percent(*v),
            None if measured => format::number(*v),
            None => v.to_string(),
        },
    }
}

/// The names of the groups a row is in, as one.
fn group_name(row: &Row, by: &[&Shown], bucket: Option<TimeBucket>, zone: Tz) -> String {
    by.iter()
        .map(|column| text(cell(row, column), column, bucket, zone))
        .collect::<Vec<_>>()
        .join(" / ")
}

/// A value as the chart's number: money in whole units.
fn plotted(value: &Value, column: &Shown) -> Option<serde_json::Value> {
    match (&column.money, value) {
        (Some((_, scale)), _) => {
            numeric(value).map(|v| (v / 10_f64.powi(i32::from(*scale))).into())
        }
        (None, Value::I64(v)) => Some((*v).into()),
        (None, _) => numeric(value).map(Into::into),
    }
}

/// One chart for each measure: two measures never share an axis.
fn over_time(
    result: &QueryResult,
    columns: &[Shown],
    bucket: TimeBucket,
    zone: Tz,
    slots: Slots,
) -> Vec<Chart> {
    let at = |row: &Row| match named(columns, row, "bucket") {
        Value::Timestamp(at) => Some(*at),
        _ => None,
    };
    let present: Vec<Timestamp> = result.rows.iter().filter_map(at).collect();
    let window = result.meta.effective_window;
    let points = timeline::buckets(&present, bucket, zone, Some((window.from, window.to)));
    let dimensions: Vec<&Shown> = columns
        .iter()
        .filter(|c| c.role == Role::Dimension)
        .collect();

    // In the order they first appear.
    let mut groups: Vec<(String, HashMap<i64, &Row>)> = Vec::new();
    let mut index = HashMap::<String, usize>::new();
    for row in &result.rows {
        let name = group_name(row, &dimensions, Some(bucket), zone);
        let i = *index.entry(name.clone()).or_insert_with(|| {
            groups.push((name, HashMap::new()));
            groups.len() - 1
        });
        if let Some(at) = at(row) {
            groups[i].1.insert(at.micros(), row);
        }
    }

    let mut charts = Vec::new();
    for column in columns.iter().filter(|c| c.role == Role::Measure) {
        let additive = column.function.is_some_and(Function::zero_when_missing);
        let mut series: Vec<(f64, Series)> = groups
            .iter()
            .map(|(name, by_time)| {
                let mut total = 0.0;
                let mut values = Vec::with_capacity(points.len());
                let mut texts = Vec::with_capacity(points.len());
                for point in &points {
                    // A sum over rows without the field is null, and stays "none", not zero.
                    let value = match by_time.get(&point.timestamp_micros()) {
                        Some(row) => cell(row, column).clone(),
                        None if additive => Value::I64(0),
                        None => Value::Null,
                    };
                    total += numeric(&value).unwrap_or(0.0);
                    values.push(plotted(&value, column));
                    texts.push(text(&value, column, Some(bucket), zone));
                }
                let name = match dimensions.is_empty() {
                    true => column.label.clone(),
                    false => name.clone(),
                };
                let series = Series {
                    name,
                    values,
                    texts,
                    slot: None,
                };
                (total, series)
            })
            .collect();
        series.sort_by(|a, b| b.0.total_cmp(&a.0));
        let mut series: Vec<Series> = series.into_iter().map(|(_, one)| one).collect();

        let total = series.len();
        // Series with colours of their own keep one order, and none is left out: the rare one
        // is often the one that matters.
        if slots.is_empty() {
            series.truncate(MAX_SERIES);
        } else {
            let rank = |name: &str| {
                let name = name.to_lowercase();
                slots.iter().position(|(n, _)| *n == name)
            };
            series.sort_by_key(|one| rank(&one.name).unwrap_or(slots.len()));
            for one in &mut series {
                one.slot = Some(rank(&one.name).map_or("other", |i| slots[i].1));
            }
        }

        charts.push(Chart {
            title: match &column.money {
                Some((currency, _)) => format!("{} ({currency})", column.label),
                None => column.label.clone(),
            },
            shown: series.len(),
            total,
            body: Body::Time {
                data: ChartData {
                    r#type: if total == 1 && additive {
                        "columns"
                    } else {
                        "lines"
                    },
                    x: points.iter().map(|p| timeline::label(p, bucket)).collect(),
                    when: points
                        .iter()
                        .map(|p| timeline::long_label(p, bucket))
                        .collect(),
                    series,
                    links: None,
                    height: None,
                },
                starts: points.clone(),
            },
        });
    }
    charts
}

/// No time: one row is a set of figures, more rows are bars.
fn summary(rows: &[Row], columns: &[Shown], zone: Tz, data: &mut Data) {
    let (measures, dimensions): (Vec<&Shown>, Vec<&Shown>) =
        columns.iter().partition(|c| c.role == Role::Measure);
    if dimensions.is_empty() {
        data.figures = measures
            .iter()
            .map(|c| (c.label.clone(), text(cell(&rows[0], c), c, None, zone)))
            .collect();
        return;
    }

    for column in measures {
        let mut bars: Vec<Bar> = rows
            .iter()
            .filter_map(|row| {
                let value = cell(row, column);
                Some(Bar {
                    value: numeric(value)?,
                    name: group_name(row, &dimensions, None, zone),
                    text: text(value, column, None, zone),
                    width: 0.0,
                    last: None,
                })
            })
            .collect();
        bars.sort_by(|a, b| b.value.total_cmp(&a.value));
        // Bars start at zero, so a negative value has no bar to draw; the table has it.
        if bars.last().is_some_and(|bar| bar.value >= 0.0) {
            let total = bars.len();
            bars.truncate(MAX_BARS);
            widths(&mut bars);
            data.charts.push(Chart {
                title: column.label.clone(),
                shown: bars.len(),
                total,
                body: Body::Bars(bars),
            });
        }
    }
}

/// Percent with two decimals.
fn hundredths(share: f64) -> f64 {
    (share * 10_000.0).round() / 100.0
}

pub(crate) fn widths(bars: &mut [Bar]) {
    let most = bars.iter().map(|bar| bar.value).fold(0.0, f64::max);
    for bar in bars {
        bar.width = if most > 0.0 {
            hundredths(bar.value / most)
        } else {
            0.0
        };
    }
}

fn funnels(rows: &[Row], columns: &[Shown], zone: Tz) -> Vec<(String, Vec<Step>)> {
    let by: Vec<&Shown> = columns
        .iter()
        .filter(|c| c.role == Role::Dimension && c.name.as_str() != "event")
        .collect();
    let mut funnels: Vec<(String, Vec<Step>)> = Vec::new();
    for row in rows {
        let name = group_name(row, &by, None, zone);
        let share = |column: &str| numeric(named(columns, row, column)).unwrap_or(0.0);
        let event = match named(columns, row, "event") {
            Value::Str(event) => format::label(event),
            _ => String::new(),
        };
        let step = Step {
            name: event,
            text: format::integer(integer_of(named(columns, row, "identities"))),
            width: hundredths(share("conversion_from_start")),
            from_start: format::percent(share("conversion_from_start")),
            from_previous: format::percent(share("conversion_from_previous")),
        };
        match funnels.iter_mut().find(|(n, _)| *n == name) {
            Some((_, steps)) => steps.push(step),
            None => funnels.push((name, vec![step])),
        }
    }
    funnels
}

fn cohorts(rows: &[Row], zone: Tz) -> Cohorts {
    let mut cohorts = BTreeMap::<i64, (Timestamp, i64, BTreeMap<i64, Cell>)>::new();
    let mut offsets = BTreeSet::new();
    for row in rows {
        let get = |name: &str| {
            row.iter()
                .find(|(n, _)| n.as_str() == name)
                .map_or(&Value::Null, |(_, value)| value)
        };
        let Value::Timestamp(at) = get("cohort") else {
            continue;
        };
        let (offset, size) = (integer_of(get("offset")), integer_of(get("cohort_size")));
        offsets.insert(offset);
        let cohort = cohorts
            .entry(at.micros())
            .or_insert_with(|| (*at, 0, BTreeMap::new()));
        cohort.1 = cohort.1.max(size);
        let rate = numeric(get("rate"));
        let censored = *get("censored") == Value::Bool(true);
        let mut title = format!(
            "{} of {} came back",
            format::integer(integer_of(get("returned"))),
            format::integer(size)
        );
        if censored {
            title.push_str(". Not everyone has reached this day yet");
        }
        cohort.2.insert(
            offset,
            Cell {
                text: rate.map_or_else(|| "not yet".to_owned(), format::percent),
                // Six shades; the cast saturates, so no rate is out of range.
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                level: rate.map_or(0, |rate| (rate * 6.0).ceil().min(6.0) as u8),
                title,
                open: rate.is_some() && censored,
            },
        );
    }
    Cohorts {
        rows: cohorts
            .into_values()
            .map(|(at, size, cells)| Cohort {
                name: format::time(at, zone, "%-d %b %Y"),
                size: format::integer(size),
                cells,
            })
            .collect(),
        offsets: offsets.into_iter().collect(),
    }
}

fn table(rows: &[Row], columns: &[Shown], bucket: Option<TimeBucket>, zone: Tz) -> Table {
    Table {
        columns: columns
            .iter()
            .map(|c| (c.label.clone(), c.role == Role::Measure))
            .collect(),
        rows: rows
            .iter()
            .take(MAX_TABLE_ROWS)
            .map(|row| {
                columns
                    .iter()
                    .map(|c| text(cell(row, c), c, bucket, zone))
                    .collect()
            })
            .collect(),
        total: rows.len(),
        starts: rows
            .iter()
            .take(MAX_TABLE_ROWS)
            .map(|row| match named(columns, row, "bucket") {
                Value::Timestamp(at) => Some(*at),
                _ => None,
            })
            .collect(),
        links: Vec::new(),
    }
}

fn notes(result: &QueryResult, logs: bool) -> Vec<String> {
    let mut notes = Vec::new();
    let meta = &result.meta;
    if result.rows.len() > MAX_TABLE_ROWS {
        notes.push(format!(
            "The table shows the first {} of {} rows.",
            format::integer(MAX_TABLE_ROWS),
            format::integer(result.rows.len())
        ));
    }
    if meta.truncated {
        notes.push("The engine stopped at its row limit: this is not everything.".to_owned());
    }
    if meta.skipped_lines > 0 {
        let what = if logs {
            " lines are not counted: they are not entries of their own, such as the lines of a stack trace."
        } else {
            " lines could not be read and are not counted."
        };
        notes.push(format::integer(meta.skipped_lines) + what);
    }
    if meta.skipped_null_identity > 0 {
        notes.push(format!(
            "{} events have no user and are not counted.",
            format::integer(meta.skipped_null_identity)
        ));
    }
    notes
}

#[cfg(test)]
#[path = "presenter_tests.rs"]
mod tests;
