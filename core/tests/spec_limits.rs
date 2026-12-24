//! The bounds the spec parser applies, at the limit and one past it, the optional members it
//! must keep, and the corners of the wire profile.
use astrolab::{
    Error,
    error::SpecIssue,
    spec::{
        Measure, Output, Query, Source, Spec, from_slice,
        profile::{self, check_number},
    },
};
use serde_json::{Value, json};

/// A fresh document of one kind.
type Base = fn() -> Value;

fn doc(query: Value) -> Value {
    json!({
        "spec_version": "1.0",
        "source": {"kind": "events"},
        "time": {"from": "2026-11-04T00:00:00Z", "to": "2026-12-04T00:00:00Z"},
        "query": query,
    })
}

fn aggregate() -> Value {
    doc(json!({"kind": "aggregate", "select": [{"as": "n", "fn": "count"}]}))
}

fn funnel() -> Value {
    doc(
        json!({"kind": "funnel", "identity": "user_id", "within_seconds": 60,
        "steps": [{"event": "a"}, {"event": "b"}]}),
    )
}

fn retention() -> Value {
    doc(
        json!({"kind": "retention", "cohort_event": "a", "identity": "user_id",
        "cohort_bucket": "week", "offsets": [1]}),
    )
}

fn threshold() -> Value {
    doc(
        json!({"kind": "threshold", "measure": {"as": "n", "fn": "count"},
        "window_seconds": 60, "op": "gte", "value": 1}),
    )
}

fn with(mut doc: Value, parent: &str, key: &str, value: Value) -> Value {
    doc.pointer_mut(parent).unwrap()[key] = value;
    doc
}

fn parse(doc: &Value) -> Result<Spec, Error> {
    from_slice(&serde_json::to_vec(doc).unwrap())
}

fn accepted(doc: &Value) -> Spec {
    parse(doc).unwrap_or_else(|error| panic!("{error}: {doc}"))
}

#[track_caller]
fn refused(doc: &Value, issue: SpecIssue) {
    match parse(doc) {
        Err(Error::SpecInvalid { issue: found }) => assert_eq!(found, issue, "{doc}"),
        other => panic!("expected {issue:?}, got {other:?}: {doc}"),
    }
}

/// `count` different members, each built from its position.
fn many(count: usize, item: impl Fn(usize) -> Value) -> Value {
    Value::Array((0..count).map(item).collect())
}

fn name(i: usize) -> Value {
    json!(format!("e{i}"))
}

fn dimension(i: usize) -> Value {
    json!({"field": format!("f{i}")})
}

fn measure(i: usize) -> Value {
    json!({"as": format!("m{i}"), "fn": "count"})
}

#[test]
fn each_list_takes_its_minimum_and_maximum_and_nothing_outside() {
    type Item = fn(usize) -> Value;
    let step: Item = |i| json!({"event": format!("e{i}")});
    let lists: [(Base, &str, Item, usize, usize); 8] = [
        (aggregate, "events", name, 1, 64),
        (aggregate, "select", measure, 1, 16),
        (aggregate, "group_by", dimension, 0, 8),
        (funnel, "steps", step, 2, 10),
        (funnel, "group_by", dimension, 0, 4),
        (retention, "offsets", |i| json!(i), 1, 24),
        (threshold, "events", name, 1, 64),
        (threshold, "group_by", dimension, 0, 4),
    ];
    for (base, key, item, minimum, maximum) in lists {
        for count in [minimum, maximum] {
            accepted(&with(base(), "/query", key, many(count, item)));
        }
        refused(
            &with(base(), "/query", key, many(maximum + 1, item)),
            SpecIssue::Shape,
        );
        if minimum > 0 {
            refused(
                &with(base(), "/query", key, many(minimum - 1, item)),
                SpecIssue::Shape,
            );
        }
    }
}

#[test]
fn an_order_by_takes_four_keys_and_not_five() {
    for base in [aggregate(), threshold()] {
        let base = with(base, "/query", "group_by", many(3, dimension));
        let keys = ["n", "f0", "f1", "f2", "f0"];
        let order = |count: usize| many(count, |i| json!({"key": keys[i]}));
        accepted(&with(base.clone(), "/query", "order_by", order(4)));
        refused(
            &with(base, "/query", "order_by", order(5)),
            SpecIssue::Shape,
        );
    }
}

