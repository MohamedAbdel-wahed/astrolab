//! Semantics sections 12 and 13: reserved columns, name uniqueness, identifier segments,
//! `time.bucket` applicability, and predicate typing. Every rejection below is also checked to be
//! schema-VALID, which demonstrates the one-way invariant (Rust may be stricter, never looser).
use astrolab::{
    result::{ColumnType, reserved_columns},
    spec::{Filter, FilterLeaf, Ident, Query, QueryKind, Scalar, ScalarType, Spec, from_slice},
};
use serde_json::{Value, json};
use std::{fs, path::PathBuf};

fn examples() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../spec/v1")
}
fn example(name: &str) -> Value {
    serde_json::from_slice(&fs::read(examples().join("examples").join(name)).unwrap()).unwrap()
}
fn schema() -> jsonschema::Validator {
    let document: Value =
        serde_json::from_slice(&fs::read(examples().join("astrolab-spec-1.0.json")).unwrap())
            .unwrap();
    jsonschema::options()
        .should_validate_formats(true)
        .build(&document)
        .unwrap()
}
fn parse(doc: &Value) -> Result<Spec, astrolab::Error> {
    from_slice(&serde_json::to_vec(doc).unwrap())
}
fn reason(doc: &Value) -> String {
    let error = parse(doc).expect_err("must be rejected");
    assert_eq!(error.code(), "spec_invalid");
    serde_json::to_value(error).unwrap()["details"]["reason"]
        .as_str()
        .unwrap()
        .to_owned()
}
/// Asserts the schema accepts `doc` (so the rejection is Rust being stricter) and Rust rejects
/// it with `expected`.
fn stricter(doc: &Value, expected: &str) {
    assert!(
        schema().is_valid(doc),
        "schema must accept (Rust stricter): {doc}"
    );
    assert_eq!(reason(doc), expected, "{doc}");
}
fn accepted(doc: &Value) {
    assert!(schema().is_valid(doc), "schema rejects: {doc}");
    parse(doc).unwrap_or_else(|e| panic!("{e}: {doc}"));
}

fn aggregate() -> Value {
    example("daily-revenue.json")
}
fn funnel() -> Value {
    example("funnel-checkout.json")
}
fn retention() -> Value {
    example("retention-signup.json")
}
fn threshold() -> Value {
    example("security-failed-logins.json")
}
/// The threshold example with the window mode and `order_by` stated by the caller, so no test
/// depends on which form the example happens to take. `None` leaves `window_mode` absent.
fn threshold_in(mode: Option<&str>, keys: &[&str]) -> Value {
    let mut doc = threshold();
    let query = doc["query"].as_object_mut().unwrap();
    match mode {
        Some(mode) => query.insert("window_mode".into(), json!(mode)),
        None => query.remove("window_mode"),
    };
    query.insert(
        "order_by".into(),
        keys.iter().map(|k| json!({"key":k})).collect(),
    );
    doc
}

#[test]
fn reserved_names_for_aggregate_apply_only_when_a_bucket_column_exists() {
    // time.bucket is "day": `bucket` is a real column.
    let mut doc = aggregate();
    doc["query"]["select"] = json!([{"as":"bucket","fn":"count"}]);
    stricter(&doc, "reserved_column_collision");
    let mut doc = aggregate();
    doc["query"]["group_by"] = json!([{"field":"city","as":"bucket"}]);
    stricter(&doc, "reserved_column_collision");
    let mut doc = aggregate();
    doc["query"]["group_by"] = json!([{"field":"bucket"}]);
    stricter(&doc, "reserved_column_collision");
    // Matching is exact and case-sensitive.
    let mut doc = aggregate();
    doc["query"]["group_by"] = json!([{"field":"Bucket"},{"field":"BUCKET"}]);
    accepted(&doc);
    // time.bucket is "none": there is no `bucket` column, so the name is free.
    let mut doc = aggregate();
    doc["time"]["bucket"] = json!("none");
    doc["query"]["group_by"] = json!([{"field":"bucket"}]);
    doc["query"]["select"] = json!([{"as":"bucket_total","fn":"count"}]);
    accepted(&doc);
    let mut doc = aggregate();
    doc["time"].as_object_mut().unwrap().remove("bucket");
    doc["query"]["select"] = json!([{"as":"bucket","fn":"count"}]);
    accepted(&doc);
}

