use astrolab::spec::{Ident, Spec, from_slice};
use serde_json::{Value, json};
use std::{fs, path::PathBuf};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../spec/v1")
}

fn cases(invalid: bool) -> Vec<PathBuf> {
    let dir = if invalid {
        root().join("examples/invalid")
    } else {
        root().join("examples")
    };
    let mut files: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .collect();
    files.sort();
    assert_eq!(files.len(), if invalid { 10 } else { 8 });
    files
}

fn base() -> Value {
    serde_json::from_slice(&fs::read(root().join("examples/daily-revenue.json")).unwrap()).unwrap()
}

fn schema() -> jsonschema::Validator {
    let document: Value =
        serde_json::from_slice(&fs::read(root().join("astrolab-spec-1.0.json")).unwrap()).unwrap();
    jsonschema::options()
        .should_validate_formats(true)
        .build(&document)
        .unwrap()
}

#[test]
fn valid_examples() {
    for file in cases(false) {
        let spec: Spec = serde_json::from_slice(&fs::read(&file).unwrap())
            .unwrap_or_else(|e| panic!("{}: {e}", file.display()));
        spec.validate()
            .unwrap_or_else(|e| panic!("{}: {e}", file.display()));
    }
}

#[test]
fn invalid_examples_individually() {
    for file in cases(true) {
        assert!(
            from_slice(&fs::read(&file).unwrap()).is_err(),
            "unexpectedly passed: {}",
            file.display()
        );
        assert!(
            serde_json::from_slice::<Spec>(&fs::read(&file).unwrap()).is_err(),
            "deserialized: {}",
            file.display()
        );
    }
}

#[test]
fn differential_examples() {
    let validator = schema();
    for file in cases(false).into_iter().chain(cases(true)) {
        let bytes = fs::read(&file).unwrap();
        let document: Value = serde_json::from_slice(&bytes).unwrap();
        let schema_accepts = validator.is_valid(&document);
        let rust_accepts = from_slice(&bytes).is_ok();
        assert!(
            !rust_accepts || schema_accepts,
            "schema rejects but Rust accepts {}",
            file.display()
        );
        assert_eq!(
            schema_accepts,
            rust_accepts,
            "fixture disagreement: {}",
            file.display()
        );
    }
}

#[test]
fn oversized_bytes_are_rejected_before_json_parsing() {
    let error = from_slice(&vec![0xff; 300_000]).unwrap_err();
    assert_eq!(error.code(), "limit_exceeded");
}

#[test]
fn semantic_errors_are_distinct_and_rust_can_be_stricter() {
    let validator = schema();
    let changes = [
        (
            "/time/to",
            json!("2026-11-04T00:00:00Z"),
            "time_range_invalid",
        ),
        ("/time/timezone", json!("Not/AZone"), "timezone_invalid"),
        (
            "/query/order_by",
            json!([{"key":"missing"}]),
            "order_key_invalid",
        ),
        (
            "/query/select",
            json!([{"as":"n","fn":"count"},{"as":"n","fn":"count"}]),
            "measure_name_duplicate",
        ),
        (
            "/query/group_by",
            json!([{"field":"city"},{"field":"city"}]),
            "dimension_name_duplicate",
        ),
        (
            "/query/group_by",
            json!([{"field":"city","as":"amount_sum"}]),
            "output_name_collision",
        ),
        // `bucket` is a reserved column for aggregate (time.bucket is "day"); section 12
        // gives reserved-name collisions their own reason, distinct from measure/dimension ones.
        (
            "/query/group_by",
            json!([{"field":"bucket"}]),
            "reserved_column_collision",
        ),
    ];
    for (pointer, value, reason) in changes {
        let mut doc = base();
        let (parent, key) = pointer.rsplit_once('/').unwrap();
        doc.pointer_mut(parent)
            .unwrap()
            .as_object_mut()
            .unwrap()
            .insert(key.into(), value);
        assert!(validator.is_valid(&doc), "{pointer}");
        let spec_error = from_slice(&serde_json::to_vec(&doc).unwrap()).unwrap_err();
        assert_eq!(spec_error.code(), "spec_invalid");
        assert_eq!(
            serde_json::to_value(spec_error).unwrap()["details"]["reason"],
            reason
        );
    }
}