#[test]
fn a_list_of_events_names_each_once() {
    for base in [aggregate, threshold] {
        refused(
            &with(base(), "/query", "events", json!(["a", "a"])),
            SpecIssue::Shape,
        );
    }
}

#[test]
fn each_number_takes_its_limits_and_nothing_outside() {
    let numbers: [(Base, &str, u64, u64); 2] = [
        (threshold, "limit", 1, 1_000_000),
        (retention, "offsets", 0, 365),
    ];
    for (base, key, minimum, maximum) in numbers {
        let value = |n: u64| {
            if key == "offsets" {
                json!([n])
            } else {
                json!(n)
            }
        };
        for n in [minimum, maximum] {
            accepted(&with(base(), "/query", key, value(n)));
        }
        refused(
            &with(base(), "/query", key, value(maximum + 1)),
            SpecIssue::Shape,
        );
        if minimum > 0 {
            refused(
                &with(base(), "/query", key, value(minimum - 1)),
                SpecIssue::Shape,
            );
        }
    }
}

#[test]
fn optional_members_are_kept_as_written() {
    let doc = with(retention(), "/query", "return_event", json!("came_back"));
    let Query::Retention(query) = accepted(&doc).query else {
        panic!("retention");
    };
    assert_eq!(query.return_event.unwrap().as_str(), "came_back");

    let doc = with(threshold(), "/query", "events", json!(["a", "b"]));
    let doc = with(doc, "/query", "limit", json!(500));
    let Query::Threshold(query) = accepted(&doc).query else {
        panic!("threshold");
    };
    let events: Vec<&str> = query
        .events
        .as_ref()
        .unwrap()
        .iter()
        .map(|e| e.as_str())
        .collect();
    assert_eq!((events, query.limit), (vec!["a", "b"], Some(500)));

    let doc = with(
        aggregate(),
        "",
        "source",
        json!({"kind": "events", "name": "web"}),
    );
    let Source::Events { name } = accepted(&doc).source else {
        panic!("events");
    };
    assert_eq!(name.unwrap().as_str(), "web");

    let doc = with(
        aggregate(),
        "/query",
        "select",
        json!([{"as": "p", "fn": "quantile", "field": "ms", "q": 0.5,
            "filter": {"field": "a", "op": "eq", "value": 1}}]),
    );
    let Query::Aggregate(query) = accepted(&doc).query else {
        panic!("aggregate");
    };
    assert!(matches!(
        query.select[0],
        Measure::Quantile {
            filter: Some(_),
            ..
        }
    ));
}

#[test]
fn switches_are_off_unless_written_on() {
    for (written, expected) in [(None, false), (Some(true), true), (Some(false), false)] {
        let mut cache = json!({"ttl_seconds": 60});
        let mut output = json!({"format": "csv", "filename": "a.csv"});
        if let Some(on) = written {
            cache["refresh"] = json!(on);
            output["overwrite"] = json!(on);
        }
        let doc = with(aggregate(), "", "cache", cache);
        let spec = accepted(&with(doc, "", "output", output));
        assert_eq!(spec.cache.unwrap().refresh, expected, "{written:?}");
        let Some(Output::Csv { overwrite, .. }) = spec.output else {
            panic!("csv");
        };
        assert_eq!(overwrite, expected, "{written:?}");
    }
}

#[test]
fn a_quantile_lies_strictly_between_zero_and_one_however_it_is_written() {
    let text = |q: &str| {
        let doc = with(
            aggregate(),
            "/query",
            "select",
            json!([{"as": "p", "fn": "quantile", "field": "ms", "q": "Q"}]),
        );
        doc.to_string().replace("\"Q\"", q)
    };
    for q in ["0.5", "5e-1", "0.000001"] {
        from_slice(text(q).as_bytes()).unwrap_or_else(|error| panic!("{q}: {error}"));
    }
    for q in [
        "0",
        "1",
        "0.0",
        "1.5",
        "-0.5",
        "1e-400",
        "0.99999999999999999999",
    ] {
        assert!(from_slice(text(q).as_bytes()).is_err(), "{q}");
    }
}