#[test]
fn reserved_names_for_funnel_and_threshold() {
    for name in [
        "step",
        "event",
        "identities",
        "conversion_from_start",
        "conversion_from_previous",
    ] {
        let mut doc = funnel();
        doc["query"]["group_by"] = json!([{"field":"city","as":name}]);
        stricter(&doc, "reserved_column_collision");
        let mut doc = funnel();
        doc["query"]["group_by"] = json!([{"field":name}]);
        stricter(&doc, "reserved_column_collision");
        // The reserved names of another kind are not reserved here.
        let mut doc = funnel();
        doc["query"]["group_by"] = json!([{"field":"city","as":"rate"}]);
        accepted(&doc);
    }
    for name in [
        "window_start",
        "window_end",
        "breached",
        "first_breach_at",
        "peak",
        "peak_window_start",
        "peak_window_end",
    ] {
        // The reserved names belong to the kind, so they are refused in BOTH window modes.
        for mode in ["tumbling", "sliding"] {
            let mut doc = threshold_in(Some(mode), &[]);
            doc["query"]["measure"] = json!({"as":name,"fn":"count"});
            stricter(&doc, "reserved_column_collision");
            let mut doc = threshold_in(Some(mode), &[]);
            doc["query"]["group_by"] = json!([{"field":"remote_addr","as":name}]);
            stricter(&doc, "reserved_column_collision");
        }
    }
    // `bucket` is NOT reserved for threshold (it has no bucket column).
    for mode in ["tumbling", "sliding"] {
        let mut doc = threshold_in(Some(mode), &[]);
        doc["query"]["group_by"] = json!([{"field":"remote_addr","as":"bucket"}]);
        accepted(&doc);
    }
}

#[test]
fn reserved_column_table_matches_section_12_and_retention_has_censored_bool() {
    let names = |kind, bucket| -> Vec<&'static str> {
        reserved_columns(kind, bucket)
            .iter()
            .map(|c| c.name)
            .collect()
    };
    assert_eq!(names(QueryKind::Aggregate, true), ["bucket"]);
    assert!(names(QueryKind::Aggregate, false).is_empty());
    assert_eq!(
        names(QueryKind::Funnel, false),
        [
            "step",
            "event",
            "identities",
            "conversion_from_start",
            "conversion_from_previous"
        ]
    );
    assert_eq!(
        names(QueryKind::Retention, false),
        [
            "cohort",
            "offset",
            "cohort_size",
            "returned",
            "rate",
            "censored"
        ]
    );
    assert_eq!(
        names(QueryKind::Threshold, false),
        [
            "window_start",
            "window_end",
            "breached",
            "first_breach_at",
            "peak",
            "peak_window_start",
            "peak_window_end"
        ]
    );
    let censored = reserved_columns(QueryKind::Retention, false)
        .iter()
        .find(|c| c.name == "censored")
        .unwrap();
    assert_eq!(
        censored.ty.column_type(&ColumnType::I64 {}),
        ColumnType::Bool {}
    );
    let peak = reserved_columns(QueryKind::Threshold, false)
        .iter()
        .find(|c| c.name == "peak")
        .unwrap();
    let money = ColumnType::Money {
        currency: "EGP".into(),
        scale: 2,
    };
    assert_eq!(peak.ty.column_type(&money), money);
    // A retention spec can carry no output names, so its reserved names can never collide, and
    // `query.kind()` selects the right table.
    let spec = parse(&retention()).unwrap();
    assert_eq!(spec.query.kind(), QueryKind::Retention);
    assert!(matches!(spec.query, Query::Retention(_)));
}