#[test]
fn schema_bounds_and_closed_unions() {
    let validator = schema();
    let cases = [
        ("/report", Value::Null),
        ("/query/select/0/q", json!(0.95)),
        ("/query/select/0/extra", json!(true)),
        ("/query/select/0/fn", json!("raw")),
        (
            "/query/select/0/filter",
            json!({"field":"city","op":"eq","value":null,"values":[1]}),
        ),
        ("/query/select/0/filter", json!({"field":"city","op":"eq"})),
        (
            "/query/select/0/filter",
            json!({"field":"city","op":"in","values":[]}),
        ),
        ("/query/select/0/filter", json!({"all":[],"any":[]})),
        ("/query/events", json!(["a", "a"])),
        ("/query/events", Value::Null),
        ("/query/select", json!([])),
        ("/time/from", json!("yesterday")),
        ("/time/timezone", json!("UTC\n")),
        ("/output", json!({"format":"rows","filename":"x"})),
        ("/output", json!({"format":"csv","filename":"x..csv"})),
        ("/limits", json!({"max_memory_mb":15})),
        ("/cache", json!({"ttl_seconds":0})),
    ];
    for (pointer, value) in cases {
        let mut doc = base();
        let (parent, key) = pointer.rsplit_once('/').unwrap();
        doc.pointer_mut(parent)
            .unwrap()
            .as_object_mut()
            .unwrap()
            .insert(key.into(), value);
        assert!(
            !validator.is_valid(&doc),
            "schema unexpectedly accepted {pointer}: {doc}"
        );
        assert!(
            serde_json::from_value::<Spec>(doc.clone()).is_err(),
            "Rust accepted {pointer}: {doc}"
        );
    }
}

#[test]
fn retention_offsets_and_filter_boundary_agree() {
    let validator = schema();
    let mut retention: Value =
        serde_json::from_slice(&fs::read(root().join("examples/retention-signup.json")).unwrap())
            .unwrap();
    retention["query"]["offsets"] = json!([1, 1]);
    assert!(!validator.is_valid(&retention));
    let err = from_slice(&serde_json::to_vec(&retention).unwrap()).unwrap_err();
    assert_eq!(
        serde_json::to_value(err).unwrap()["details"]["reason"],
        "retention_offsets_duplicate"
    );
    let mut filter = json!({"field":"city","op":"eq","value":"Cairo"});
    for depth in 1..=5 {
        let mut doc = base();
        doc["query"]["filter"] = filter.clone();
        assert_eq!(validator.is_valid(&doc), depth <= 4, "depth {depth}");
        assert_eq!(
            from_slice(&serde_json::to_vec(&doc).unwrap()).is_ok(),
            depth <= 4,
            "depth {depth}"
        );
        filter = json!({"all":[filter.clone(),filter.clone(),filter.clone(),filter.clone(),filter.clone(),filter.clone(),filter.clone(),filter]});
    }
}

proptest::proptest! {
    #[test]
    fn identifiers_never_accept_forbidden_characters(s in proptest::prelude::any::<String>()) {
        let accepted = serde_json::from_value::<Ident>(json!(s)).is_ok();
        // Section 12: the schema regex admits `a..b` and `a.`; Rust rejects any empty segment.
        let allowed = !s.is_empty() && s.len() <= 64 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'.')
            && s.as_bytes().first().is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_')
            && !s.split('.').any(str::is_empty);
        proptest::prop_assert_eq!(accepted, allowed);
    }
    #[test]
    fn invalid_start_is_rejected(prefix in "[0-9.]", tail in "[A-Za-z0-9_.]{0,63}") {
        let value = format!("{prefix}{tail}");
        proptest::prop_assert!(serde_json::from_value::<Ident>(json!(value)).is_err());
    }
}

