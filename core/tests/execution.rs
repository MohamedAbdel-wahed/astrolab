mod support;
use astrolab::{
    Error,
    clock::FixedClock,
    config::Config,
    error::LimitName,
    exec::{self, FirstSeenIndex},
    limits::CancellationToken,
    paths::SourceDir,
    plan::{self, Input},
    spec::{self, Ident},
    timestamp::Timestamp,
};
use serde_json::{Value, json};
use support::*;

#[test]
fn measures_null_groups_filters_order_and_exact_money() {
    let rows = vec![
        event(
            0,
            "x",
            json!("a"),
            json!({"city":"B","amount":9007199254740993_i64,"v":2}),
        ),
        event(1, "x", json!("a"), json!({"city":"B","amount":7,"v":4})),
        event(
            2,
            "x",
            Value::Null,
            json!({"city":null,"amount":null,"v":null}),
        ),
        event(3, "x", json!("b"), json!({"city":"A","amount":0,"v":9})),
    ];
    let mut q = aggregate(
        json!([{"fn":"count","as":"n"},{"fn":"sum","field":"amount","as":"sum"},{"fn":"count_distinct","field":"user_id","as":"users"},{"fn":"avg","field":"v","as":"mean"},{"fn":"min","field":"amount","as":"lo"},{"fn":"max","field":"amount","as":"hi"},{"fn":"count","as":"filtered","filter":{"field":"v","op":"gt","value":3}}]),
    );
    q["query"]["group_by"] = json!([{"field":"city"}]);
    q["query"]["order_by"] = json!([{"key":"n","dir":"desc"}]);
    let out = run(&rows, q).unwrap();
    assert_eq!(
        out["rows"],
        json!([{"city":"B","n":2,"sum":"9007199254741000","users":1,"mean":3.0,"lo":"7","hi":"9007199254740993","filtered":1},{"city":"A","n":1,"sum":"0","users":1,"mean":9.0,"lo":"0","hi":"0","filtered":1},{"city":null,"n":1,"sum":null,"users":0,"mean":null,"lo":null,"hi":null,"filtered":0}])
    );
    assert_eq!(
        out["meta"]["columns"][2],
        json!({"name":"sum","type":"money","currency":"EGP","scale":2})
    );
    let parsed: astrolab::result::QueryResult = serde_json::from_value(out).unwrap();
    assert_eq!(parsed.rows.len(), 3);
}
#[test]
fn quantile_is_convex_r7_not_nearest_rank_or_difference() {
    for (samples, q, want) in [
        (vec![-1e308, 1e308], 0.5, 0.0),
        (vec![0.3, 0.45, 0.6, 0.9, 1.4], 0.95, 1.3),
        (vec![42.0], 0.9, 42.0),
    ] {
        let rows: Vec<_> = samples
            .into_iter()
            .enumerate()
            .map(|(i, x)| event(i as i64, "x", json!("u"), json!({"v":x})))
            .collect();
        let result = run(
            &rows,
            aggregate(json!([{"fn":"quantile","field":"v","as":"q","q":q}])),
        )
        .unwrap();
        assert!((result["rows"][0]["q"].as_f64().unwrap() - want).abs() < 1e-12);
    }
}
#[test]
fn empty_measures_and_missing_field_warning() {
    let q = aggregate(
        json!([{"fn":"count","as":"n"},{"fn":"sum","field":"v","as":"s"},{"fn":"avg","field":"v","as":"a"},{"fn":"min","field":"v","as":"lo"},{"fn":"max","field":"v","as":"hi"},{"fn":"quantile","field":"v","as":"q","q":0.5},{"fn":"count_distinct","field":"v","as":"d"}]),
    );
    let out = run(&[], q).unwrap();
    assert_eq!(
        out["rows"],
        json!([{"n":0,"s":null,"a":null,"lo":null,"hi":null,"q":null,"d":0}])
    );
    assert!(
        out["meta"]["warnings"]
            .to_string()
            .contains("field v absent")
    );
}
#[test]
fn sums_overflow_and_non_numeric_values_fail_without_partial_result() {
    let q = aggregate(json!([{"fn":"sum","field":"amount","as":"s"}]));
    assert!(
        matches!(run(&[event(0,"x",json!("u"),json!({"amount":i64::MAX})),event(1,"x",json!("u"),json!({"amount":1}))],q),Err(Error::ArithmeticOverflow{field}) if field.as_str()=="amount")
    );
    for m in ["sum", "avg", "quantile"] {
        let mut measure = json!({"fn":m,"field":"v","as":"v"});
        if m == "quantile" {
            measure["q"] = json!(0.5);
        }
        assert!(matches!(
            run(
                &[event(0, "x", json!("u"), json!({"v":"1"}))],
                aggregate(json!([measure]))
            ),
            Err(Error::NumericFieldRequired { .. })
        ));
    }
    let out = run(
        &[
            event(0, "x", json!("u"), json!({"v":1e308})),
            event(1, "x", json!("u"), json!({"v":1e308})),
        ],
        aggregate(json!([{"fn":"sum","field":"v","as":"s"}])),
    );
    assert!(matches!(out, Err(Error::ArithmeticOverflow { .. })));
}
fn filtered(filter: Value) -> Value {
    let mut q = aggregate(json!([{"fn":"count","as":"n"}]));
    q["query"]["filter"] = filter;
    q
}
#[test]
fn every_predicate_domain_null_rule_and_bytewise_string() {
    let vals = [
        json!(1),
        json!(2),
        json!("1"),
        json!(true),
        Value::Null,
        json!("é"),
        json!("e\u{301}"),
        json!("abcXYZ"),
    ];
    let rows: Vec<_> = vals
        .iter()
        .enumerate()
        .map(|(i, v)| event(i as i64, "x", json!("u"), json!({"v":v})))
        .collect();
    for (filter, want) in [
        (json!({"field":"v","op":"eq","value":1}), 1),
        (json!({"field":"v","op":"ne","value":1}), 1),
        (json!({"field":"v","op":"lt","value":2}), 1),
        (json!({"field":"v","op":"lte","value":2}), 2),
        (json!({"field":"v","op":"gt","value":1}), 1),
        (json!({"field":"v","op":"gte","value":1}), 2),
        (json!({"field":"v","op":"between","low":1,"high":2}), 2),
        (json!({"field":"v","op":"in","values":[1,2,1]}), 2),
        (json!({"field":"v","op":"not_in","values":[1]}), 2),
        (json!({"field":"v","op":"is_null"}), 1),
        (json!({"field":"v","op":"is_not_null"}), 7),
        (json!({"field":"v","op":"contains","value":"XYZ"}), 1),
        (json!({"field":"v","op":"starts_with","value":"ab"}), 1),
        (json!({"field":"v","op":"ends_with","value":"YZ"}), 1),
        (json!({"field":"v","op":"eq","value":"é"}), 1),
        (json!({"field":"v","op":"eq","value":true}), 1),
        (json!({"field":"v","op":"eq","value":null}), 0),
        (json!({"not":{"field":"v","op":"eq","value":1}}), 7),
        (
            json!({"all":[{"field":"v","op":"gte","value":1},{"field":"v","op":"lt","value":2}]}),
            1,
        ),
        (
            json!({"any":[{"field":"v","op":"eq","value":true},{"field":"v","op":"eq","value":"1"}]}),
            2,
        ),
    ] {
        let out = run(&rows, filtered(filter.clone())).unwrap();
        assert_eq!(out["rows"][0]["n"], want, "{filter}");
    }
    let out = run(
        &rows,
        filtered(
            json!({"all":[{"field":"v","op":"gte","value":1},{"field":"v","op":"lt","value":2}]}),
        ),
    )
    .unwrap();
    assert!(
        out["meta"]["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w == "predicate type mismatch for field v: 5 rows")
    );
}
#[test]
fn integer_comparisons_preserve_precision_above_binary64() {
    let rows = vec![
        event(0, "x", json!("u"), json!({"amount":9007199254740993_i64})),
        event(1, "x", json!("u"), json!({"amount":9007199254740992_i64})),
    ];
    let out = run(
        &rows,
        filtered(json!({"field":"amount","op":"gt","value":9007199254740992_i64})),
    )
    .unwrap();
    assert_eq!(out["rows"][0]["n"], 1);
}
#[test]
fn time_half_open_empty_buckets_omitted_and_numeric_offsets() {
    let rows = vec![
        event(-1, "x", json!("u"), json!({})),
        event(0, "x", json!("u"), json!({})),
        event(172800, "x", json!("u"), json!({})),
    ];
    let mut q = aggregate(json!([{"fn":"count","as":"n"}]));
    q["time"]["bucket"] = json!("day");
    q["time"]["timezone"] = json!("Europe/London");
    let out = run(&rows, q).unwrap();
    assert_eq!(
        out["rows"],
        json!([{"bucket":"2026-01-01T00:00:00+00:00","n":1}])
    );
    assert_eq!(out["meta"]["rows_scanned"], 3);
}
#[test]
fn order_null_placement_tiebreak_limit_offset() {
    let rows: Vec<_> = [json!("C"), json!("A"), Value::Null, json!("B")]
        .iter()
        .enumerate()
        .map(|(i, c)| event(i as i64, "x", json!("u"), json!({"city":c})))
        .collect();
    let mut q = aggregate(json!([{"fn":"count","as":"n"}]));
    q["query"]["group_by"] = json!([{"field":"city","as":"place"}]);
    q["query"]["order_by"] = json!([{"key":"place","dir":"desc","nulls":"first"}]);
    q["query"]["offset"] = json!(1);
    q["query"]["limit"] = json!(2);
    q["limits"] = json!({"max_result_rows":2});
    assert_eq!(
        run(&rows, q).unwrap()["rows"],
        json!([{"place":"C","n":1},{"place":"B","n":1}])
    );
}
#[test]
fn each_resource_limit_errors_instead_of_returning_partial_rows() {
    for (name, limit) in [
        ("max_rows_scanned", LimitName::MaxRowsScanned),
        ("max_group_cardinality", LimitName::MaxGroupCardinality),
        ("max_result_rows", LimitName::MaxResultRows),
        ("max_distinct_states", LimitName::MaxDistinctStates),
    ] {
        let mut q = aggregate(json!([{"fn":"count_distinct","field":"user_id","as":"n"}]));
        q["query"]["group_by"] = json!([{"field":"city"}]);
        q["limits"] = json!({name:1});
        let rows = vec![
            event(0, "x", json!("u"), json!({"city":"A"})),
            event(1, "x", json!("v"), json!({"city":"B"})),
        ];
        assert!(
            matches!(run(&rows,q),Err(Error::LimitExceeded{limit:l,value:1}) if l==limit),
            "{name}"
        );
    }
    let mut c = Config::default();
    c.limits.max_memory_mb = 0;
    assert!(matches!(
        run_config(
            &[event(0, "x", json!("u"), json!({}))],
            aggregate(json!([{"fn":"count","as":"n"}])),
            c,
            "2026-01-05T00:00:00Z",
            None
        ),
        Err(Error::LimitExceeded {
            limit: LimitName::MaxMemoryMb,
            value: 0
        })
    ));
}
#[test]
fn cancellation_and_timeout_use_the_existing_timeout_contract() {
    let _serial = QUERIES.lock().unwrap_or_else(|e| e.into_inner());
    let data = Data::new(&[event(0, "x", json!("u"), json!({}))]);
    let q = spec::from_slice(
        &serde_json::to_vec(&aggregate(json!([{"fn":"count","as":"n"}]))).unwrap(),
    )
    .unwrap();
    let mut c = Config::default();
    let clock = FixedClock::parse("2026-01-05T00:00:00Z").unwrap();
    let p = plan::build_with_input(&q, &c, &clock, data.input()).unwrap();
    let token = CancellationToken::default();
    token.cancel();
    let e = exec::execute(&p, token, None).unwrap_err();
    assert_eq!(e.code(), "timeout");
    assert_eq!(serde_json::to_value(e).unwrap()["details"], json!({}));
    c.limits.timeout_ms = 0;
    let p = plan::build_with_input(&q, &c, &clock, data.input()).unwrap();
    assert!(matches!(
        exec::execute(&p, CancellationToken::default(), None),
        Err(Error::Timeout)
    ));
}
#[test]
fn projection_includes_nested_predicate_measure_and_step_fields_only() {
    let data = Data::new(&[]);
    let mut q = aggregate(
        json!([{"fn":"sum","field":"amount","as":"s","filter":{"field":"ok","op":"eq","value":true}}]),
    );
    q["query"]["filter"] = json!({"field":"billing.country","op":"eq","value":"EG"});
    q["query"]["group_by"] = json!([{"field":"city"}]);
    let q = spec::from_slice(&serde_json::to_vec(&q).unwrap()).unwrap();
    let p = plan::build_with_input(
        &q,
        &Config::default(),
        &FixedClock::from_micros(0),
        data.input(),
    )
    .unwrap();
    assert_eq!(
        p.fields.iter().map(Ident::as_str).collect::<Vec<_>>(),
        ["amount", "billing.country", "city", "ok", "ts"]
    );
}
#[test]
fn partitions_prune_effective_funnel_tail_and_bound_planning_before_rows() {
    let data = Data::new(&[]);
    for day in [
        "2025-12-31",
        "2026-01-01",
        "2026-01-02",
        "2026-01-03",
        "2026-01-04",
    ] {
        let path = data.0.join(format!("dt={day}"));
        std::fs::create_dir(&path).unwrap();
        std::fs::write(
            path.join("part.ndjson"),
            format!("{}\n", event(0, "x", json!("u"), json!({}))),
        )
        .unwrap();
    }
    let mut wire = spec(
        json!({"kind":"funnel","steps":[{"event":"x"},{"event":"y"}],"identity":"user_id","within_seconds":86400}),
    );
    let q = spec::from_slice(&serde_json::to_vec(&wire).unwrap()).unwrap();
    let input = || {
        Input::Partitioned(
            SourceDir::open_dir(Ident::new("events").unwrap(), &data.0, "dt=*").unwrap(),
        )
    };
    let clock = FixedClock::parse("2026-01-03T12:00:00Z").unwrap();
    let p = plan::build_with_input(&q, &Config::default(), &clock, input()).unwrap();
    assert_eq!(p.partitions_scanned, 3);
    assert_eq!(p.effective_window.to.to_string(), "2026-01-03T12:00:00Z");
    wire["limits"] = json!({"max_partitions_scanned":2});
    let q = spec::from_slice(&serde_json::to_vec(&wire).unwrap()).unwrap();
    assert!(matches!(
        plan::build_with_input(&q, &Config::default(), &clock, input()),
        Err(Error::LimitExceeded {
            limit: LimitName::MaxPartitionsScanned,
            value: 2
        })
    ));
}
fn funnel_spec() -> Value {
    spec(
        json!({"kind":"funnel","identity":"user_id","within_seconds":10,"steps":[{"event":"a"},{"event":"b"},{"event":"c"}]}),
    )
}
#[test]
fn funnel_inclusive_budget_latest_attempt_tail_nulls_and_groups() {
    let rows = vec![
        event(0, "a", json!("u"), json!({"city":"old"})),
        event(20, "a", json!("u"), json!({"city":"new"})),
        event(25, "b", json!("u"), json!({"city":"different"})),
        event(30, "c", json!("u"), json!({})),
        event(0, "a", Value::Null, json!({})),
    ];
    let mut q = funnel_spec();
    q["query"]["group_by"] = json!([{"field":"city"}]);
    let out = run(&rows, q).unwrap();
    assert_eq!(out["meta"]["skipped_null_identity"], 1);
    assert_eq!(out["rows"][2]["identities"], 1);
    assert_eq!(out["rows"][2]["city"], "new");
    let rows = vec![
        event(172799, "a", json!("u"), json!({})),
        event(172804, "b", json!("u"), json!({})),
        event(172809, "c", json!("u"), json!({})),
    ];
    assert_eq!(
        run(&rows, funnel_spec()).unwrap()["rows"][2]["identities"],
        1
    );
}
#[test]
fn a_funnel_does_not_start_after_the_window() {
    // The scan reads on past the window's end for later steps; a first step there is not a start.
    for (second, started) in [(172799, 1), (172800, 0)] {
        let rows = [
            event(second, "a", json!("u"), json!({})),
            event(second + 1, "b", json!("u"), json!({})),
        ];
        let out = run(&rows, funnel_spec()).unwrap();
        assert_eq!(out["rows"][0]["identities"], started, "{second}");
        assert_eq!(out["rows"][1]["identities"], started, "{second}");
    }
}
#[test]
fn funnel_ties_use_writer_then_sequence_and_events_are_consumed_once() {
    let mut a = event(0, "a", json!("u"), json!({}));
    let mut b = event(0, "b", json!("u"), json!({}));
    let mut c = event(0, "c", json!("u"), json!({}));
    a["ingest_seq"] = json!(1);
    b["ingest_seq"] = json!(2);
    c["ingest_seq"] = json!(3);
    assert_eq!(
        run(&[c, b, a], funnel_spec()).unwrap()["rows"][2]["identities"],
        1
    );
    let q = spec(
        json!({"kind":"funnel","identity":"user_id","within_seconds":1,"steps":[{"event":"x"},{"event":"x"}]}),
    );
    assert_eq!(
        run(&[event(0, "x", json!("u"), json!({}))], q).unwrap()["rows"][1]["identities"],
        0
    );
    let out = run(&[], funnel_spec()).unwrap();
    assert_eq!(out["rows"][0]["conversion_from_start"], Value::Null);
}
#[test]
fn a_grouped_funnel_that_repeats_an_event_groups_by_the_start_and_may_have_no_group() {
    let mut q = spec(
        json!({"kind":"funnel","identity":"user_id","within_seconds":10,"steps":[{"event":"x"},{"event":"x"}]}),
    );
    q["query"]["group_by"] = json!([{"field":"city"}]);
    // Each event matches both steps.
    let rows = [
        event(0, "x", json!("u"), json!({"city":"A"})),
        event(1, "x", json!("u"), json!({"city":"B"})),
    ];
    let out = run(&rows, q.clone()).unwrap();
    assert_eq!(out["rows"][1]["city"], "A");
    assert_eq!(out["rows"][1]["identities"], 1);
    assert_eq!(out["rows"].as_array().unwrap().len(), 2);
    // With dimensions and no start there is no group, so no row.
    assert_eq!(run(&[], q).unwrap()["rows"], json!([]));
}
#[test]
fn a_grouped_funnel_is_refused_past_the_group_limit_and_allowed_at_it() {
    let rows = [
        event(0, "a", json!("u"), json!({"city":"A"})),
        event(1, "a", json!("v"), json!({"city":"B"})),
    ];
    let mut q = funnel_spec();
    q["query"]["group_by"] = json!([{"field":"city"}]);
    q["limits"] = json!({"max_group_cardinality":2});
    assert!(run(&rows, q.clone()).is_ok());
    q["limits"] = json!({"max_group_cardinality":1});
    assert!(matches!(
        run(&rows, q),
        Err(Error::LimitExceeded {
            limit: LimitName::MaxGroupCardinality,
            value: 1
        })
    ));
}
#[test]
fn of_two_starts_at_the_same_moment_the_first_in_event_order_gives_the_group() {
    // A later start replaces an earlier one; an equally late one does not.
    let mut rows = [
        event(0, "a", json!("u"), json!({"city":"first"})),
        event(0, "a", json!("u"), json!({"city":"second"})),
        event(1, "b", json!("u"), json!({})),
    ];
    rows[1]["ingest_seq"] = json!(2);
    rows[2]["ingest_seq"] = json!(3);
    let mut q = funnel_spec();
    q["query"]["group_by"] = json!([{"field":"city"}]);
    let out = run(&rows, q).unwrap();
    assert_eq!(out["rows"][1]["city"], "first");
    assert_eq!(out["rows"][1]["identities"], 1);
}
#[test]
fn funnel_step_filters_count_a_mismatched_row_once() {
    let rows = [
        event(0, "a", json!("u"), json!({})),
        event(1, "b", json!("u"), json!({"v":"text"})),
    ];
    let q = spec(
        json!({"kind":"funnel","identity":"user_id","within_seconds":10,"steps":[{"event":"a"},{"event":"b","filter":{"field":"v","op":"gt","value":0}}]}),
    );
    let out = run(&rows, q).unwrap();
    assert_eq!(out["rows"][1]["identities"], 0);
    assert_eq!(
        out["meta"]["warnings"],
        json!(["predicate type mismatch for field v: 1 rows"])
    );
}
#[test]
fn a_funnel_holds_no_copy_of_its_events() {
    // About 3 MB of cities and 20 bytes that matter of each event.
    let city = "c".repeat(1024);
    let rows: Vec<_> = (0..3000)
        .map(|i| {
            let user = json!(format!("u{}", i % 100));
            event(i, "a", user, json!({"city":city}))
        })
        .collect();
    let mut q = funnel_spec();
    q["query"]["group_by"] = json!([{"field":"city"}]);
    let mut c = Config::default();
    c.limits.max_memory_mb = 2;
    let out = serde_json::to_value(run_config(&rows, q, c, "2026-01-05T00:00:00Z", None).unwrap())
        .unwrap();
    assert_eq!(out["rows"][0]["identities"], 100);
}

/// (second, event, identity, writer, v)
type FunnelEvent = (i64, usize, usize, usize, i64);
const FUNNEL_WITHIN: i64 = 10;

/// The funnel by its definition: every start is followed on its own, always to the nearest next
/// step, and the deepest one counts, the latest of those equally deep.
fn funnel_reference(events: &[FunnelEvent]) -> std::collections::BTreeMap<String, [i64; 3]> {
    let mut groups = std::collections::BTreeMap::new();
    for user in 0..4 {
        let mut own: Vec<_> = events
            .iter()
            .enumerate()
            .filter(|(_, e)| e.2 == user)
            .map(|(seq, e)| (e.0, e.3, seq, e.1, e.4))
            .collect();
        own.sort_unstable();
        // Step 2 has a filter; the others take every event of their name.
        let is = |i: usize, step: usize| own[i].3 == step && (step != 1 || own[i].4 > 0);
        let mut best: Option<(usize, i64)> = None;
        for start in (0..own.len()).filter(|&i| is(i, 0)) {
            let (mut at, mut depth) = (start, 0);
            while depth < 2 {
                let after = (at + 1..own.len()).find(|&i| is(i, depth + 1));
                match after {
                    Some(i) if own[i].0 - own[start].0 <= FUNNEL_WITHIN => at = i,
                    _ => break,
                }
                depth += 1;
            }
            best = best.max(Some((depth, own[start].0)));
        }
        if let Some((depth, second)) = best {
            let counts = groups.entry(funnel_city(second)).or_insert([0; 3]);
            for n in &mut counts[..=depth] {
                *n += 1;
            }
        }
    }
    groups
}
/// By the second, so that starts at the same moment are in the same group.
fn funnel_city(second: i64) -> String {
    format!("c{}", second % 3)
}
proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig {
        cases: 400, failure_persistence: None, ..Default::default()
    })]
    #[test]
    fn a_funnel_counts_what_its_definition_says(
        events in proptest::collection::vec((0i64..30, 0usize..3, 0usize..4, 0usize..2, 0i64..3), 0..60)
    ) {
        // An identity need not be a string.
        let users = [json!("u"), json!("v"), json!(7), json!(true)];
        let rows: Vec<_> = events
            .iter()
            .enumerate()
            .map(|(seq, &(second, name, user, writer, v))| {
                let mut row = event(
                    second,
                    ["a", "b", "c"][name],
                    json!("u"),
                    json!({"account":users[user],"city":funnel_city(second),"v":v}),
                );
                // The first writer to be read is not the first by name.
                row["writer_id"] = json!(["w1", "w2"][writer]);
                row["ingest_seq"] = json!(seq);
                row
            })
            .collect();
        let mut q = funnel_spec();
        q["query"]["group_by"] = json!([{"field":"city"}]);
        q["query"]["steps"][1]["filter"] = json!({"field":"v","op":"gt","value":0});
        q["query"]["identity"] = json!("account");
        let out = run(&rows, q).unwrap();
        let mut seen = std::collections::BTreeMap::new();
        for row in out["rows"].as_array().unwrap() {
            let city = row["city"].as_str().unwrap().to_owned();
            let step = row["step"].as_u64().unwrap() as usize - 1;
            seen.entry(city).or_insert([0; 3])[step] = row["identities"].as_i64().unwrap();
        }
        proptest::prop_assert_eq!(seen, funnel_reference(&events));
    }
}
fn threshold_spec(mode: &str, measure: Value, op: &str, value: i64) -> Value {
    spec(
        json!({"kind":"threshold","measure":measure,"window_seconds":10,"window_mode":mode,"op":op,"value":value,"group_by":[{"field":"city"}]}),
    )
}
#[test]
fn sliding_strict_left_boundary_first_breach_peak_and_tumbling_epoch_alignment() {
    let rows = vec![
        event(9, "x", json!("u"), json!({"city":"A"})),
        event(10, "x", json!("u"), json!({"city":"A"})),
        event(19, "x", json!("u"), json!({"city":"A"})),
        event(20, "x", json!("u"), json!({"city":"A"})),
    ];
    let q = threshold_spec("sliding", json!({"fn":"count","as":"n"}), "gte", 2);
    let out = run(&rows, q).unwrap();
    assert_eq!(out["rows"][0]["peak"], 2);
    assert_eq!(out["rows"][0]["first_breach_at"], "2026-01-01T00:00:10Z");
    assert_eq!(out["rows"][0]["peak_window_start"], "2026-01-01T00:00:00Z");
    // Windows are aligned to the epoch, not to `time.from`: with from = 00:00:03 an aligned-to-from
    // scheme would see {9,10} and {19,20} (two breaches); epoch alignment sees [0,10)=1, [10,20)=2
    // and [20,30)=1, so exactly one breaching window.
    let mut q = threshold_spec("tumbling", json!({"fn":"count","as":"n"}), "gte", 2);
    q["time"]["from"] = json!("2026-01-01T00:00:03Z");
    assert_eq!(
        run(&rows, q).unwrap()["rows"],
        json!([{"window_start":"2026-01-01T00:00:10Z","window_end":"2026-01-01T00:00:20Z","city":"A","n":2,"breached":true}])
    );
}
#[test]
fn threshold_all_operators_minimum_peak_and_filtered_money_retractions() {
    let rows: Vec<_> = [10, -3, 20, -40]
        .iter()
        .enumerate()
        .map(|(i, v)| {
            event(
                (i * 6) as i64,
                "x",
                json!("u"),
                json!({"city":"A","amount":v}),
            )
        })
        .collect();
    for (op, v, peak) in [
        // Events at t=0,6,12,18 with window (t-10, t]: sums 10, 7, 17 (6 and 12), -20 (12 and 18).
        ("gte", 10, "17"),
        ("gt", 10, "17"),
        ("lte", 0, "-20"),
        ("lt", 0, "-20"),
    ] {
        let out = run(
            &rows,
            threshold_spec(
                "sliding",
                json!({"fn":"sum","field":"amount","as":"s"}),
                op,
                v,
            ),
        )
        .unwrap();
        assert_eq!(out["rows"][0]["peak"], peak, "{op}");
    }
    let q = threshold_spec(
        "sliding",
        json!({"fn":"count","as":"n","filter":{"field":"amount","op":"gt","value":0}}),
        "gte",
        2,
    );
    assert!(
        run(&rows, q).unwrap()["rows"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}
struct Index(Vec<(String, i64)>);
impl FirstSeenIndex for Index {
    fn first_seen(&self, _: &Ident, _: &Ident, id: &Value) -> Option<Timestamp> {
        self.0
            .iter()
            .find(|(s, _)| Some(s.as_str()) == id.as_str())
            .map(|(_, t)| Timestamp::from_micros(*t).unwrap())
    }
}
#[test]
fn retention_first_ever_calendar_days_and_per_offset_censoring() {
    let rows = vec![
        event(3600, "signup", json!("new"), json!({})),
        event(7200, "signup", json!("old"), json!({})),
        event(90000, "return", json!("new"), json!({})),
        event(100, "signup", Value::Null, json!({})),
    ];
    let index = Index(vec![
        ("new".into(), 1_767_229_200_000_000),
        ("old".into(), 1_767_139_200_000_000),
    ]);
    let q = spec(
        json!({"kind":"retention","cohort_event":"signup","return_event":"return","identity":"user_id","cohort_bucket":"day","offsets":[2,0,1]}),
    );
    let result = run_config(
        &rows,
        q.clone(),
        Config::default(),
        "2026-01-03T12:00:00Z",
        Some(&index),
    )
    .unwrap();
    let out = serde_json::to_value(result).unwrap();
    assert_eq!(
        out["rows"],
        json!([{"cohort":"2026-01-01T00:00:00Z","offset":0,"cohort_size":1,"returned":0,"rate":0.0,"censored":false},{"cohort":"2026-01-01T00:00:00Z","offset":1,"cohort_size":1,"returned":1,"rate":1.0,"censored":false},{"cohort":"2026-01-01T00:00:00Z","offset":2,"cohort_size":0,"returned":0,"rate":null,"censored":true}])
    );
    assert_eq!(out["meta"]["skipped_null_identity"], 1);
    assert!(matches!(run(&rows, q), Err(Error::FirstSeenUnavailable)));
}

#[test]
fn configured_jsonl_map_and_queryable_fields_are_honoured() {
    let data = Data::text(
        "{\"time\":\"2026-01-01T00:00:00Z\",\"severity\":\"ERROR\",\"logger\":\"app\",\"msg\":\"oops\",\"context\":{\"n\":7}}\ninvalid\n",
    );
    let mut wire = aggregate(json!([{"fn":"sum","field":"context.n","as":"s"}]));
    wire["source"] = json!({"kind":"logs","name":"app_log_json"});
    wire["query"]["group_by"] = json!([{"field":"level"}]);
    let q = spec::from_slice(&serde_json::to_vec(&wire).unwrap()).unwrap();
    let mut config = Config::default();
    let clock = FixedClock::parse("2026-01-05T00:00:00Z").unwrap();
    let p = plan::build_with_input(&q, &config, &clock, data.input()).unwrap();
    let out = serde_json::to_value(exec::execute(&p, CancellationToken::default(), None).unwrap())
        .unwrap();
    assert_eq!(out["rows"], json!([{"level":"ERROR","s":7}]));
    assert_eq!(out["meta"]["rows_scanned"], 1);
    assert_eq!(out["meta"]["skipped_lines"], 1);
    if let astrolab::config::SourceConfig::Logs { queryable, .. } = config
        .sources
        .get_mut(&Ident::new("app_log_json").unwrap())
        .unwrap()
    {
        *queryable = vec![Ident::new("ts").unwrap(), Ident::new("level").unwrap()];
    }
    assert!(
        matches!(plan::build_with_input(&q, &config, &clock, data.input()), Err(Error::FieldNotAllowed { field }) if field.as_str() == "context.n")
    );
}

#[test]
fn invalid_money_policies_preserve_line_accounting_and_warn() {
    let rows = [
        event(0, "x", json!("u"), json!({"amount":1.25})),
        event(1, "x", json!("u"), json!({"amount":7})),
    ];
    let wire = aggregate(json!([{"fn":"count","as":"n"},{"fn":"sum","field":"amount","as":"s"}]));
    assert!(matches!(
        run(&rows, wire.clone()),
        Err(Error::MoneyMustBeMinorUnits { .. })
    ));
    for (policy, scanned, skipped, count, warning) in [
        (
            astrolab::config::OnInvalidMoney::SkipRecord,
            1,
            1,
            1,
            "records skipped for invalid money: 1",
        ),
        (
            astrolab::config::OnInvalidMoney::Null,
            2,
            0,
            2,
            "invalid money values nulled: 1",
        ),
    ] {
        let mut config = Config::default();
        if let astrolab::config::SourceConfig::Events {
            on_invalid_money, ..
        } = config
            .sources
            .get_mut(&Ident::new("events").unwrap())
            .unwrap()
        {
            *on_invalid_money = policy;
        }
        let out = serde_json::to_value(
            run_config(&rows, wire.clone(), config, "2026-01-05T00:00:00Z", None).unwrap(),
        )
        .unwrap();
        assert_eq!(out["rows"], json!([{"n":count,"s":"7"}]));
        assert_eq!(out["meta"]["rows_scanned"], scanned);
        assert_eq!(out["meta"]["skipped_lines"], skipped);
        assert!(
            out["meta"]["warnings"]
                .as_array()
                .unwrap()
                .contains(&json!(warning))
        );
    }
}

#[test]
fn retention_spring_forward_day_matures_at_local_midnight_and_week_start_applies() {
    let rows = [
        json!({"ts":"2026-03-08T05:30:00Z","event":"signup","user_id":"new"}),
        json!({"ts":"2026-03-09T03:59:59Z","event":"return","user_id":"new"}),
        json!({"ts":"2026-03-09T04:00:00Z","event":"return","user_id":"new"}),
    ];
    let first = Timestamp::parse("2026-03-08T05:30:00Z").unwrap().micros();
    let index = Index(vec![("new".into(), first)]);
    for (week_start, label) in [
        ("sunday", "2026-03-08T00:00:00-05:00"),
        ("monday", "2026-03-02T00:00:00-05:00"),
    ] {
        let mut wire = spec(
            json!({"kind":"retention","identity":"user_id","cohort_event":"signup","return_event":"return","cohort_bucket":"week","offsets":[1,0]}),
        );
        wire["time"] = json!({"from":"2026-03-08T00:00:00Z","to":"2026-03-10T00:00:00Z","timezone":"America/New_York","week_start":week_start});
        let out = serde_json::to_value(
            run_config(
                &rows,
                wire,
                Config::default(),
                "2026-03-09T04:00:00Z",
                Some(&index),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            out["rows"],
            json!([
                {"cohort":label,"offset":0,"cohort_size":1,"returned":1,"rate":1.0,"censored":false},
                {"cohort":label,"offset":1,"cohort_size":0,"returned":0,"rate":null,"censored":true}
            ])
        );
    }
}

#[cfg(unix)]
#[test]
fn partition_children_refuse_symlinks_and_invalid_names() {
    use std::os::unix::fs::symlink;
    let data = Data::new(&[]);
    std::fs::create_dir(data.0.join("real")).unwrap();
    symlink("real", data.0.join("link")).unwrap();
    let root = SourceDir::open_dir(Ident::new("events").unwrap(), &data.0, "*").unwrap();
    assert!(root.child("real", "*").is_ok());
    for name in ["link", "../real", "/real", "events.ndjson"] {
        assert!(
            matches!(root.child(name, "*"), Err(Error::PathRefused { .. })),
            "{name}"
        );
    }
}

#[test]
fn mismatch_warnings_count_a_row_once_across_query_and_measure_scopes() {
    let rows = [
        event(-1, "x", json!("u"), json!({"v": "outside"})),
        event(0, "x", json!("u"), json!({"v": "inside"})),
    ];
    let mut wire =
        aggregate(json!([{"fn":"count","as":"n","filter":{"field":"v","op":"gt","value":0}}]));
    wire["query"]["filter"] =
        json!({"any":[{"field":"v","op":"eq","value":0},{"field":"event","op":"eq","value":"x"}]});
    let out = run(&rows, wire).unwrap();
    assert_eq!(out["rows"], json!([{"n":0}]));
    assert_eq!(out["meta"]["rows_scanned"], 2);
    assert_eq!(
        out["meta"]["warnings"],
        json!(["predicate type mismatch for field v: 1 rows"])
    );
}

#[test]
fn configured_event_layout_and_alternate_time_partition_planning() {
    let data = Data::new(&[]);
    let raw = data.0.join("events/raw");
    for day in ["2025-12-31", "2026-01-01", "2026-01-02"] {
        std::fs::create_dir_all(raw.join(format!("dt={day}"))).unwrap();
    }
    let mut row = event(
        0,
        "x",
        json!("u"),
        json!({"sent_at":"2026-01-02T12:00:00Z"}),
    );
    row["ts"] = json!("2025-12-31T12:00:00Z");
    std::fs::write(raw.join("dt=2025-12-31/part.ndjson"), format!("{row}\n")).unwrap();
    let mut c = Config::default();
    c.storage.root = data.0.to_str().unwrap().into();
    let clock = FixedClock::parse("2026-01-05T00:00:00Z").unwrap();
    let mut wire = aggregate(json!([{"fn":"count","as":"n"}]));
    let query = |wire: &Value| spec::from_slice(&serde_json::to_vec(wire).unwrap()).unwrap();
    let p = plan::build(&query(&wire), &c, &clock).unwrap();
    assert_eq!(p.partitions_scanned, 2);
    assert_eq!(
        exec::execute(&p, CancellationToken::default(), None)
            .unwrap()
            .meta
            .rows_scanned,
        0
    );
    wire["time"]["field"] = json!("sent_at");
    let p = plan::build(&query(&wire), &c, &clock).unwrap();
    assert_eq!(p.partitions_scanned, 3);
    let out = serde_json::to_value(exec::execute(&p, CancellationToken::default(), None).unwrap())
        .unwrap();
    assert_eq!(out["rows"], json!([{"n":1}]));
    wire["limits"] = json!({"max_partitions_scanned":2});
    assert!(matches!(
        plan::build(&query(&wire), &c, &clock),
        Err(Error::LimitExceeded {
            limit: LimitName::MaxPartitionsScanned,
            value: 2
        })
    ));
    wire["source"] = json!({"kind":"events","name":"unknown"});
    assert!(matches!(
        plan::build(&query(&wire), &c, &clock),
        Err(Error::SourceUnknown { .. })
    ));
    wire["source"] = json!({"kind":"events","name":"nginx"});
    assert!(matches!(
        plan::build(&query(&wire), &c, &clock),
        Err(Error::SourceUnknown { .. })
    ));
}

#[test]
fn configured_nginx_log_format_is_used_by_the_query_plan() {
    let data = Data::text("[01/Jan/2026:00:00:00 +0000] \"GET /health HTTP/1.1\" 201 0.75\n");
    let mut config = Config::default();
    if let astrolab::config::SourceConfig::Logs { log_format, .. } = config
        .sources
        .get_mut(&Ident::new("nginx").unwrap())
        .unwrap()
    {
        *log_format = Some("[$time_local] \"$request\" $status $request_time".into());
    }
    let mut wire = aggregate(json!([{"fn":"sum","field":"request_time","as":"latency"}]));
    wire["source"] = json!({"kind":"logs","name":"nginx"});
    let q = spec::from_slice(&serde_json::to_vec(&wire).unwrap()).unwrap();
    let p = plan::build_with_input(
        &q,
        &config,
        &FixedClock::parse("2026-01-05T00:00:00Z").unwrap(),
        data.input(),
    )
    .unwrap();
    let out = serde_json::to_value(exec::execute(&p, CancellationToken::default(), None).unwrap())
        .unwrap();
    assert_eq!(out["rows"], json!([{"latency":0.75}]));
    assert_eq!(out["meta"]["skipped_lines"], 0);
}

#[test]
fn exact_row_group_and_partition_limits_allow_the_boundary() {
    let rows = [event(0, "x", json!("u"), json!({"g":"a"}))];
    let mut q = aggregate(json!([{"fn":"count_distinct","field":"g","as":"n"}]));
    q["query"]["group_by"] = json!([{"field":"g"}]);
    q["limits"] = json!({"max_rows_scanned":1,"max_group_cardinality":1,"max_result_rows":1,"max_distinct_states":1,"max_partitions_scanned":1});
    assert_eq!(run(&rows, q).unwrap()["rows"], json!([{"g":"a","n":1}]));
    let mut c = Config::default();
    c.limits.max_concurrent_queries = 0;
    assert!(matches!(
        run_config(
            &rows,
            aggregate(json!([{"fn":"count","as":"n"}])),
            c,
            "2026-01-05T00:00:00Z",
            None
        ),
        Err(Error::TooBusy)
    ));
}

#[test]
fn streaming_batches_release_memory_instead_of_accumulating_input() {
    let rows: Vec<_> = (0..3000)
        .map(|i| event(i, "x", json!("u"), json!({"v":"a".repeat(1024)})))
        .collect();
    let q = aggregate(json!([{"fn":"min","field":"v","as":"v"}]));
    let mut c = Config::default();
    c.limits.max_memory_mb = 2;
    let out = serde_json::to_value(run_config(&rows, q, c, "2026-01-05T00:00:00Z", None).unwrap())
        .unwrap();
    assert_eq!(out["rows"], json!([{"v":"a".repeat(1024)}]));
}

#[test]
fn numeric_unions_and_empty_thresholds_have_consistent_column_types() {
    let rows = [
        event(0, "x", json!("u"), json!({"v":1})),
        event(1, "x", json!("u"), json!({"v":2.5})),
    ];
    let mut q = aggregate(json!([{"fn":"count","as":"n"}]));
    q["query"]["group_by"] = json!([{"field":"v"}]);
    let out = run(&rows, q).unwrap();
    assert_eq!(out["rows"], json!([{"v":1.0,"n":1},{"v":2.5,"n":1}]));
    assert_eq!(out["meta"]["columns"][0], json!({"name":"v","type":"f64"}));
    let q = spec(
        json!({"kind":"threshold","measure":{"fn":"sum","field":"v","as":"n"},"window_seconds":10,"window_mode":"sliding","op":"gt","value":100}),
    );
    let out = run(&rows, q).unwrap();
    assert_eq!(out["rows"], json!([]));
    assert!(
        out["meta"]["columns"]
            .as_array()
            .unwrap()
            .contains(&json!({"name":"peak","type":"f64"}))
    );
    let bools = [
        event(0, "x", json!("u"), json!({"v":true})),
        event(1, "x", json!("u"), json!({"v":false})),
    ];
    let mut q = aggregate(json!([{"fn":"count","as":"n"}]));
    q["query"]["group_by"] = json!([{"field":"v"}]);
    assert_eq!(
        run(&bools, q).unwrap()["rows"],
        json!([{"v":false,"n":1},{"v":true,"n":1}])
    );
}

#[test]
fn fractional_money_measures_and_ordinary_integer_overflow() {
    let rows = [
        event(0, "x", json!("u"), json!({"amount":2})),
        event(1, "x", json!("u"), json!({"amount":3})),
    ];
    let out = run(&rows, aggregate(json!([{"fn":"avg","field":"amount","as":"mean"},{"fn":"quantile","field":"amount","as":"p","q":0.25}]))).unwrap();
    assert_eq!(out["rows"], json!([{"mean":2.5,"p":2.25}]));
    assert_eq!(
        out["meta"]["columns"],
        json!([{"name":"mean","type":"f64"},{"name":"p","type":"f64"}])
    );
    assert!(
        matches!(run(&[event(0,"x",json!("u"),json!({"v":i64::MAX})),event(1,"x",json!("u"),json!({"v":1}))], aggregate(json!([{"fn":"sum","field":"v","as":"s"}]))), Err(Error::ArithmeticOverflow { field }) if field.as_str() == "v")
    );
    let out = run(
        &[
            event(0, "x", json!("u"), json!({"v":1e308})),
            event(1, "x", json!("u"), json!({"v":1e308})),
        ],
        aggregate(json!([{"fn":"avg","field":"v","as":"a"}])),
    )
    .unwrap();
    assert_eq!(out["rows"][0]["a"].as_f64(), Some(1e308));
}

#[test]
fn numeric_comparison_handles_signed_zero_fractional_and_i64_edges() {
    let rows = [
        event(0, "x", json!("u"), json!({"v":-0.0})),
        event(1, "x", json!("u"), json!({"v":0.0})),
        event(2, "x", json!("u"), json!({"v":0})),
    ];
    assert_eq!(
        run(
            &rows,
            aggregate(json!([{"fn":"count_distinct","field":"v","as":"n"}]))
        )
        .unwrap()["rows"],
        json!([{"n":1}])
    );
    for value in [json!(0.0), json!(-0.0)] {
        assert_eq!(
            run(
                &rows,
                filtered(json!({"field":"v","op":"eq","value":value}))
            )
            .unwrap()["rows"][0]["n"],
            3
        );
    }
    for (value, op, operand, expected) in [
        (json!(1), "lt", json!(1.5), 1),
        (json!(-1), "gt", json!(-1.5), 1),
        (json!(i64::MAX), "lt", json!(9_223_372_036_854_775_808.0), 1),
        (
            json!(i64::MIN),
            "eq",
            json!(-9_223_372_036_854_775_808.0),
            1,
        ),
        (
            json!(i64::MIN),
            "gt",
            json!(-9_223_372_036_854_778_000.0),
            1,
        ),
    ] {
        let rows = [event(0, "x", json!("u"), json!({"v":value}))];
        assert_eq!(
            run(
                &rows,
                filtered(json!({"field":"v","op":op,"value":operand}))
            )
            .unwrap()["rows"][0]["n"],
            expected
        );
    }
}

#[test]
fn replacing_min_and_max_reserves_only_the_live_value() {
    for (kind, last) in [("min", 0), ("max", 2999)] {
        let rows: Vec<_> = (0..3000).map(|i| event(i,"x",json!("u"),json!({"v":format!("{:04}{}", if kind == "min" {2999-i} else {i}, "a".repeat(1024))}))).collect();
        let mut c = Config::default();
        c.limits.max_memory_mb = 2;
        let out = serde_json::to_value(
            run_config(
                &rows,
                aggregate(json!([{"fn":kind,"field":"v","as":"v"}])),
                c,
                "2026-01-05T00:00:00Z",
                None,
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            out["rows"],
            json!([{"v":format!("{last:04}{}","a".repeat(1024))}])
        );
    }
}

/// The values of one column of the result, in row order.
fn column(out: &Value, name: &str) -> Vec<Value> {
    out["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row[name].clone())
        .collect()
}

#[test]
fn rows_are_ordered_by_each_dimension_by_value_and_nulls_by_the_next() {
    // Text is ordered by its bytes and numbers by their value, not by how either is printed.
    for values in [
        vec![json!("a"), json!("a!"), Value::Null],
        vec![json!(9.5), json!(10.5), Value::Null],
    ] {
        let rows: Vec<_> = values
            .iter()
            .rev()
            .enumerate()
            .map(|(i, v)| event(i as i64, "x", json!("u"), json!({"v":v})))
            .collect();
        let mut q = aggregate(json!([{"fn":"count","as":"n"}]));
        q["query"]["group_by"] = json!([{"field":"v"}]);
        assert_eq!(column(&run(&rows, q).unwrap(), "v"), values);
    }
    // Grouped by day too, the groups are first made in the order of the days. Where the order
    // asked for ties, the second dimension puts them in order.
    let rows = [
        event(0, "x", json!("u"), json!({"first":null,"second":2})),
        event(86_400, "x", json!("u"), json!({"first":null,"second":1})),
    ];
    let mut q = aggregate(json!([{"fn":"count","as":"n"}]));
    q["query"]["group_by"] = json!([{"field":"first"},{"field":"second"}]);
    q["query"]["order_by"] = json!([{"key":"n","dir":"asc"}]);
    q["time"]["bucket"] = json!("day");
    assert_eq!(
        column(&run(&rows, q).unwrap(), "second"),
        [json!(1), json!(2)]
    );
}

/// A funnel's rows come in the order its groups are kept in: nothing sorts them again.
#[test]
fn funnel_groups_are_ordered_by_value_with_null_last() {
    for values in [
        vec![json!("a"), json!("a!"), Value::Null],
        vec![json!(false), json!(true), Value::Null],
    ] {
        let rows: Vec<_> = values
            .iter()
            .rev()
            .enumerate()
            .map(|(i, v)| event(i as i64, "a", json!(format!("u{i}")), json!({"v":v})))
            .collect();
        let mut q = funnel_spec();
        q["query"]["group_by"] = json!([{"field":"v"}]);
        let out = run(&rows, q).unwrap();
        assert_eq!(column(&out, "v")[..3], values[..]);
    }
}

/// The count of microseconds grows a digit on 2001-09-09.
#[test]
fn buckets_are_ordered_as_instants() {
    let rows: Vec<_> = ["2001-09-10T00:00:00Z", "2001-09-08T00:00:00Z"]
        .iter()
        .enumerate()
        .map(|(i, ts)| json!({"ts":ts,"event":"x","user_id":"u","ingest_seq":i}))
        .collect();
    let mut q = aggregate(json!([{"fn":"count","as":"n"}]));
    q["time"] = json!({"from":"2001-09-01T00:00:00Z","to":"2001-09-20T00:00:00Z","bucket":"day"});
    assert_eq!(
        column(&run(&rows, q).unwrap(), "bucket"),
        [json!("2001-09-08T00:00:00Z"), json!("2001-09-10T00:00:00Z")]
    );
}

/// With no index, no store to search and nothing that matches, there is still no answer.
#[test]
fn a_retention_without_history_or_index_is_unavailable_even_with_no_events() {
    let q = spec(
        json!({"kind":"retention","cohort_event":"signup","identity":"user_id","cohort_bucket":"day","offsets":[0]}),
    );
    assert!(matches!(run(&[], q), Err(Error::FirstSeenUnavailable)));
}