#[test]
fn duplicate_and_colliding_output_names_have_distinct_reasons() {
    let mut doc = aggregate();
    doc["query"]["select"] = json!([{"as":"n","fn":"count"},{"as":"n","fn":"count"}]);
    stricter(&doc, "measure_name_duplicate");
    let mut doc = aggregate();
    doc["query"]["group_by"] = json!([{"field":"city"},{"field":"x","as":"city"}]);
    stricter(&doc, "dimension_name_duplicate");
    let mut doc = aggregate();
    doc["query"]["group_by"] = json!([{"field":"city","as":"amount_sum"}]);
    stricter(&doc, "output_name_collision");
    // Four columns all named `bucket` was the reviewed failure.
    let mut doc = aggregate();
    doc["query"]["select"] = json!([{"as":"bucket","fn":"count"},{"as":"bucket","fn":"count"}]);
    doc["query"]["group_by"] = json!([{"field":"bucket"},{"field":"x","as":"bucket"}]);
    assert_eq!(reason(&doc), "measure_name_duplicate");
}

#[test]
fn lookup_is_case_sensitive_and_never_normalised() {
    let mut doc = aggregate();
    doc["query"]["group_by"] = json!([{"field":"A"},{"field":"a"}]);
    doc["query"]["select"] = json!([{"as":"N","fn":"count"},{"as":"n","fn":"count"}]);
    accepted(&doc);
    let spec = parse(&doc).unwrap();
    let Query::Aggregate(q) = &spec.query else {
        panic!()
    };
    let dimensions = q.group_by.as_ref().unwrap();
    assert_eq!(dimensions[0].field.as_str(), "A");
    assert_eq!(dimensions[1].field.as_str(), "a");
    assert_ne!(Ident::new("A").unwrap(), Ident::new("a").unwrap());
    // order_by keys are exact too: `N` and `n` are both declared, `bucket` is not `Bucket`.
    let mut ordered = doc.clone();
    ordered["query"]["order_by"] = json!([{"key":"N"},{"key":"n"}]);
    accepted(&ordered);
    ordered["query"]["order_by"] = json!([{"key":"Bucket"}]);
    stricter(&ordered, "order_key_invalid");
    // Round-trip keeps the case.
    let wire = serde_json::to_value(&spec).unwrap();
    assert_eq!(wire["query"]["group_by"][0]["field"], "A");
}

#[test]
fn empty_dotted_segments_are_rejected_everywhere_an_identifier_appears() {
    for bad in ["a..b", "a.", "a.b.", "a...", "x._."] {
        // `x._.` has the empty segment only at the end; `x._` would be fine.
        assert!(
            Ident::new(bad).is_err() == bad.split('.').any(str::is_empty),
            "{bad}"
        );
        let place: Vec<(&str, Value)> = vec![
            ("group_by", json!([{"field":bad}])),
            ("group_by", json!([{"field":"city","as":bad}])),
            ("select", json!([{"as":bad,"fn":"count"}])),
            ("select", json!([{"as":"n","fn":"sum","field":bad}])),
            ("events", json!([bad])),
            ("filter", json!({"field":bad,"op":"is_null"})),
            ("filter", json!({"not":{"field":bad,"op":"eq","value":1}})),
        ];
        for (key, value) in place {
            let mut doc = aggregate();
            doc["query"][key] = value;
            stricter(&doc, "identifier_empty_segment");
        }
        let mut doc = funnel();
        doc["query"]["identity"] = json!(bad);
        stricter(&doc, "identifier_empty_segment");
        let mut doc = aggregate();
        doc["report"] = json!(bad);
        stricter(&doc, "identifier_empty_segment");
    }
    for good in ["a", "a.b", "a_b.c1", "_.x", "a.1", "billing.country"] {
        let mut doc = aggregate();
        doc["query"]["group_by"] = json!([{"field":good}]);
        accepted(&doc);
    }
    // The existing character rules still win and keep their own reason.
    let mut doc = aggregate();
    doc["query"]["group_by"] = json!([{"field":"a b"}]);
    assert!(!schema().is_valid(&doc));
    assert!(parse(&doc).is_err());
}

