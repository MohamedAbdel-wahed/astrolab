//! The PHP presenter's cases, with the same answers given.
use astrolab::{
    result::{Meta, TZDATA_VERSION},
    spec::SpecVersion,
};
use serde_json::{Value as Json, json};

use super::*;
use crate::{Astrolab, Query as Builder};

const EGP: &str = "money";

/// An answer: column names and types (`money` is EGP with two decimals), then rows.
fn answered(columns: &[(&str, &str)], rows: Json) -> QueryResult {
    let columns: Vec<Column> = columns
        .iter()
        .map(|(name, kind)| {
            let kind = match *kind {
                EGP => json!({"name": name, "type": "money", "currency": "EGP", "scale": 2}),
                kind => json!({"name": name, "type": kind}),
            };
            serde_json::from_value(kind).unwrap()
        })
        .collect();
    let rows = rows
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            columns
                .iter()
                .zip(row.as_array().unwrap())
                .map(|(c, v)| (c.name.clone(), c.decode(v.clone()).unwrap()))
                .collect()
        })
        .collect();
    let config = Config::default();
    let window = Builder::new()
        .between("2026-12-01T00:00:00Z", "2026-12-05T00:00:00Z")
        .count()
        .to_spec(&config)
        .unwrap();
    let meta = Meta {
        spec_version: SpecVersion::V1,
        columns,
        engine_version: "test".into(),
        rows_scanned: 0,
        skipped_lines: 0,
        duration_ms: 0,
        cache_hit: false,
        partitions_scanned: 0,
        rollup_used: None,
        truncated: false,
        effective_limits: config.limits.clone(),
        effective_window: config
            .resolve_window(&window.time, &astrolab::clock::SystemClock)
            .unwrap(),
        tzdata_version: TZDATA_VERSION.into(),
        skipped_null_identity: 0,
        warnings: Vec::new(),
    };
    QueryResult { rows, meta }
}

/// The shipped defaults with `amount` in EGP.
fn config() -> Config {
    let mut config = Config::default();
    for source in config.sources.values_mut() {
        if let SourceConfig::Events { money, .. } = source {
            money.insert(
                Ident::new("amount").unwrap(),
                serde_json::from_value(json!({"currency": "EGP", "scale": 2})).unwrap(),
            );
        }
    }
    config
}

fn spec(query: Builder) -> Spec {
    query
        .between("2026-12-01T00:00:00Z", "2026-12-05T00:00:00Z")
        .to_spec(&config())
        .unwrap()
}

fn shown(query: Builder, result: &QueryResult) -> Data {
    present(&spec(query), &config(), result, &[]).unwrap()
}

fn time_chart(chart: &Chart) -> Json {
    match &chart.body {
        Body::Time { data, .. } => serde_json::to_value(data).unwrap(),
        Body::Bars(_) => panic!("bars"),
    }
}

#[test]
fn a_day_without_rows_is_zero_for_a_sum_and_nothing_for_an_average() {
    let result = answered(
        &[
            ("bucket", "timestamp"),
            ("orders", "i64"),
            ("revenue", EGP),
            ("average", "f64"),
        ],
        json!([
            ["2026-12-01T00:00:00Z", 2, "100050", 50025.0],
            ["2026-12-03T00:00:00Z", 1, "500", 500.0]
        ]),
    );
    let view = shown(
        Astrolab::events()
            .count_as("orders")
            .sum_as("amount", "revenue")
            .avg_as("amount", "average")
            .daily(),
        &result,
    );
    let [orders, revenue, average] = &view.charts[..] else {
        panic!("three charts")
    };
    let orders = time_chart(orders);
    assert_eq!(orders["x"], json!(["1 Dec", "2 Dec", "3 Dec", "4 Dec"]));
    assert_eq!(orders["series"][0]["values"], json!([2, 0, 1, 0]));
    assert_eq!(orders["type"], "columns");
    assert_eq!(
        time_chart(revenue)["series"][0]["texts"],
        json!(["1,000.50 EGP", "0.00 EGP", "5.00 EGP", "0.00 EGP"])
    );
    // An average of money is money too, though the core sends it as a plain number.
    let average = time_chart(average);
    assert_eq!(
        average["series"][0]["texts"],
        json!(["500.25 EGP", "none", "5.00 EGP", "none"])
    );
    assert_eq!(
        average["series"][0]["values"],
        json!([500.25, null, 5.0, null])
    );
    assert_eq!(average["type"], "lines");
    // The table has the rows as they came, not the filled-in ones.
    assert_eq!(
        view.table.rows,
        [
            ["Tue 1 Dec 2026", "2", "1,000.50 EGP", "500.25 EGP"],
            ["Thu 3 Dec 2026", "1", "5.00 EGP", "5.00 EGP"],
        ]
    );
}