/// Whether a threshold query orders by a column only the sliding mode has.
fn orders_by_sliding_key(doc: &Value) -> bool {
    doc["query"]["order_by"].as_array().is_some_and(|keys| {
        keys.iter()
            .any(|k| k["key"] == "peak" || k["key"] == "first_breach_at")
    })
}

#[test]
fn all_union_variants_are_closed_and_required_fields_are_required() {
    let validator = schema();
    let mut documents = Vec::new();
    for source in [
        json!({"kind":"events"}),
        json!({"kind":"events","name":"events"}),
        json!({"kind":"logs","name":"nginx"}),
        json!({"kind":"database","name":"reporting","table":"orders"}),
    ] {
        let mut doc = base();
        doc["source"] = source;
        doc["query"].as_object_mut().unwrap().remove("events");
        documents.push(("/source", doc));
    }
    for function in [
        "count",
        "count_distinct",
        "sum",
        "avg",
        "min",
        "max",
        "quantile",
    ] {
        let mut doc = base();
        let mut measure = json!({"as":"amount_sum","fn":function});
        if function != "count" {
            measure["field"] = json!("amount");
        }
        if function == "quantile" {
            measure["q"] = json!(0.95);
        }
        doc["query"]["select"][0] = measure;
        documents.push(("/query/select/0", doc));
    }
    for format in ["rows", "csv", "parquet", "ndjson"] {
        let mut doc = base();
        let mut output = json!({"format":format});
        if format != "rows" {
            output["filename"] = json!("report.csv");
        }
        doc["output"] = output;
        documents.push(("/output", doc));
    }
    for op in [
        "eq",
        "ne",
        "lt",
        "lte",
        "gt",
        "gte",
        "contains",
        "starts_with",
        "ends_with",
        "in",
        "not_in",
        "between",
        "is_null",
        "is_not_null",
    ] {
        let mut doc = base();
        let mut leaf = json!({"field":"city","op":op});
        // Operands must satisfy the section 13 type domains, which the schema cannot express:
        // a type-incorrect operand (e.g. `contains` with null) is schema-valid but Rust-invalid.
        match op {
            "in" | "not_in" => leaf["values"] = json!(["Cairo", "Giza"]),
            "between" => {
                leaf["low"] = json!(0);
                leaf["high"] = json!(20);
            }
            "is_null" | "is_not_null" => {}
            "contains" | "starts_with" | "ends_with" => leaf["value"] = json!("Cai"),
            "lt" | "lte" | "gt" | "gte" => leaf["value"] = json!(10),
            _ => leaf["value"] = json!(null),
        }
        doc["query"]["filter"] = leaf;
        documents.push(("/query/filter", doc));
    }
    for path in cases(false) {
        let doc = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        documents.push(("/query", doc));
    }
    for (pointer, doc) in documents {
        assert!(validator.is_valid(&doc), "valid case {pointer}: {doc}");
        assert!(
            from_slice(&serde_json::to_vec(&doc).unwrap()).is_ok(),
            "valid case {pointer}: {doc}"
        );
        let fields = doc.pointer(pointer).unwrap().as_object().unwrap();
        for field in fields.keys() {
            let mut omitted = doc.clone();
            omitted
                .pointer_mut(pointer)
                .unwrap()
                .as_object_mut()
                .unwrap()
                .remove(field);
            // Absent `window_mode` means tumbling, and the legal `order_by` keys depend on the
            // mode (section 12), which the schema cannot express. A sliding key left behind is
            // refused by Rust alone; with a tumbling key the two must agree again.
            if field == "window_mode" && orders_by_sliding_key(&omitted) {
                assert!(validator.is_valid(&omitted), "{omitted}");
                let error = from_slice(&serde_json::to_vec(&omitted).unwrap()).unwrap_err();
                assert_eq!(
                    serde_json::to_value(error).unwrap()["details"]["reason"],
                    "order_key_invalid",
                    "{omitted}"
                );
                let measure = omitted["query"]["measure"]["as"].clone();
                omitted["query"]["order_by"] = json!([{ "key": measure }]);
            }
            let schema_accepts = validator.is_valid(&omitted);
            let rust_accepts = from_slice(&serde_json::to_vec(&omitted).unwrap()).is_ok();
            assert_eq!(
                schema_accepts, rust_accepts,
                "omitted {pointer}/{field}: {omitted}"
            );
            let mut nulled = doc.clone();
            nulled.pointer_mut(pointer).unwrap()[field] = Value::Null;
            let schema_accepts = validator.is_valid(&nulled);
            let rust_accepts = from_slice(&serde_json::to_vec(&nulled).unwrap()).is_ok();
            if pointer == "/query/filter" {
                // Principle II is one-way. Nulling an operand is schema-valid, but section 13
                // (operator type domains) makes Rust strictly stricter, e.g. `contains` null.
                assert!(
                    !rust_accepts || schema_accepts,
                    "Rust accepted what the schema rejects {pointer}/{field}: {nulled}"
                );
            } else {
                assert_eq!(
                    schema_accepts, rust_accepts,
                    "nulled {pointer}/{field}: {nulled}"
                );
            }
        }
        for field in [
            "unexpected",
            "field",
            "q",
            "values",
            "filename",
            "table",
            "filter",
            "all",
        ] {
            if fields.contains_key(field) {
                continue;
            }
            let mut extra = doc.clone();
            extra.pointer_mut(pointer).unwrap()[field] = json!(true);
            assert!(
                !validator.is_valid(&extra),
                "extra field {pointer}/{field}: {extra}"
            );
            assert!(
                from_slice(&serde_json::to_vec(&extra).unwrap()).is_err(),
                "Rust accepted extra {pointer}/{field}: {extra}"
            );
        }
    }
}