#[test]
fn time_bucket_is_rejected_for_kinds_with_their_own_grain() {
    for bucket in [
        "minute",
        "five_minutes",
        "fifteen_minutes",
        "hour",
        "day",
        "week",
        "month",
        "quarter",
        "year",
    ] {
        for mut doc in [funnel(), retention(), threshold()] {
            doc["time"]["bucket"] = json!(bucket);
            stricter(&doc, "time_bucket_not_applicable");
        }
        let mut doc = aggregate();
        doc["time"]["bucket"] = json!(bucket);
        accepted(&doc);
    }
    for mut doc in [funnel(), retention(), threshold()] {
        doc["time"]["bucket"] = json!("none");
        accepted(&doc);
    }
}

#[test]
fn threshold_window_modes_match_the_schema() {
    use astrolab::spec::ThresholdWindowMode::{Sliding, Tumbling};
    let mode_of = |doc: &Value| {
        let spec = parse(doc).unwrap();
        let Query::Threshold(q) = &spec.query else {
            panic!()
        };
        q.window_mode
    };
    // Each mode orders by its own columns (sections 7 and 12): tumbling has the measure column,
    // sliding has `peak`. The other mode's key is refused.
    let doc = threshold_in(Some("tumbling"), &["failed_logins"]);
    accepted(&doc);
    assert_eq!(mode_of(&doc), Tumbling);
    stricter(
        &threshold_in(Some("tumbling"), &["peak"]),
        "order_key_invalid",
    );
    let doc = threshold_in(Some("sliding"), &["peak"]);
    accepted(&doc);
    assert_eq!(mode_of(&doc), Sliding);
    stricter(
        &threshold_in(Some("sliding"), &["failed_logins"]),
        "order_key_invalid",
    );
    // Absent means tumbling.
    let doc = threshold_in(None, &["failed_logins"]);
    accepted(&doc);
    assert_eq!(mode_of(&doc), Tumbling);
    // Anything else is rejected, never defaulted.
    for bad in [json!("hopping"), json!("Sliding"), json!(null), json!("")] {
        let mut doc = threshold_in(None, &[]);
        doc["query"]["window_mode"] = bad;
        assert!(!schema().is_valid(&doc));
        assert!(parse(&doc).is_err(), "{doc}");
    }
    // A9: sliding supports only count and sum. The schema enforces it; Rust re-checks.
    for measure in [
        json!({"as":"m","fn":"avg","field":"x"}),
        json!({"as":"m","fn":"min","field":"x"}),
        json!({"as":"m","fn":"max","field":"x"}),
        json!({"as":"m","fn":"count_distinct","field":"x"}),
        json!({"as":"m","fn":"quantile","field":"x","q":0.5}),
    ] {
        let mut doc = threshold_in(Some("sliding"), &[]);
        doc["query"]["measure"] = measure;
        assert!(!schema().is_valid(&doc), "{doc}");
        assert_eq!(reason(&doc), "sliding_measure_unsupported");
        doc["query"]["window_mode"] = json!("tumbling");
        accepted(&doc);
    }
    let mut doc = threshold_in(Some("sliding"), &[]);
    doc["query"]["measure"] = json!({"as":"m","fn":"sum","field":"x"});
    accepted(&doc);
}

fn with_filter(filter: Value) -> Value {
    let mut doc = aggregate();
    doc["query"]["filter"] = filter;
    doc
}
fn leaf(op: &str, extra: Value) -> Value {
    let mut leaf = json!({"field":"city","op":op});
    for (k, v) in extra.as_object().unwrap() {
        leaf[k] = v.clone();
    }
    leaf
}

#[test]
fn string_operators_require_a_string_operand() {
    for op in ["contains", "starts_with", "ends_with"] {
        accepted(&with_filter(leaf(op, json!({"value":"Cai"}))));
        accepted(&with_filter(leaf(op, json!({"value":""}))));
        for bad in [json!(false), json!(true), json!(1), json!(1.5), json!(null)] {
            stricter(
                &with_filter(leaf(op, json!({"value":bad}))),
                "predicate_operand_type",
            );
        }
    }
}