fn by_city() -> QueryResult {
    let rows: Vec<Json> = [("a", 1), ("b", 9), ("c", 3), ("d", 4), ("e", 5), ("f", 6)]
        .iter()
        .map(|(city, n)| json!(["2026-12-01T00:00:00Z", city, n]))
        .collect();
    answered(
        &[("bucket", "timestamp"), ("city", "string"), ("n", "i64")],
        Json::Array(rows),
    )
}

fn names(chart: &Json) -> Vec<(&str, Option<&str>)> {
    chart["series"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| (s["name"].as_str().unwrap(), s["slot"].as_str()))
        .collect()
}

#[test]
fn draws_the_five_largest_groups_and_says_how_many_there_are() {
    let query = Astrolab::events().count_as("n").group_by("city").daily();
    let view = shown(query, &by_city());
    let chart = &view.charts[0];
    let data = time_chart(chart);
    let names: Vec<_> = names(&data).iter().map(|(n, _)| *n).collect();
    assert_eq!(names, ["b", "f", "e", "d", "c"]);
    assert_eq!((chart.shown, chart.total), (5, 6));
}

#[test]
fn series_with_colours_keep_their_order_and_none_is_left_out() {
    let query = Astrolab::events().count_as("n").group_by("city").daily();
    let slots: Slots = &[("a", "severe"), ("c", "info")];
    let view = present(&spec(query), &config(), &by_city(), slots).unwrap();
    let data = time_chart(&view.charts[0]);
    assert_eq!(
        names(&data),
        [
            ("a", Some("severe")),
            ("c", Some("info")),
            ("b", Some("other")),
            ("f", Some("other")),
            ("e", Some("other")),
            ("d", Some("other")),
        ]
    );
    assert_eq!((view.charts[0].shown, view.charts[0].total), (6, 6));
}

#[test]
fn groups_without_time_are_bars_largest_first_and_a_missing_group_is_none() {
    let result = answered(
        &[("city", "string"), ("revenue", EGP)],
        json!([["Giza", "100"], [null, "400"], ["Tanta", null]]),
    );
    let query = Astrolab::events()
        .sum_as("amount", "revenue")
        .group_by("city");
    let view = shown(query, &result);
    let Body::Bars(bars) = &view.charts[0].body else {
        panic!("bars")
    };
    let bars: Vec<_> = bars
        .iter()
        .map(|b| (b.name.as_str(), b.text.as_str(), b.width))
        .collect();
    assert_eq!(
        bars,
        [("none", "4.00 EGP", 100.0), ("Giza", "1.00 EGP", 25.0)]
    );
    assert_eq!(view.table.total, 3);
}

#[test]
fn draws_no_bars_for_negative_values() {
    let result = answered(
        &[("city", "string"), ("refunds", EGP)],
        json!([["Giza", "-100"], ["Tanta", "400"]]),
    );
    let query = Astrolab::events()
        .sum_as("amount", "refunds")
        .group_by("city");
    let view = shown(query, &result);
    assert!(view.charts.is_empty());
    assert_eq!(view.table.rows[0], ["Giza", "-1.00 EGP"]);
}