#[test]
fn quantile_bounds_and_timestamp_edges_agree() {
    let validator = schema();
    for q in [
        0.0001,
        0.0003,
        0.1234,
        0.95,
        0.9999,
        0.0,
        1.0,
        0.12345,
        0.950000000000001,
        0.00010000000000001,
    ] {
        let mut doc = base();
        doc["query"]["select"][0] =
            json!({"as":"amount_sum","fn":"quantile","field":"amount","q":q});
        assert_eq!(
            validator.is_valid(&doc),
            from_slice(&serde_json::to_vec(&doc).unwrap()).is_ok(),
            "q={q}"
        );
    }
    for timestamp in [
        "2026-11-04T00:00:00Z",
        "2026-11-04t00:00:00z",
        "2026-11-04 00:00:00Z",
        "2026-11-04T00:00:00",
        "2026-11-04T00:00:00+24:00",
        "2026-11-04T00:00:00.123456789Z",
        "2026-11-04T00:00:00.123456789123Z",
        "2026-02-30T00:00:00Z",
    ] {
        let mut doc = base();
        doc["time"]["from"] = json!(timestamp);
        assert_eq!(
            validator.is_valid(&doc),
            from_slice(&serde_json::to_vec(&doc).unwrap()).is_ok(),
            "timestamp={timestamp}"
        );
    }
}

#[test]
fn in_process_filters_check_leaf_count_and_depth_independently() {
    use astrolab::spec::Filter;
    let leaf: Filter =
        serde_json::from_value(json!({"field":"city","op":"eq","value":"Cairo"})).unwrap();
    let too_many = Filter::All {
        all: vec![leaf.clone(); 513],
    };
    let error = too_many.validate().unwrap_err();
    assert_eq!(
        serde_json::to_value(error).unwrap()["details"]["reason"],
        "filter_leaves_exceeded"
    );
    let mut too_deep = leaf;
    for _ in 0..4 {
        too_deep = Filter::Not {
            not: Box::new(too_deep),
        };
    }
    let error = too_deep.validate().unwrap_err();
    assert_eq!(
        serde_json::to_value(error).unwrap()["details"]["reason"],
        "filter_depth_exceeded"
    );
}