#[test]
fn ordering_operators_take_a_number_or_a_string() {
    for op in ["lt", "lte", "gt", "gte"] {
        accepted(&with_filter(leaf(op, json!({"value":10}))));
        accepted(&with_filter(leaf(op, json!({"value":-1.5}))));
        accepted(&with_filter(leaf(op, json!({"value":"m"}))));
        for bad in [json!(true), json!(false), json!(null)] {
            stricter(
                &with_filter(leaf(op, json!({"value":bad}))),
                "predicate_operand_type",
            );
        }
    }
}

#[test]
fn equality_and_membership_accept_any_scalar() {
    for op in ["eq", "ne"] {
        for value in [json!("x"), json!(1), json!(1.5), json!(true), json!(null)] {
            accepted(&with_filter(leaf(op, json!({"value":value}))));
        }
    }
    for op in ["in", "not_in"] {
        for values in [
            json!(["a", "b"]),
            json!([1, 2.5]),
            json!([true, false]),
            json!([null]),
        ] {
            accepted(&with_filter(leaf(op, json!({"values":values}))));
        }
        for values in [
            json!([1, "1"]),
            json!(["a", null]),
            json!([true, 1]),
            json!([null, false]),
            json!(["a", "b", 3]),
        ] {
            stricter(
                &with_filter(leaf(op, json!({"values":values}))),
                "predicate_set_mixed_types",
            );
        }
    }
}

#[test]
fn ranges_are_same_typed_and_ordered() {
    accepted(&with_filter(leaf("between", json!({"low":1,"high":10}))));
    accepted(&with_filter(leaf("between", json!({"low":5,"high":5}))));
    accepted(&with_filter(leaf(
        "between",
        json!({"low":-2.5,"high":-2.25}),
    )));
    accepted(&with_filter(leaf("between", json!({"low":"a","high":"b"}))));
    accepted(&with_filter(leaf("between", json!({"low":"a","high":"a"}))));
    stricter(
        &with_filter(leaf("between", json!({"low":10,"high":1}))),
        "predicate_range_reversed",
    );
    stricter(
        &with_filter(leaf("between", json!({"low":"b","high":"a"}))),
        "predicate_range_reversed",
    );
    stricter(
        &with_filter(leaf("between", json!({"low":1,"high":"2"}))),
        "predicate_range_type_mismatch",
    );
    stricter(
        &with_filter(leaf("between", json!({"low":"1","high":2}))),
        "predicate_range_type_mismatch",
    );
    // Booleans and null have no order, so they cannot bound a range (judgement call).
    for (low, high) in [(json!(false), json!(true)), (json!(null), json!(null))] {
        stricter(
            &with_filter(leaf("between", json!({"low":low,"high":high}))),
            "predicate_operand_type",
        );
    }
}

#[test]
fn string_comparison_is_bytewise_and_case_sensitive() {
    // 'B' (0x42) sorts before 'a' (0x61), so ["B","a"] is a valid range and ["a","B"] is not.
    accepted(&with_filter(leaf("between", json!({"low":"B","high":"a"}))));
    stricter(
        &with_filter(leaf("between", json!({"low":"a","high":"B"}))),
        "predicate_range_reversed",
    );
    // Composed and decomposed e-acute are different values: both survive deduplication.
    let composed = "\u{e9}";
    let decomposed = "e\u{301}";
    let spec = parse(&with_filter(leaf(
        "in",
        json!({"values":[composed, decomposed, "E", "e", "E"]}),
    )))
    .unwrap();
    assert_eq!(in_values(&spec).len(), 4);
}

fn in_values(spec: &Spec) -> &Vec<Scalar> {
    let Query::Aggregate(q) = &spec.query else {
        panic!()
    };
    let Some(Filter::Leaf(FilterLeaf::In { values, .. })) = &q.filter else {
        panic!("not an `in` leaf")
    };
    values
}

