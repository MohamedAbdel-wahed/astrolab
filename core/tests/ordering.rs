//! Row order (semantics section 5), column shape (section 7), paging, column typing and the
//! row-memory estimate. Every expected value is derived by hand from the input rows, and every
//! input is chosen so that a plausible wrong comparator yields a different answer.
mod support;
use astrolab::{Error, config::Config, error::LimitName, result::QueryResult, spec::Ident};
use serde_json::{Value, json};
use support::*;

const NOW: &str = "2026-01-05T00:00:00Z";
const DAY: i64 = 86400;

fn row(seconds: i64, props: Value) -> Value {
    event(seconds, "x", json!("u"), props)
}
fn count() -> Value {
    json!([{"fn":"count","as":"n"}])
}
fn grouped(select: Value, group_by: Value) -> Value {
    let mut q = aggregate(select);
    q["query"]["group_by"] = group_by;
    q
}
fn ordered(mut q: Value, order_by: Value) -> Value {
    q["query"]["order_by"] = order_by;
    q
}
fn daily(mut q: Value) -> Value {
    q["time"]["bucket"] = json!("day");
    q
}
fn out(rows: &[Value], q: Value) -> Value {
    run(rows, q).unwrap()
}
/// The values of one column, in row order.
fn column(result: &Value, name: &str) -> Vec<Value> {
    let rows = result["rows"].as_array().unwrap();
    rows.iter().map(|r| r[name].clone()).collect()
}
fn types(result: &Value) -> Vec<(String, String)> {
    let columns = result["meta"]["columns"].as_array().unwrap();
    columns
        .iter()
        .map(|c| {
            (
                c["name"].as_str().unwrap().to_owned(),
                c["type"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}
fn schema(expected: &[(&str, &str)]) -> Vec<(String, String)> {
    expected
        .iter()
        .map(|(n, t)| ((*n).to_owned(), (*t).to_owned()))
        .collect()
}

#[test]
fn ascending_and_descending_differ_from_each_other_and_from_group_order() {
    let rows: Vec<_> = ["a", "a", "b", "b", "b", "c"]
        .iter()
        .map(|c| row(0, json!({"city":c})))
        .collect();
    let q = grouped(count(), json!([{"field":"city"}]));
    for (dir, want) in [("asc", ["c", "a", "b"]), ("desc", ["b", "a", "c"])] {
        let result = out(&rows, ordered(q.clone(), json!([{"key":"n","dir":dir}])));
        assert_eq!(column(&result, "city"), want.map(|c| json!(c)), "{dir}");
    }
    // The default direction is ascending.
    let result = out(&rows, ordered(q, json!([{"key":"n"}])));
    assert_eq!(column(&result, "city"), ["c", "a", "b"].map(|c| json!(c)));
}

#[test]
fn nulls_first_and_last_are_independent_of_direction() {
    // s: a=5, b=null, c=9, d=null.
    let rows = vec![
        row(0, json!({"city":"a","v":5})),
        row(0, json!({"city":"b"})),
        row(0, json!({"city":"c","v":9})),
        row(0, json!({"city":"d"})),
    ];
    let q = grouped(
        json!([{"fn":"sum","field":"v","as":"s"}]),
        json!([{"field":"city"}]),
    );
    for (dir, nulls, want) in [
        ("asc", "last", ["a", "c", "b", "d"]),
        ("asc", "first", ["b", "d", "a", "c"]),
        ("desc", "last", ["c", "a", "b", "d"]),
        ("desc", "first", ["b", "d", "c", "a"]),
    ] {
        let order = json!([{"key":"s","dir":dir,"nulls":nulls}]);
        let result = out(&rows, ordered(q.clone(), order));
        assert_eq!(
            column(&result, "city"),
            want.map(|c| json!(c)),
            "{dir} nulls {nulls}"
        );
    }
    // The default placement is last.
    let result = out(&rows, ordered(q, json!([{"key":"s","dir":"desc"}])));
    assert_eq!(
        column(&result, "city"),
        ["c", "a", "b", "d"].map(|c| json!(c))
    );
}

#[test]
fn later_order_keys_apply_only_to_ties_of_earlier_ones() {
    // (p, v): a=(1,1) b=(2,1) c=(1,2) d=(2,2)
    let rows: Vec<_> = [("a", 1, 1), ("b", 2, 1), ("c", 1, 2), ("d", 2, 2)]
        .iter()
        .map(|(g, p, v)| row(0, json!({"g":g,"p":p,"v":v})))
        .collect();
    let q = grouped(
        json!([{"fn":"max","field":"p","as":"p_max"},{"fn":"max","field":"v","as":"v_max"}]),
        json!([{"field":"g"}]),
    );
    let order = json!([{"key":"p_max","dir":"desc"},{"key":"v_max","dir":"asc"}]);
    let result = out(&rows, ordered(q, order));
    assert_eq!(column(&result, "g"), ["b", "d", "a", "c"].map(|g| json!(g)));
}

#[test]
fn without_order_by_rows_sort_by_bucket_then_dimensions_left_to_right() {
    // Sorting by dimensions first would put (a,a) of day two before day one.
    let rows = vec![
        row(DAY, json!({"r":"a","c":"a"})),
        row(0, json!({"r":"b","c":"a"})),
        row(0, json!({"r":"a","c":"z"})),
        row(0, json!({"r":"a","c":"b"})),
    ];
    let q = daily(grouped(count(), json!([{"field":"r"},{"field":"c"}])));
    let result = out(&rows, q);
    let day1 = "2026-01-01T00:00:00Z";
    let day2 = "2026-01-02T00:00:00Z";
    assert_eq!(
        result["rows"],
        json!([
            {"bucket":day1,"r":"a","c":"b","n":1},
            {"bucket":day1,"r":"a","c":"z","n":1},
            {"bucket":day1,"r":"b","c":"a","n":1},
            {"bucket":day2,"r":"a","c":"a","n":1},
        ])
    );
    assert_eq!(
        types(&result),
        schema(&[
            ("bucket", "timestamp"),
            ("r", "string"),
            ("c", "string"),
            ("n", "i64")
        ])
    );
}

#[test]
fn with_order_by_ties_break_on_dimensions_then_bucket() {
    let rows = vec![
        row(0, json!({"city":"B"})),
        row(0, json!({"city":"C"})),
        row(0, json!({})),
        row(DAY, json!({"city":"A"})),
        row(DAY, json!({"city":"B"})),
    ];
    let q = daily(grouped(count(), json!([{"field":"city"}])));
    // Every n is 1, so the order is entirely the tiebreak: city ascending (null last), then day.
    let result = out(&rows, ordered(q, json!([{"key":"n","dir":"desc"}])));
    let day1 = "2026-01-01T00:00:00Z";
    let day2 = "2026-01-02T00:00:00Z";
    assert_eq!(
        result["rows"],
        json!([
            {"bucket":day2,"city":"A","n":1},
            {"bucket":day1,"city":"B","n":1},
            {"bucket":day2,"city":"B","n":1},
            {"bucket":day1,"city":"C","n":1},
            {"bucket":day1,"city":null,"n":1},
        ])
    );
}

#[test]
fn bucket_is_an_order_key_only_when_bucketing() {
    let rows = vec![
        row(0, json!({"p":"a","q":2})),
        row(0, json!({"p":"b","q":1})),
    ];
    // With bucket "none" the name `bucket` is free for a dimension. It is the second dimension,
    // so it must not be treated as the time key and sorted first.
    let q = grouped(count(), json!([{"field":"p"},{"field":"q","as":"bucket"}]));
    let result = out(&rows, q);
    assert_eq!(column(&result, "p"), [json!("a"), json!("b")]);
    assert_eq!(
        types(&result),
        schema(&[("p", "string"), ("bucket", "i64"), ("n", "i64")])
    );
    // With a real bucket it is an explicit key and honours the direction.
    let rows = vec![row(0, json!({})), row(DAY, json!({}))];
    let q = daily(aggregate(count()));
    let result = out(&rows, ordered(q, json!([{"key":"bucket","dir":"desc"}])));
    assert_eq!(
        column(&result, "bucket"),
        ["2026-01-02T00:00:00Z", "2026-01-01T00:00:00Z"].map(|t| json!(t))
    );
}

fn threshold(mode: &str, measure: Value, group_by: Value) -> Value {
    spec(
        json!({"kind":"threshold","window_mode":mode,"window_seconds":10,"op":"gte","value":2,
        "measure":measure,"group_by":group_by}),
    )
}
/// City B breaches in window [0,10) with two events; city A in [10,20) with three.
fn bursts() -> Vec<Value> {
    [(1, "B"), (2, "B"), (11, "A"), (12, "A"), (13, "A")]
        .iter()
        .map(|(t, c)| row(*t, json!({"city":c})))
        .collect()
}

#[test]
fn tumbling_orders_by_window_first_and_sliding_by_group() {
    let city = json!([{"field":"city"}]);
    let n = json!({"fn":"count","as":"n"});
    let tumbling = threshold("tumbling", n.clone(), city.clone());
    let sliding = threshold("sliding", n, city);
    let result = out(&bursts(), tumbling.clone());
    assert_eq!(
        result["rows"],
        json!([
            {"window_start":"2026-01-01T00:00:00Z","window_end":"2026-01-01T00:00:10Z","city":"B","n":2,"breached":true},
            {"window_start":"2026-01-01T00:00:10Z","window_end":"2026-01-01T00:00:20Z","city":"A","n":3,"breached":true},
        ])
    );
    assert_eq!(
        types(&result),
        schema(&[
            ("window_start", "timestamp"),
            ("window_end", "timestamp"),
            ("city", "string"),
            ("n", "i64"),
            ("breached", "bool")
        ])
    );
    let result = out(&bursts(), sliding.clone());
    assert_eq!(column(&result, "city"), [json!("A"), json!("B")]);
    assert_eq!(
        types(&result),
        schema(&[
            ("city", "string"),
            ("first_breach_at", "timestamp"),
            ("peak", "i64"),
            ("peak_window_start", "timestamp"),
            ("peak_window_end", "timestamp"),
            ("breached", "bool")
        ])
    );
    // Explicit order keys of each mode.
    for (q, key, dir, want) in [
        (&tumbling, "n", "desc", ["A", "B"]),
        (&tumbling, "n", "asc", ["B", "A"]),
        (&tumbling, "window_end", "desc", ["A", "B"]),
        (&sliding, "first_breach_at", "asc", ["B", "A"]),
        (&sliding, "peak", "desc", ["A", "B"]),
        (&sliding, "peak", "asc", ["B", "A"]),
    ] {
        let q = ordered(q.clone(), json!([{"key":key,"dir":dir}]));
        let result = out(&bursts(), q);
        assert_eq!(
            column(&result, "city"),
            want.map(|c| json!(c)),
            "{key} {dir}"
        );
    }
}

#[test]
fn tumbling_order_ties_break_on_dimension_before_window() {
    let rows: Vec<_> = [
        (1, "B"),
        (2, "B"),
        (11, "A"),
        (12, "A"),
        (21, "B"),
        (22, "B"),
    ]
    .iter()
    .map(|(t, c)| row(*t, json!({"city":c})))
    .collect();
    let q = threshold(
        "tumbling",
        json!({"fn":"count","as":"n"}),
        json!([{"field":"city"}]),
    );
    let result = out(&rows, ordered(q, json!([{"key":"n"}])));
    assert_eq!(column(&result, "city"), ["A", "B", "B"].map(|c| json!(c)));
    assert_eq!(
        column(&result, "window_start"),
        [
            "2026-01-01T00:00:10Z",
            "2026-01-01T00:00:00Z",
            "2026-01-01T00:00:20Z"
        ]
        .map(|t| json!(t))
    );
}

#[test]
fn limit_and_offset_at_their_boundaries() {
    let rows: Vec<_> = ["d", "b", "a", "c"]
        .iter()
        .map(|g| row(0, json!({"g":g})))
        .collect();
    for (offset, limit, want) in [
        (None, None, vec!["a", "b", "c", "d"]),
        (Some(0), Some(1), vec!["a"]),
        (Some(1), Some(2), vec!["b", "c"]),
        (None, Some(3), vec!["a", "b", "c"]),
        (None, Some(4), vec!["a", "b", "c", "d"]),
        (None, Some(5), vec!["a", "b", "c", "d"]),
        (Some(3), None, vec!["d"]),
        (Some(3), Some(2), vec!["d"]),
        (Some(4), None, vec![]),
        (Some(5), Some(1), vec![]),
    ] {
        let mut q = grouped(count(), json!([{"field":"g"}]));
        if let Some(offset) = offset {
            q["query"]["offset"] = json!(offset);
        }
        if let Some(limit) = limit {
            q["query"]["limit"] = json!(limit);
        }
        let result = out(&rows, q);
        let want: Vec<_> = want.into_iter().map(|g| json!(g)).collect();
        assert_eq!(
            column(&result, "g"),
            want,
            "offset {offset:?} limit {limit:?}"
        );
        assert_eq!(result["meta"]["rows_scanned"], 4);
        assert_eq!(result["meta"]["truncated"], false);
        // A page past the end still declares the column types.
        assert_eq!(types(&result), schema(&[("g", "string"), ("n", "i64")]));
    }
}

#[test]
fn threshold_limit_keeps_the_first_rows_of_the_order() {
    let mut q = threshold(
        "tumbling",
        json!({"fn":"count","as":"n"}),
        json!([{"field":"city"}]),
    );
    q["query"]["limit"] = json!(1);
    let result = out(&bursts(), ordered(q, json!([{"key":"n","dir":"desc"}])));
    assert_eq!(column(&result, "city"), [json!("A")]);
}

#[test]
fn each_scalar_type_is_inferred_from_cells_with_nulls_skipped() {
    // Nulls sort first here, so inference has to step over a null cell.
    for (value, name) in [
        (json!("s"), "string"),
        (json!(7), "i64"),
        (json!(1.5), "f64"),
        (json!(true), "bool"),
    ] {
        let rows = vec![row(0, json!({"v":value})), row(0, json!({}))];
        let q = grouped(count(), json!([{"field":"v"}]));
        let result = out(&rows, ordered(q, json!([{"key":"v","nulls":"first"}])));
        assert_eq!(column(&result, "v"), [Value::Null, value]);
        assert_eq!(types(&result), schema(&[("v", name), ("n", "i64")]));
    }
    // A field that is never present has no type at all.
    let result = out(
        &[row(0, json!({}))],
        grouped(count(), json!([{"field":"v"}])),
    );
    assert_eq!(types(&result), schema(&[("v", "null"), ("n", "i64")]));
    // Money carries its declaration whether or not there is a value.
    let result = out(
        &[row(0, json!({}))],
        grouped(count(), json!([{"field":"amount"}])),
    );
    assert_eq!(
        result["meta"]["columns"][0],
        json!({"name":"amount","type":"money","currency":"EGP","scale":2})
    );
}

#[test]
fn integers_and_floats_unite_to_f64_in_either_order() {
    for values in [[json!(1), json!(2.5)], [json!(0.5), json!(2)]] {
        let rows: Vec<_> = values.iter().map(|v| row(0, json!({"v":v}))).collect();
        let result = out(&rows, grouped(count(), json!([{"field":"v"}])));
        let want = values.map(|v| json!(v.as_f64().unwrap()));
        assert_eq!(column(&result, "v"), want);
        assert_eq!(types(&result), schema(&[("v", "f64"), ("n", "i64")]));
    }
}

#[test]
fn incompatible_scalar_cells_fail_instead_of_declaring_a_wrong_type() {
    let rows = vec![row(0, json!({"v":1})), row(0, json!({"v":"1"}))];
    let error = run(&rows, grouped(count(), json!([{"field":"v"}]))).unwrap_err();
    assert_eq!(error.code(), "spec_invalid");
}

#[test]
fn cells_decide_the_type_before_the_source_field_does() {
    // The source field holds integers and floats; only the integers reach the measure.
    let rows = vec![
        row(1, json!({"v":1})),
        row(2, json!({"v":3})),
        row(3, json!({"v":2.5,"skip":true})),
    ];
    let measure = json!({"fn":"sum","field":"v","as":"s",
        "filter":{"field":"skip","op":"is_null"}});
    let result = out(&rows, aggregate(json!([measure.clone()])));
    assert_eq!(result["rows"], json!([{"s":4}]));
    assert_eq!(types(&result), schema(&[("s", "i64")]));
    for (mode, column) in [("tumbling", "s"), ("sliding", "peak")] {
        let result = out(&rows, threshold(mode, measure.clone(), json!([])));
        assert_eq!(result["rows"][0][column], 4, "{mode}");
        assert!(types(&result).contains(&(column.to_owned(), "i64".to_owned())));
    }
    // With no non-null cell the source field's type is the fallback.
    let none = json!({"fn":"min","field":"v","as":"lo",
        "filter":{"field":"v","op":"gt","value":100}});
    let result = out(&rows, aggregate(json!([none])));
    assert_eq!(result["rows"], json!([{"lo":null}]));
    assert_eq!(types(&result), schema(&[("lo", "f64")]));
}

fn distinct_groups(groups: usize, pad: usize) -> Vec<Value> {
    (0..groups)
        .map(|i| {
            let g = if pad == 0 {
                json!(i)
            } else {
                json!(format!("{i:0>pad$}"))
            };
            row(0, json!({"g":g}))
        })
        .collect()
}

/// The result rows are charged against `max_memory_mb` at a fixed estimate, so the number of
/// groups that fits in 4 MiB (4,194,304 bytes) is exact.
///
/// Per group: group state is 256 + (128 + key), plus 256 per measure; a result row is 256 plus,
/// per cell, 192 + name length + (string capacity, or 64). The key is 64 for an integer and
/// 64 + capacity for a string. Integer keys: 704 + 770 = 1474. 1000-byte keys: 1704 + 1706 = 3410.
#[test]
fn result_rows_are_charged_to_the_memory_limit_to_the_byte() {
    for (pad, fits) in [(0, 2845), (1000, 1230)] {
        let q = grouped(count(), json!([{"field":"g"}]));
        let limited = |groups| {
            let mut config = Config::default();
            config.limits.max_memory_mb = 4;
            run_config(&distinct_groups(groups, pad), q.clone(), config, NOW, None)
        };
        assert_eq!(limited(fits).unwrap().rows.len(), fits);
        assert!(
            matches!(
                limited(fits + 1),
                Err(Error::LimitExceeded {
                    limit: LimitName::MaxMemoryMb,
                    ..
                })
            ),
            "pad {pad}"
        );
    }
}

/// `LimitExceeded.value` is the effective configured ceiling, in the unit the limit is named in.
#[test]
fn memory_limit_error_reports_the_ceiling_in_megabytes() {
    let mut config = Config::default();
    config.limits.max_memory_mb = 4;
    let q = grouped(count(), json!([{"field":"g"}]));
    let error = run_config(&distinct_groups(3000, 0), q, config, NOW, None).unwrap_err();
    assert!(
        matches!(
            error,
            Error::LimitExceeded {
                limit: LimitName::MaxMemoryMb,
                value: 4
            }
        ),
        "{error:?}"
    );
}

fn configured(rows: &[Value], config: Config) -> Result<QueryResult, Error> {
    run_config(rows, aggregate(count()), config, NOW, None)
}

#[test]
fn response_size_limit_is_inclusive() {
    let rows = [row(0, json!({}))];
    let mut result = configured(&rows, Config::default()).unwrap();
    result.meta.duration_ms = 0;
    let length = serde_json::to_vec(&result).unwrap().len() as u64;
    // The limit is echoed in `effective_limits`, so its own digits are part of the size.
    let base = length
        - result
            .meta
            .effective_limits
            .max_response_bytes
            .to_string()
            .len() as u64;
    let exact = (1..=20)
        .map(|digits| base + digits)
        .find(|n| base + n.to_string().len() as u64 == *n)
        .unwrap();
    let limited = |bytes| {
        let mut config = Config::default();
        config.limits.max_response_bytes = bytes;
        configured(&rows, config)
    };
    // A slow run widens `duration_ms` by a digit, so allow a few attempts to see one under 10 ms.
    assert!((0..20).any(|_| limited(exact).is_ok()));
    assert!(matches!(
        limited(exact - 1),
        Err(Error::ResultTooLarge { value }) if value == exact - 1
    ));
}

#[test]
fn warnings_appear_only_for_what_happened() {
    let clean = [row(0, json!({}))];
    assert!(
        configured(&clean, Config::default())
            .unwrap()
            .meta
            .warnings
            .is_empty()
    );
    let mut config = Config::default();
    config.limits.max_record_bytes = 200;
    let rows = [row(0, json!({})), row(1, json!({"big":"x".repeat(300)}))];
    let meta = configured(&rows, config).unwrap().meta;
    assert_eq!(meta.warnings, ["records skipped for max_record_bytes: 1"]);
    assert_eq!(meta.skipped_lines, 1);
    assert!(
        meta.columns
            .iter()
            .any(|c| c.name == Ident::new("n").unwrap())
    );
}