#[test]
fn raw_size_limit_accepts_exact_boundary() {
    let mut bytes = serde_json::to_vec(&base()).unwrap();
    bytes.resize(262_144, b' ');
    assert!(from_slice(&bytes).is_ok());
    bytes.push(b' ');
    assert_eq!(from_slice(&bytes).unwrap_err().code(), "limit_exceeded");
}

#[test]
fn schema_numeric_and_collection_boundaries() {
    let validator = schema();
    for (pointer, minimum, maximum) in [
        ("/query/limit", 1, 1_000_000),
        ("/query/offset", 0, 10_000_000),
        ("/limits/timeout_ms", 1, 3_600_000),
        ("/limits/max_memory_mb", 16, 65_536),
        ("/limits/max_rows_scanned", 1, 100_000_000_000_i64),
        ("/limits/max_result_rows", 1, 10_000_000),
        ("/limits/max_group_cardinality", 1, 50_000_000),
        ("/limits/max_distinct_states", 1, 1_000_000_000),
        ("/limits/max_partitions_scanned", 1, 100_000),
        ("/cache/ttl_seconds", 1, 2_592_000),
    ] {
        for value in [-1, minimum - 1, minimum, maximum, maximum + 1] {
            let mut doc = base();
            doc["limits"] = json!({});
            doc["cache"] = json!({"ttl_seconds":1});
            let (parent, key) = pointer.rsplit_once('/').unwrap();
            doc.pointer_mut(parent).unwrap()[key] = json!(value);
            assert_eq!(
                validator.is_valid(&doc),
                from_slice(&serde_json::to_vec(&doc).unwrap()).is_ok(),
                "{pointer}={value}"
            );
        }
    }
    for (pointer, items, maximum) in [
        ("/query/select", json!({"as":"amount_sum","fn":"count"}), 16),
        ("/query/group_by", json!({"field":"city"}), 8),
        ("/query/order_by", json!({"key":"bucket"}), 4),
        ("/query/events", json!("order_paid"), 64),
    ] {
        let mut doc = base();
        let (parent, key) = pointer.rsplit_once('/').unwrap();
        doc.pointer_mut(parent).unwrap()[key] = Value::Array(vec![items; maximum + 1]);
        assert!(!validator.is_valid(&doc), "{pointer}");
        assert!(
            from_slice(&serde_json::to_vec(&doc).unwrap()).is_err(),
            "{pointer}"
        );
    }
}

#[test]
fn time_order_preserves_subnanosecond_fractional_precision() {
    let mut doc = base();
    doc["time"]["from"] = json!("2026-11-04T00:00:00.0000000001Z");
    doc["time"]["to"] = json!("2026-11-04T00:00:00.0000000002Z");
    assert!(schema().is_valid(&doc));
    assert!(from_slice(&serde_json::to_vec(&doc).unwrap()).is_ok());
    doc["time"]["from"] = json!("2026-11-04T00:00:00.0000000003Z");
    assert!(from_slice(&serde_json::to_vec(&doc).unwrap()).is_err());
}