#[test]
fn in_values_are_deduplicated_without_changing_meaning() {
    let spec = parse(&with_filter(leaf(
        "in",
        json!({"values":[1, 1.0, 2, 1, 2.0]}),
    )))
    .unwrap();
    assert_eq!(in_values(&spec).len(), 2, "1 and 1.0 are one number");
    let spec = parse(&with_filter(leaf(
        "in",
        json!({"values":["a","b","a","b","c"]}),
    )))
    .unwrap();
    let kept: Vec<&str> = in_values(&spec)
        .iter()
        .map(|v| match v {
            Scalar::Str(s) => s.as_str(),
            _ => panic!(),
        })
        .collect();
    assert_eq!(kept, ["a", "b", "c"], "first occurrence wins, order kept");
    // 100 identical values are within the schema bound and collapse to one; 101 are not.
    let hundred = vec![json!("x"); 100];
    let spec = parse(&with_filter(leaf("in", json!({"values":hundred})))).unwrap();
    assert_eq!(in_values(&spec).len(), 1);
    let too_many = vec![json!("x"); 101];
    let doc = with_filter(leaf("in", json!({"values":too_many})));
    assert!(!schema().is_valid(&doc));
    assert!(parse(&doc).is_err());
    // Different types are never equal, so they are never merged, and are then a type error.
    stricter(
        &with_filter(leaf("in", json!({"values":[1,"1"]}))),
        "predicate_set_mixed_types",
    );
    // Dedup happens after the schema bound, and on not_in as well.
    let spec = parse(&with_filter(leaf("not_in", json!({"values":[true,true]})))).unwrap();
    let Query::Aggregate(q) = &spec.query else {
        panic!()
    };
    let Some(Filter::Leaf(FilterLeaf::NotIn { values, .. })) = &q.filter else {
        panic!()
    };
    assert_eq!(values.len(), 1);
}

#[test]
fn typing_is_checked_in_every_filter_position_and_through_combinators() {
    let bad = leaf("contains", json!({"value":false}));
    let nested = json!({"all":[{"any":[{"not":bad.clone()}]}]});
    stricter(&with_filter(nested), "predicate_operand_type");
    let mut doc = aggregate();
    doc["query"]["select"] = json!([{"as":"n","fn":"count","filter":bad.clone()}]);
    stricter(&doc, "predicate_operand_type");
    let mut doc = funnel();
    doc["query"]["steps"][0]["filter"] = bad.clone();
    stricter(&doc, "predicate_operand_type");
    let mut doc = funnel();
    doc["query"]["filter"] = bad.clone();
    stricter(&doc, "predicate_operand_type");
    let mut doc = retention();
    doc["query"]["filter"] = bad.clone();
    stricter(&doc, "predicate_operand_type");
    let mut doc = threshold();
    doc["query"]["filter"] = bad.clone();
    stricter(&doc, "predicate_operand_type");
    let mut doc = threshold();
    doc["query"]["measure"]["filter"] = bad;
    stricter(&doc, "predicate_operand_type");
}

#[test]
fn filter_shape_errors_are_still_rejected_after_the_deserializer_rewrite() {
    for filter in [
        json!({"all":[leaf("eq", json!({"value":1}))],"any":[]}),
        json!({"all":[]}),
        json!({"not":1}),
        json!({"field":"c","op":"eq"}),
        json!({"field":"c","op":"eq","value":1,"extra":true}),
        json!({"all":[leaf("eq", json!({"value":1}))],"extra":true}),
        json!([]),
        json!("x"),
        json!(null),
        json!({}),
    ] {
        let doc = with_filter(filter);
        assert!(!schema().is_valid(&doc), "{doc}");
        assert!(parse(&doc).is_err(), "{doc}");
    }
}

#[test]
fn scalar_types_are_closed_and_never_equal_across_types() {
    let values: Vec<Scalar> = serde_json::from_value(json!(["1", 1, true, null])).unwrap();
    let types: Vec<ScalarType> = values.iter().map(Scalar::scalar_type).collect();
    assert_eq!(
        types,
        [
            ScalarType::String,
            ScalarType::Number,
            ScalarType::Bool,
            ScalarType::Null
        ]
    );
    for (i, a) in values.iter().enumerate() {
        for (j, b) in values.iter().enumerate() {
            assert_eq!(a.same_value(b), i == j, "{i} {j}");
        }
    }
}

