//! The six conditions under which a rollup may answer a query (docs/architecture.md). Every test
//! starts from an eligible query and descriptor and changes what it is about, nothing else.
use astrolab::{
    result::EffectiveWindow,
    rollup::eligibility::{Eligibility, Grain, Rejection, RollupDescriptor, Stored, check},
    spec::{Ident, Spec, TimeWeekStart, from_slice},
    timestamp::Timestamp,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

fn id(name: &str) -> Ident {
    Ident::new(name).unwrap()
}

/// A daily-bucketed count in UTC.
fn query() -> Value {
    json!({
        "spec_version":"1.0","source":{"kind":"events"},
        "time":{"from":"2026-12-01T00:00:00Z","to":"2026-12-08T00:00:00Z",
                "bucket":"day","timezone":"UTC","week_start":"monday"},
        "query":{"kind":"aggregate","select":[{"as":"n","fn":"count"}]}
    })
}

fn spec(doc: &Value) -> Spec {
    from_slice(&serde_json::to_vec(doc).unwrap()).unwrap_or_else(|e| panic!("{e}: {doc}"))
}

/// A daily UTC rollup over `ts` keeping `event` and `city`, with every stored part of `amount`.
fn rollup() -> RollupDescriptor {
    RollupDescriptor {
        grain: Grain::Daily,
        timezone: "UTC".into(),
        week_start: TimeWeekStart::Monday,
        partition_key: id("ts"),
        dimensions: BTreeSet::from([id("event"), id("city")]),
        row_count: true,
        measures: BTreeMap::from([(
            id("amount"),
            BTreeSet::from([Stored::Sum, Stored::Count, Stored::Min, Stored::Max]),
        )]),
    }
}

fn window(from: &str, to: &str) -> EffectiveWindow {
    EffectiveWindow {
        from: Timestamp::parse(from).unwrap(),
        to: Timestamp::parse(to).unwrap(),
    }
}

fn week() -> EffectiveWindow {
    window("2026-12-01T00:00:00Z", "2026-12-08T00:00:00Z")
}

fn run(doc: &Value, rollup: &RollupDescriptor) -> Eligibility {
    check(&spec(doc), &week(), rollup)
}

fn rejected(reason: Rejection) -> Eligibility {
    Eligibility::Rejected(reason)
}

fn with_select(measure: Value) -> Value {
    let mut doc = query();
    doc["query"]["select"] = json!([measure]);
    doc
}

#[test]
fn the_base_query_is_eligible() {
    assert_eq!(run(&query(), &rollup()), Eligibility::Eligible);
}

#[test]
fn only_aggregate_queries_are_eligible() {
    for q in [
        json!({"kind":"funnel","identity":"user_id","within_seconds":60,
               "steps":[{"event":"a"},{"event":"b"}]}),
        json!({"kind":"retention","cohort_event":"a","identity":"user_id",
               "cohort_bucket":"day","offsets":[1]}),
        json!({"kind":"threshold","measure":{"as":"n","fn":"count"},
               "window_seconds":3600,"op":"gte","value":1}),
    ] {
        let mut doc = query();
        doc["time"]["bucket"] = json!("none");
        doc["query"] = q;
        assert_eq!(
            run(&doc, &rollup()),
            rejected(Rejection::NotAggregate),
            "{doc}"
        );
    }
}

#[test]
fn grain_requires_a_bucket_no_finer_than_the_rollup() {
    let buckets = [
        ("minute", false, false),
        ("five_minutes", false, false),
        ("fifteen_minutes", false, false),
        ("hour", true, false),
        ("day", true, true),
        ("week", true, true),
        ("month", true, true),
        ("quarter", true, true),
        ("year", true, true),
        ("none", true, true),
    ];
    for (bucket, hourly, daily) in buckets {
        let mut doc = query();
        doc["time"]["bucket"] = json!(bucket);
        for (grain, ok) in [(Grain::Hourly, hourly), (Grain::Daily, daily)] {
            let expected = if ok {
                Eligibility::Eligible
            } else {
                rejected(Rejection::Grain)
            };
            let descriptor = RollupDescriptor { grain, ..rollup() };
            assert_eq!(run(&doc, &descriptor), expected, "{bucket} {grain:?}");
        }
    }
}

#[test]
fn both_window_ends_must_fall_on_a_grain_boundary() {
    for (from, to) in [
        ("2026-12-01T09:00:00Z", "2026-12-08T00:00:00Z"),
        ("2026-12-01T00:00:00Z", "2026-12-08T10:00:00Z"),
        ("2026-12-01T00:00:00.000001Z", "2026-12-08T00:00:00Z"),
        ("2026-12-01T00:00:00Z", "2026-12-07T23:59:59.999999Z"),
    ] {
        assert_eq!(
            check(&spec(&query()), &window(from, to), &rollup()),
            rejected(Rejection::Alignment),
            "{from} {to}"
        );
    }
    let hourly = RollupDescriptor {
        grain: Grain::Hourly,
        ..rollup()
    };
    let hours = window("2026-12-01T09:00:00Z", "2026-12-01T10:00:00Z");
    assert_eq!(
        check(&spec(&query()), &hours, &hourly),
        Eligibility::Eligible
    );
    let half = window("2026-12-01T09:30:00Z", "2026-12-01T10:00:00Z");
    assert_eq!(
        check(&spec(&query()), &half, &hourly),
        rejected(Rejection::Alignment)
    );
}

/// Checks a window against a rollup of `grain` built in `zone`, queried in `zone`.
fn aligned(zone: &str, grain: Grain, from: &str, to: &str) -> Eligibility {
    let mut doc = query();
    doc["time"]["timezone"] = json!(zone);
    let descriptor = RollupDescriptor {
        grain,
        timezone: zone.into(),
        ..rollup()
    };
    check(&spec(&doc), &window(from, to), &descriptor)
}

fn assert_aligned(zone: &str, grain: Grain, from: &str, to: &str, ok: bool) {
    let expected = if ok {
        Eligibility::Eligible
    } else {
        rejected(Rejection::Alignment)
    };
    assert_eq!(
        aligned(zone, grain, from, to),
        expected,
        "{zone} {grain:?} {from} {to}"
    );
}

#[test]
fn cairo_dst_days_are_aligned_at_their_local_boundaries() {
    let zone = "Africa/Cairo";
    let daily = Grain::Daily;
    // 24 April 2026 has no midnight: it starts at 01:00+03:00 and lasts 23 hours.
    let start = "2026-04-24T01:00:00+03:00";
    assert_aligned(zone, daily, start, "2026-04-25T00:00:00+03:00", true);
    assert_aligned(zone, daily, "2026-04-23T00:00:00+02:00", start, true);
    // 24 hours after that start is one hour into 25 April.
    assert_aligned(zone, daily, start, "2026-04-25T01:00:00+03:00", false);
    assert_aligned(
        zone,
        daily,
        "2026-04-23T23:00:00+02:00",
        "2026-04-25T00:00:00+03:00",
        false,
    );
    // 29 October 2026 repeats 23:00 to 24:00 and lasts 25 hours.
    let long = "2026-10-29T00:00:00+03:00";
    assert_aligned(zone, daily, long, "2026-10-30T00:00:00+02:00", true);
    assert_aligned(zone, daily, long, "2026-10-29T23:00:00+02:00", false);
    // Both passes through 23:00 are hour boundaries.
    let hourly = Grain::Hourly;
    assert_aligned(zone, hourly, long, "2026-10-29T23:00:00+03:00", true);
    assert_aligned(zone, hourly, long, "2026-10-29T23:00:00+02:00", true);
}

#[test]
fn spring_forward_days_are_aligned_at_their_local_boundaries() {
    let zone = "America/New_York";
    let from = "2026-03-08T00:00:00-05:00";
    assert_aligned(zone, Grain::Daily, from, "2026-03-09T00:00:00-04:00", true);
    assert_aligned(zone, Grain::Daily, from, "2026-03-09T01:00:00-04:00", false);
    assert_aligned(zone, Grain::Hourly, from, "2026-03-08T03:00:00-04:00", true);
}

#[test]
fn hourly_boundaries_are_local_hours_in_fractional_offset_zones() {
    for (zone, local, utc) in [
        (
            "Asia/Kolkata",
            "2026-12-01T09:00:00+05:30",
            "2026-12-01T09:00:00Z",
        ),
        (
            "Asia/Kathmandu",
            "2026-12-01T09:00:00+05:45",
            "2026-12-01T09:00:00Z",
        ),
    ] {
        let to = "2026-12-02T09:00:00";
        let offset = &local[19..];
        assert_aligned(zone, Grain::Hourly, local, &format!("{to}{offset}"), true);
        assert_aligned(zone, Grain::Hourly, utc, &format!("{to}{offset}"), false);
        assert_aligned(zone, Grain::Hourly, local, &format!("{to}Z"), false);
    }
}

#[test]
fn timezone_and_week_start_must_match_the_rollup() {
    let mut doc = query();
    doc["time"]["timezone"] = json!("Africa/Cairo");
    assert_eq!(run(&doc, &rollup()), rejected(Rejection::Timezone));
    // Another name for the same clock is still not the zone the rollup was built with.
    doc["time"]["timezone"] = json!("Etc/UTC");
    assert_eq!(run(&doc, &rollup()), rejected(Rejection::Timezone));
    let descriptor = RollupDescriptor {
        week_start: TimeWeekStart::Sunday,
        ..rollup()
    };
    assert_eq!(run(&query(), &descriptor), rejected(Rejection::WeekStart));
}

#[test]
fn count_distinct_and_quantile_are_never_eligible() {
    for measure in [
        json!({"as":"x","fn":"count_distinct","field":"amount"}),
        json!({"as":"x","fn":"count_distinct","field":"city"}),
        json!({"as":"x","fn":"quantile","field":"amount","q":0.5}),
    ] {
        assert_eq!(
            run(&with_select(measure.clone()), &rollup()),
            rejected(Rejection::MeasureNotRollupSafe { measure: id("x") }),
            "{measure}"
        );
    }
}

#[test]
fn each_safe_measure_needs_its_stored_parts() {
    let all = [Stored::Sum, Stored::Count, Stored::Min, Stored::Max];
    for (function, needed) in [
        ("sum", vec![Stored::Sum]),
        ("min", vec![Stored::Min]),
        ("max", vec![Stored::Max]),
        ("avg", vec![Stored::Sum, Stored::Count]),
    ] {
        let doc = with_select(json!({"as":"x","fn":function,"field":"amount"}));
        let missing = rejected(Rejection::MeasureNotMaterialised { measure: id("x") });
        let keeping = |parts: BTreeSet<Stored>| RollupDescriptor {
            measures: BTreeMap::from([(id("amount"), parts)]),
            ..rollup()
        };
        let exact = keeping(needed.iter().copied().collect());
        assert_eq!(run(&doc, &exact), Eligibility::Eligible, "{function}");
        for part in needed {
            let without = keeping(all.into_iter().filter(|p| *p != part).collect());
            assert_eq!(run(&doc, &without), missing, "{function} without {part:?}");
        }
        let other = with_select(json!({"as":"x","fn":function,"field":"tax"}));
        assert_eq!(run(&other, &rollup()), missing, "{function} of tax");
    }
}

#[test]
fn count_needs_the_stored_row_count() {
    let descriptor = RollupDescriptor {
        row_count: false,
        ..rollup()
    };
    assert_eq!(
        run(&query(), &descriptor),
        rejected(Rejection::MeasureNotMaterialised { measure: id("n") })
    );
}

#[test]
fn one_unusable_measure_rejects_the_whole_query() {
    let mut doc = query();
    doc["query"]["select"] = json!([
        {"as":"n","fn":"count"},
        {"as":"people","fn":"count_distinct","field":"user_id"}
    ]);
    assert_eq!(
        run(&doc, &rollup()),
        rejected(Rejection::MeasureNotRollupSafe {
            measure: id("people")
        })
    );
}

#[test]
fn every_group_by_field_must_be_a_rollup_dimension() {
    let mut doc = query();
    doc["query"]["group_by"] = json!([{"field":"city","as":"town"}]);
    assert_eq!(run(&doc, &rollup()), Eligibility::Eligible);
    // The alias is an output name; it never stands in for a field.
    doc["query"]["group_by"] = json!([{"field":"city"},{"field":"country","as":"event"}]);
    assert_eq!(
        run(&doc, &rollup()),
        rejected(Rejection::Dimension {
            field: id("country")
        })
    );
}

/// `country` is not a rollup dimension, however deeply the predicate on it is nested.
fn filters() -> [Value; 4] {
    let kept = json!({"field":"city","op":"eq","value":"Cairo"});
    let lost = json!({"field":"country","op":"is_null"});
    [
        lost.clone(),
        json!({"all":[kept.clone(), lost.clone()]}),
        json!({"any":[kept.clone(), {"not": lost.clone()}]}),
        json!({"not":{"all":[{"any":[kept, lost]}]}}),
    ]
}

#[test]
fn the_query_filter_may_only_use_rollup_dimensions() {
    let mut doc = query();
    doc["query"]["filter"] = json!({"field":"city","op":"eq","value":"Cairo"});
    assert_eq!(run(&doc, &rollup()), Eligibility::Eligible);
    for filter in filters() {
        doc["query"]["filter"] = filter;
        assert_eq!(
            run(&doc, &rollup()),
            rejected(Rejection::Predicate {
                field: id("country")
            }),
            "{doc}"
        );
    }
}

#[test]
fn every_per_measure_filter_may_only_use_rollup_dimensions() {
    let mut doc = query();
    doc["query"]["select"] = json!([
        {"as":"n","fn":"count","filter":{"field":"city","op":"eq","value":"Cairo"}}
    ]);
    assert_eq!(run(&doc, &rollup()), Eligibility::Eligible);
    for filter in filters() {
        doc["query"]["select"] = json!([
            {"as":"n","fn":"count"},
            {"as":"s","fn":"sum","field":"amount","filter":filter}
        ]);
        assert_eq!(
            run(&doc, &rollup()),
            rejected(Rejection::Predicate {
                field: id("country")
            }),
            "{doc}"
        );
    }
}

#[test]
fn an_events_list_needs_the_event_dimension() {
    let mut doc = query();
    doc["query"]["events"] = json!(["order_paid"]);
    assert_eq!(run(&doc, &rollup()), Eligibility::Eligible);
    let descriptor = RollupDescriptor {
        dimensions: BTreeSet::from([id("city")]),
        ..rollup()
    };
    assert_eq!(
        run(&doc, &descriptor),
        rejected(Rejection::Predicate { field: id("event") })
    );
}

#[test]
fn time_field_must_be_the_partition_key_the_rollup_was_built_over() {
    let mut doc = query();
    doc["time"]["field"] = json!("ts");
    assert_eq!(run(&doc, &rollup()), Eligibility::Eligible);
    doc["time"]["field"] = json!("paid_at");
    assert_eq!(run(&doc, &rollup()), rejected(Rejection::TimeField));
    // An omitted field is the source's partition key, whatever that key is called.
    let nginx = RollupDescriptor {
        partition_key: id("time_local"),
        ..rollup()
    };
    assert_eq!(run(&query(), &nginx), Eligibility::Eligible);
    doc["time"]["field"] = json!("ts");
    assert_eq!(run(&doc, &nginx), rejected(Rejection::TimeField));
}

#[test]
fn rejections_have_stable_codes_and_name_only_safe_identifiers() {
    let x = || id("x");
    for (reason, code, text) in [
        (Rejection::NotAggregate, "rollup_not_aggregate", None),
        (Rejection::TimeField, "rollup_time_field", None),
        (Rejection::Grain, "rollup_grain", None),
        (Rejection::Alignment, "rollup_alignment", None),
        (Rejection::Timezone, "rollup_timezone", None),
        (Rejection::WeekStart, "rollup_week_start", None),
        (
            Rejection::MeasureNotRollupSafe { measure: x() },
            "rollup_measure_unsafe",
            Some("x"),
        ),
        (
            Rejection::MeasureNotMaterialised { measure: x() },
            "rollup_measure_missing",
            Some("x"),
        ),
        (
            Rejection::Dimension { field: x() },
            "rollup_dimension",
            Some("x"),
        ),
        (
            Rejection::Predicate { field: x() },
            "rollup_predicate",
            Some("x"),
        ),
    ] {
        assert_eq!(reason.code(), code);
        let expected = text.map_or(code.to_owned(), |name| format!("{code}: {name}"));
        assert_eq!(reason.to_string(), expected);
    }
}