#[test]
fn shows_one_row_as_figures() {
    let result = answered(&[("n", "i64")], json!([[1_234_567]]));
    let view = shown(Astrolab::events().count_as("n"), &result);
    assert_eq!(view.figures, [("N".to_owned(), "1,234,567".to_owned())]);
    assert!(
        present(
            &spec(Astrolab::events().count_as("n")),
            &config(),
            &answered(&[("n", "i64")], json!([])),
            &[]
        )
        .is_none()
    );
}

#[test]
fn shows_a_funnel_by_its_steps_one_for_each_group() {
    let result = answered(
        &[
            ("step", "i64"),
            ("event", "string"),
            ("identities", "i64"),
            ("conversion_from_start", "f64"),
            ("conversion_from_previous", "f64"),
            ("city", "string"),
        ],
        json!([
            [1, "signup", 60, 1.0, 1.0, "Giza"],
            [2, "order_paid", 10, 1.0 / 6.0, 1.0 / 6.0, "Giza"],
            [1, "signup", 0, 0.0, 0.0, "Tanta"]
        ]),
    );
    let query = Astrolab::funnel(["signup", "order_paid"])
        .identity("user_id")
        .within(laravel::time::ToSpan::days(1))
        .group_by("city");
    let view = shown(query, &result);
    let groups: Vec<&str> = view.funnels.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(groups, ["Giza", "Tanta"]);
    let step = &view.funnels[0].1[1];
    assert_eq!(
        (
            step.name.as_str(),
            step.text.as_str(),
            step.width,
            step.from_start.as_str()
        ),
        ("Order paid", "10", 16.67, "16.7%")
    );
    assert_eq!(
        view.table
            .columns
            .iter()
            .find(|c| c.0 == "People")
            .unwrap()
            .1,
        true
    );
}

#[test]
fn shows_retention_by_when_people_started_and_does_not_call_an_open_day_zero() {
    let result = answered(
        &[
            ("cohort", "timestamp"),
            ("offset", "i64"),
            ("cohort_size", "i64"),
            ("returned", "i64"),
            ("rate", "f64"),
            ("censored", "bool"),
        ],
        json!([
            ["2026-12-01T00:00:00Z", 7, 10, 5, 0.5, false],
            ["2026-12-01T00:00:00Z", 14, 0, 0, null, true],
            ["2026-11-24T00:00:00Z", 7, 20, 0, 0.0, false]
        ]),
    );
    let query = Astrolab::retention("signup")
        .identity("user_id")
        .weekly()
        .days([7, 14]);
    let view = shown(query, &result);
    let cohorts = view.cohorts.unwrap();
    assert_eq!(cohorts.offsets, [7, 14]);
    let names: Vec<&str> = cohorts.rows.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["24 Nov 2026", "1 Dec 2026"]);
    let cell = |row: usize, day: i64| {
        let cell = &cohorts.rows[row].cells[&day];
        (cell.text.as_str(), cell.level, cell.open)
    };
    assert_eq!(cell(0, 7), ("0%", 0, false));
    assert_eq!(cell(1, 7), ("50%", 3, false));
    assert_eq!(cell(1, 14), ("not yet", 0, false));
    assert_eq!(cohorts.rows[1].cells[&7].title, "5 of 10 came back");
}

#[test]
fn says_when_an_answer_is_not_complete() {
    let mut result = answered(&[("n", "i64")], json!([[1]]));
    result.meta.truncated = true;
    result.meta.skipped_lines = 3;
    result.meta.skipped_null_identity = 1200;
    let view = shown(Astrolab::events().count_as("n"), &result);
    let notes = view.notes.join(" ");
    assert_eq!(view.notes.len(), 3);
    for part in ["not everything", "3 lines", "1,200 events"] {
        assert!(notes.contains(part), "{notes}");
    }
}