#[test]
fn in_process_numbers_outside_the_profile_are_rejected_by_validate() {
    let mut spec = parse(&with_filter(leaf("gt", json!({"value":1})))).unwrap();
    spec.validate().unwrap();
    let Query::Aggregate(q) = &mut spec.query else {
        panic!()
    };
    let Some(Filter::Leaf(FilterLeaf::Gt { value, .. })) = &mut q.filter else {
        panic!()
    };
    *value = Scalar::Number(serde_json::Number::from(9_007_199_254_740_993_i64));
    assert!(spec.validate().is_err());
}

#[test]
fn spec_limits_cannot_request_config_only_limits() {
    // max_record_bytes, max_concurrent_queries, max_spec_bytes and max_response_bytes are
    // operator-only; the schema has no such property and neither does `SpecLimits`.
    for key in [
        "max_record_bytes",
        "max_concurrent_queries",
        "max_spec_bytes",
        "max_response_bytes",
    ] {
        let mut doc = aggregate();
        doc["limits"] = json!({ key: 1 });
        assert!(!schema().is_valid(&doc), "{key}");
        assert!(parse(&doc).is_err(), "{key}");
    }
    for key in ["max_distinct_states", "max_partitions_scanned"] {
        let mut doc = aggregate();
        doc["limits"] = json!({ key: 1 });
        accepted(&doc);
    }
}

#[test]
fn order_by_keys_per_kind() {
    // tumbling (the default and explicit): measure, dimension, window_start, window_end.
    for mode in [None, Some("tumbling")] {
        accepted(&threshold_in(
            mode,
            &["failed_logins", "remote_addr", "window_start", "window_end"],
        ));
        for bad in [
            "first_breach_at",
            "peak",
            "peak_window_start",
            "peak_window_end",
            "breached",
            "bucket",
            "missing",
            "Window_Start",
        ] {
            stricter(&threshold_in(mode, &[bad]), "order_key_invalid");
        }
    }
    // sliding: dimension, first_breach_at, peak. No measure column, no window columns.
    accepted(&threshold_in(
        Some("sliding"),
        &["remote_addr", "first_breach_at", "peak"],
    ));
    for bad in [
        "failed_logins",
        "window_start",
        "window_end",
        "breached",
        "bucket",
        "peak_window_start",
    ] {
        stricter(&threshold_in(Some("sliding"), &[bad]), "order_key_invalid");
    }
    // aggregate: measure, dimension, bucket (only when bucketing).
    let mut doc = aggregate();
    doc["query"]["order_by"] = json!([{"key":"amount_sum"},{"key":"city"},{"key":"bucket"}]);
    accepted(&doc);
    for bad in ["window_start", "step", "peak"] {
        doc["query"]["order_by"] = json!([{ "key": bad }]);
        stricter(&doc, "order_key_invalid");
    }
    doc["time"]["bucket"] = json!("none");
    doc["query"]["order_by"] = json!([{"key":"bucket"}]);
    stricter(&doc, "order_key_invalid");
    // funnel and retention accept no order_by at all.
    for mut doc in [funnel(), retention()] {
        doc["query"]["order_by"] = json!([{"key":"step"}]);
        assert!(!schema().is_valid(&doc));
        assert!(parse(&doc).is_err());
    }
}

fn relative(window: Value) -> Value {
    let mut doc = aggregate();
    doc["time"] = json!({"last": window, "bucket":"day","timezone":"Africa/Cairo"});
    doc
}

#[test]
fn relative_windows_deserialize_and_round_trip() {
    for window in [
        json!({"minutes":1}),
        json!({"minutes":525600}),
        json!({"hours":8760}),
        json!({"days":30}),
        json!({"days":3650}),
        json!({"weeks":520}),
        json!({"months":120}),
    ] {
        let doc = relative(window.clone());
        accepted(&doc);
        let spec = parse(&doc).unwrap();
        let wire = serde_json::to_value(&spec).unwrap();
        assert_eq!(wire["time"]["last"], window);
        assert!(wire["time"].get("from").is_none() && wire["time"].get("to").is_none());
        // Re-encoding is accepted by both sides.
        accepted(&wire);
        parse(&wire).unwrap();
    }
    // The other branch is unchanged.
    let spec = parse(&aggregate()).unwrap();
    assert!(matches!(
        spec.time.window,
        astrolab::spec::TimeWindow::Absolute { .. }
    ));
}