#[test]
fn a_timestamp_is_at_most_forty_characters() {
    let from = |digits: usize| {
        let text = format!("2026-11-04T00:00:00.{}+02:00", "1".repeat(digits));
        with(aggregate(), "/time", "from", json!(text))
    };
    accepted(&from(14)); // 40 characters
    refused(&from(15), SpecIssue::Shape);
}

#[test]
fn a_malformed_timestamp_is_refused_and_never_panics() {
    for text in [
        "2026-11-04T00:00:00.1",
        "2026-11-04T00:00:00.1234567",
        "2026-11-04T00:00:00X",
        "2026-11-04T00:00:00+02",
        "2026-11-04T00:00:00+0200x",
        "2026-13-04T00:00:00Z",
        "2026-11-31T00:00:00Z",
    ] {
        refused(
            &with(aggregate(), "/time", "from", json!(text)),
            SpecIssue::Shape,
        );
    }
}

#[test]
fn a_timezone_is_checked_for_its_shape_and_then_for_its_name() {
    let zone = |z: &str| with(aggregate(), "/time", "timezone", json!(z));
    accepted(&zone("Africa/Cairo"));
    refused(&zone(&"A".repeat(64)), SpecIssue::Timezone);
    for bad in ["", &"A".repeat(65), "1UTC", "+02", "UTC!", "Africa Cairo"] {
        refused(&zone(bad), SpecIssue::Shape);
    }
}

#[test]
fn a_threshold_over_named_events_needs_an_event_source() {
    let doc = with(threshold(), "/query", "events", json!(["a"]));
    accepted(&doc);
    refused(
        &with(doc, "", "source", json!({"kind": "logs", "name": "auth"})),
        SpecIssue::SourceQueryMismatch,
    );
}

fn scan(text: &str) -> Result<(), SpecIssue> {
    profile::check(text.as_bytes())
}

#[test]
fn the_smallest_integer_is_too_precise_and_not_out_of_range() {
    assert_eq!(
        check_number("-9223372036854775808", false),
        Err(SpecIssue::JsonIntegerPrecision)
    );
}

#[test]
fn nesting_stops_one_level_past_sixty_four() {
    // The member's value is at depth 1, so `arrays` of them put the number at `arrays + 1`.
    let nested = |arrays: usize| format!("{{\"a\":{}1{}}}", "[".repeat(arrays), "]".repeat(arrays));
    assert_eq!(scan(&nested(63)), Ok(()));
    assert_eq!(scan(&nested(64)), Err(SpecIssue::JsonNesting));
}

#[test]
fn a_member_of_the_wrong_kind_is_named_as_such() {
    for text in [
        r#"{"select":{}}"#,
        r#"{"events":"a"}"#,
        r#"{"offsets":1}"#,
        r#"{"refresh":1}"#,
    ] {
        assert_eq!(scan(text), Err(SpecIssue::JsonWrongType), "{text}");
    }
    assert_eq!(scan(r#"{"refresh":true,"overwrite":false}"#), Ok(()));
}

#[test]
fn every_escape_is_accepted_and_decoded() {
    for escape in [r#"\""#, r"\\", r"\/", r"\b", r"\f", r"\n", r"\r", r"\t"] {
        assert_eq!(
            scan(&format!(r#"{{"a":"x{escape}y"}}"#)),
            Ok(()),
            "{escape}"
        );
    }
    // Keys that decode to the same text collide, so a wrong decoding is seen.
    for (escaped, plain) in [
        (r"\ud83d\ude00", "\u{1f600}"),
        (r"\udbff\udfff", "\u{10ffff}"),
        (r"\ud800\udc00", "\u{10000}"),
    ] {
        let text = format!(r#"{{"{escaped}":1,"{plain}":2}}"#);
        assert_eq!(scan(&text), Err(SpecIssue::JsonDuplicateKey), "{escaped}");
    }
}