#[test]
fn integer_valued_floats_are_rejected_where_an_integer_is_required() {
    // Why this test exists, and why its name changed. JSON Schema defines `integer` by value:
    // `1.0` is an integer, so the schema ACCEPTS it. serde (and Go's and PHP's typed decoders)
    // define it by token: `1.0` is a float, so serde REJECTS it. Phase 2a pinned the schema's
    // behaviour; semantics section 14 now fixes the stricter rule, so Rust rejects integer-valued
    // floats where an integer is required. This is the one-way invariant of Principle II:
    // Rust rejecting what the schema accepts is permitted, the reverse is a defect.
    let validator = schema();
    let mut doc = base();
    doc["limits"] = json!({"timeout_ms":1.0});
    assert!(
        validator.is_valid(&doc),
        "the schema accepts 1.0 as an integer"
    );
    let err = from_slice(&serde_json::to_vec(&doc).unwrap()).unwrap_err();
    assert_eq!(reason(err), "json_integer_float");
    let mut retention: Value =
        serde_json::from_slice(&fs::read(root().join("examples/retention-signup.json")).unwrap())
            .unwrap();
    retention["query"]["offsets"] = json!([1.0, 7.0]);
    assert!(validator.is_valid(&retention));
    let err = from_slice(&serde_json::to_vec(&retention).unwrap()).unwrap_err();
    assert_eq!(reason(err), "json_integer_float");
    // The type level is strict too, for values that reach serde without `from_slice`.
    assert!(serde_json::from_value::<Spec>(doc).is_err());
    retention["query"]["offsets"] = json!([1, 1.0]);
    assert!(!validator.is_valid(&retention));
    assert!(from_slice(&serde_json::to_vec(&retention).unwrap()).is_err());
    // An exponent form is also a float token.
    let text = serde_json::to_string(&base()).unwrap().replacen(
        r#""spec_version":"1.0""#,
        r#""spec_version":"1.0","limits":{"max_rows_scanned":1e3}"#,
        1,
    );
    assert!(validator.is_valid(&serde_json::from_str::<Value>(&text).unwrap()));
    assert_eq!(
        reason(from_slice(text.as_bytes()).unwrap_err()),
        "json_integer_float"
    );
}

fn reason(error: astrolab::Error) -> String {
    assert_eq!(error.code(), "spec_invalid");
    serde_json::to_value(error).unwrap()["details"]["reason"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[test]
fn numeric_bounds_do_not_round_invalid_values_into_valid_ones() {
    let validator = schema();
    for (field, number) in [
        ("q", "1.000000000000000000001"),
        ("timeout_ms", "1.000000000000000000001"),
    ] {
        let mut doc = base();
        if field == "q" {
            doc["query"]["select"][0] =
                json!({"as":"amount_sum","fn":"quantile","field":"amount","q":0.95});
            doc["query"]["select"][0]["q"] = serde_json::from_str(number).unwrap();
        } else {
            doc["limits"] = json!({});
            doc["limits"][field] = serde_json::from_str(number).unwrap();
        }
        assert!(!validator.is_valid(&doc), "{doc}");
        assert!(
            from_slice(&serde_json::to_vec(&doc).unwrap()).is_err(),
            "{doc}"
        );
    }
}

/// A spec built in code never went through the parser, so `validate` has to apply the same bounds.
#[test]
fn validate_applies_the_parsers_bounds_to_a_spec_built_in_code() {
    let mut wire = base();
    wire["limits"] = json!({"timeout_ms": 1000});
    let spec = from_slice(&serde_json::to_vec(&wire).unwrap()).unwrap();
    spec.validate().unwrap();

    let refused = |what: &str, change: &dyn Fn(&mut astrolab::spec::Spec)| {
        let mut changed = spec.clone();
        change(&mut changed);
        assert!(changed.validate().is_err(), "{what} was accepted");
    };
    refused("timeout_ms 0", &|s| {
        s.limits.as_mut().unwrap().timeout_ms = Some(0);
    });
    refused("timeout_ms above the bound", &|s| {
        s.limits.as_mut().unwrap().timeout_ms = Some(3_600_001);
    });
    refused("a file name with a directory", &|s| {
        s.output = Some(astrolab::spec::Output::Csv {
            filename: "../x.csv".to_owned(),
            compression: astrolab::spec::Compression::None,
            overwrite: false,
        });
    });
    refused("limit 0", &|s| match &mut s.query {
        astrolab::spec::Query::Aggregate(q) => q.limit = Some(0),
        _ => panic!("the base spec is an aggregate"),
    });
}