#[test]
fn relative_windows_are_closed_and_exclusive() {
    // Bounds, wrong units, two units, none, wrong types.
    for bad in [
        json!({}),
        json!({"days":0}),
        json!({"days":3651}),
        json!({"minutes":525601}),
        json!({"hours":8761}),
        json!({"weeks":521}),
        json!({"months":121}),
        json!({"days":-1}),
        json!({"days":1.5}),
        json!({"days":"3"}),
        json!({"days":null}),
        json!({"days":1,"hours":1}),
        json!({"years":1}),
        json!({"fortnights":1}),
        json!({"days":1,"extra":true}),
        json!([]),
        json!(3),
        json!(null),
    ] {
        let doc = relative(bad.clone());
        assert!(!schema().is_valid(&doc), "schema accepted {bad}");
        assert!(parse(&doc).is_err(), "Rust accepted {bad}");
    }
}

#[test]
fn integer_valued_float_unit_counts_are_rejected_by_rust_only() {
    // The schema counts 1.0 as an integer; the wire profile (section 14) does not.
    let doc = relative(json!({"days":1.0}));
    assert!(schema().is_valid(&doc));
    assert!(parse(&doc).is_err());
}

#[test]
fn from_to_and_last_together_are_refused_with_a_distinct_reason() {
    for time in [
        json!({"from":"2026-11-04T00:00:00Z","to":"2026-12-04T00:00:00Z","last":{"days":3}}),
        json!({"from":"2026-11-04T00:00:00Z","last":{"days":3}}),
        json!({"to":"2026-12-04T00:00:00Z","last":{"days":3}}),
    ] {
        let mut doc = aggregate();
        doc["time"] = time;
        assert!(!schema().is_valid(&doc), "{doc}");
        assert_eq!(reason(&doc), "time_window_ambiguous", "{doc}");
    }
    for time in [
        json!({}),
        json!({"bucket":"day"}),
        json!({"from":"2026-11-04T00:00:00Z"}),
        json!({"to":"2026-12-04T00:00:00Z"}),
    ] {
        let mut doc = aggregate();
        doc["time"] = time;
        assert!(!schema().is_valid(&doc), "{doc}");
        assert_eq!(reason(&doc), "time_window_incomplete", "{doc}");
    }
    let mut doc = aggregate();
    doc["time"]["unknown"] = json!(1);
    assert!(!schema().is_valid(&doc));
    assert!(parse(&doc).is_err());
    let mut doc = relative(json!({"days":1}));
    doc["time"]["unknown"] = json!(1);
    assert!(!schema().is_valid(&doc));
    assert!(parse(&doc).is_err());
}

#[test]
fn relative_window_keeps_bucket_zone_week_start_and_field() {
    let mut doc = relative(json!({"weeks":4}));
    doc["time"]["week_start"] = json!("sunday");
    doc["time"]["field"] = json!("created_at");
    accepted(&doc);
    let spec = parse(&doc).unwrap();
    assert_eq!(spec.time.timezone, "Africa/Cairo");
    assert_eq!(spec.time.week_start, astrolab::spec::TimeWeekStart::Sunday);
    assert_eq!(spec.time.field.as_ref().unwrap().as_str(), "created_at");
    // An unknown zone is still an error for a relative window.
    let mut doc = relative(json!({"days":1}));
    doc["time"]["timezone"] = json!("Not/AZone");
    assert_eq!(reason(&doc), "timezone_invalid");
    // time.bucket rule still applies.
    let mut doc = funnel();
    doc["time"] = json!({"last":{"days":3},"bucket":"day"});
    stricter(&doc, "time_bucket_not_applicable");
}
