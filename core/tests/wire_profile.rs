//! Semantics section 14: the JSON wire profile, enforced before serde runs.
use astrolab::spec::{from_slice, profile};
use serde_json::Value;
use std::{collections::BTreeMap, fs, path::PathBuf};

fn spec_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../spec")
}

fn reason(bytes: &[u8]) -> String {
    let error = from_slice(bytes).expect_err("document must be rejected");
    assert_eq!(error.code(), "spec_invalid", "{error}");
    serde_json::to_value(error).unwrap()["details"]["reason"]
        .as_str()
        .unwrap()
        .to_owned()
}

const BASE: &str = r#"{"spec_version":"1.0","source":{"kind":"events"},"time":{"from":"2026-11-04T00:00:00Z","to":"2026-12-04T00:00:00Z"},"query":{"kind":"aggregate","select":[{"as":"n","fn":"count"}]}}"#;

/// `BASE` with one value replaced, to keep each accept/reject case a single-construct change.
fn with_filter_value(literal: &str) -> String {
    BASE.replace(
        r#""select""#,
        &format!(r#""filter":{{"field":"amount","op":"gt","value":{literal}}},"select""#),
    )
}

#[test]
fn wire_profile_control_document_is_accepted() {
    from_slice(BASE.as_bytes()).unwrap();
}

#[test]
fn wire_profile_every_json_profile_fixture_is_rejected_with_its_reason() {
    let dir = spec_dir().join("conformance/fixtures/json-profile");
    // The README table is the mapping: file -> reason.
    let readme = fs::read_to_string(dir.join("README.md")).unwrap();
    let mut documented: BTreeMap<String, String> = BTreeMap::new();
    for line in readme.lines() {
        let cells: Vec<&str> = line.split('|').map(str::trim).collect();
        if cells.len() >= 5 && cells[1].starts_with('`') && cells[1].ends_with(".json`") {
            documented.insert(
                cells[1].trim_matches('`').to_owned(),
                cells[3].trim_matches('`').to_owned(),
            );
        }
    }
    let mut on_disk = Vec::new();
    for entry in fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "json") {
            on_disk.push(path.file_name().unwrap().to_string_lossy().into_owned());
        }
    }
    on_disk.sort();
    assert!(on_disk.len() >= 29, "fixtures missing: {on_disk:?}");
    assert_eq!(
        on_disk,
        documented.keys().cloned().collect::<Vec<_>>(),
        "every fixture must have exactly one README row"
    );
    for (file, expected) in &documented {
        let bytes = fs::read(dir.join(file)).unwrap();
        assert!(from_slice(&bytes).is_err(), "{file} was accepted");
        assert_eq!(&reason(&bytes), expected, "{file}");
    }
}

#[test]
fn wire_profile_schema_accepts_several_fixtures_so_the_profile_is_stricter_than_json_schema() {
    // These are the documents a JSON Schema validator lets through. If one of them were
    // accepted by Rust, Principle II would be fine, but the profile row would be pointless.
    let validator = {
        let document: Value = serde_json::from_slice(
            &fs::read(spec_dir().join("v1/astrolab-spec-1.0.json")).unwrap(),
        )
        .unwrap();
        jsonschema::options()
            .should_validate_formats(true)
            .build(&document)
            .unwrap()
    };
    let dir = spec_dir().join("conformance/fixtures/json-profile");
    let mut schema_accepted = Vec::new();
    for name in [
        "duplicate-key-spec-version.json",
        "duplicate-key-nested.json",
        "integer-valued-float-max-rows-scanned.json",
        "integer-valued-float-exponent.json",
        "integer-valued-float-retention-offsets.json",
    ] {
        // serde_json keeps the last of two duplicate keys, as most JSON Schema tooling does.
        let value: Value = serde_json::from_slice(&fs::read(dir.join(name)).unwrap()).unwrap();
        if validator.is_valid(&value) {
            schema_accepted.push(name);
        }
    }
    assert!(
        schema_accepted.contains(&"integer-valued-float-max-rows-scanned.json"),
        "the 1.0 fixture is the documented schema/serde gap: {schema_accepted:?}"
    );
    assert!(schema_accepted.contains(&"duplicate-key-nested.json"));
}

#[test]
fn wire_profile_boundary_values_that_must_still_be_accepted() {
    for literal in [
        "9007199254740992",
        "-9007199254740992",
        "0",
        "-0",
        "1.5",
        "-1.5e10",
        "1E3",
        "1e-400",
        "9007199254740993.0",
        "0.1",
    ] {
        from_slice(with_filter_value(literal).as_bytes())
            .unwrap_or_else(|e| panic!("{literal} should be accepted: {e}"));
    }
    // An integer field takes a plain integer token.
    let doc = BASE.replace(
        r#""query""#,
        r#""limits":{"max_rows_scanned":100000000000},"query""#,
    );
    from_slice(doc.as_bytes()).unwrap();
}

#[test]
fn wire_profile_each_row_is_rejected_with_the_expected_reason() {
    let cases: &[(&str, &str)] = &[
        ("9007199254740993", "json_integer_beyond_2_53"),
        ("-9007199254740993", "json_integer_beyond_2_53"),
        ("9223372036854775807", "json_integer_beyond_2_53"),
        ("9223372036854775808", "json_integer_out_of_i64"),
        ("99999999999999999999999999", "json_integer_out_of_i64"),
        ("1e400", "json_non_finite_number"),
        ("-1e400", "json_non_finite_number"),
        ("1e99999999999", "json_non_finite_number"),
        ("NaN", "json_non_json_literal"),
        ("Infinity", "json_non_json_literal"),
        ("-Infinity", "json_non_json_literal"),
        ("00", "json_number_syntax"),
        ("-01", "json_number_syntax"),
        ("+1", "json_number_syntax"),
        ("0x10", "json_number_syntax"),
        (".5", "json_number_syntax"),
        ("5.", "json_number_syntax"),
        ("1e", "json_number_syntax"),
        ("-", "json_number_syntax"),
        ("nul", "json_syntax"),
        ("\"\\ud800\"", "json_lone_surrogate"),
        ("\"\\udfff\"", "json_lone_surrogate"),
        ("\"\\ud800\\u0041\"", "json_lone_surrogate"),
        ("\"\\q\"", "json_syntax"),
        ("\"\\u12\"", "json_syntax"),
        ("\"a\nb\"", "json_syntax"),
    ];
    for (literal, expected) in cases {
        assert_eq!(
            &reason(with_filter_value(literal).as_bytes()),
            expected,
            "{literal}"
        );
    }
    // A valid surrogate pair is well-formed and accepted.
    from_slice(with_filter_value("\"\\ud83d\\ude00\"").as_bytes()).unwrap();
}

#[test]
fn wire_profile_structural_rows() {
    assert_eq!(
        reason(&[&[0xEF, 0xBB, 0xBF][..], BASE.as_bytes()].concat()),
        "json_byte_order_mark"
    );
    assert_eq!(reason(b"\xFF\xFE"), "json_invalid_utf8");
    assert_eq!(
        reason(format!("{BASE} {{}}").as_bytes()),
        "json_trailing_content"
    );
    assert_eq!(
        reason(format!("{BASE}x").as_bytes()),
        "json_trailing_content"
    );
    assert_eq!(reason(format!("{BASE}\n//c").as_bytes()), "json_comment");
    assert_eq!(reason(format!("/*c*/{BASE}").as_bytes()), "json_comment");
    assert_eq!(
        reason(
            BASE.replace("\"fn\":\"count\"}", "\"fn\":\"count\",}")
                .as_bytes()
        ),
        "json_trailing_comma",
        "comma before the closing brace"
    );
    assert_eq!(
        reason(BASE.replace("}]}}", "},]}}").as_bytes()),
        "json_trailing_comma"
    );
    assert_eq!(reason(b""), "json_syntax");
    assert_eq!(reason(b"   "), "json_syntax");
    assert_eq!(reason(b"{"), "json_syntax");
    assert_eq!(reason(b"{\"a\" 1}"), "json_syntax");
    assert_eq!(reason(b"{'a':1}"), "json_syntax");
    // Insignificant whitespace is exactly the four JSON characters.
    from_slice(format!(" \t\r\n{BASE}\n\n").as_bytes()).unwrap();
    assert_eq!(reason(format!("\u{000c}{BASE}").as_bytes()), "json_syntax");
}

#[test]
fn wire_profile_duplicate_keys_are_rejected_at_every_depth_and_after_unescaping() {
    for doc in [
        r#"{"spec_version":"1.0","spec_version":"1.0"}"#.to_owned(),
        BASE.replace(r#""kind":"events""#, r#""kind":"events","kind":"events""#),
        BASE.replace(r#""fn":"count""#, r#""fn":"count","fn":"count""#),
        BASE.replace(r#""from""#, r#""\u0066rom":"2026-11-04T00:00:00Z","from""#),
        BASE.replace(r#""query""#, r#""query":{},"query""#),
    ] {
        assert_eq!(reason(doc.as_bytes()), "json_duplicate_key", "{doc}");
    }
    // The same key in two different objects is not a duplicate.
    from_slice(BASE.as_bytes()).unwrap();
}

#[test]
fn wire_profile_nesting_is_bounded_without_stack_overflow() {
    let deep = format!("{{\"x\":{}1{}}}", "[".repeat(20_000), "]".repeat(20_000));
    assert_eq!(reason(deep.as_bytes()), "json_nesting_exceeded");
    let deep_object = format!(
        "{{\"x\":{}1{}}}",
        "{\"a\":".repeat(20_000),
        "}".repeat(20_000)
    );
    assert_eq!(reason(deep_object.as_bytes()), "json_nesting_exceeded");
}

#[test]
fn wire_profile_errors_name_the_construct_and_never_echo_input() {
    let secret = "SUPER_SECRET_PASSWORD";
    let doc = BASE.replace(
        r#""select""#,
        &format!(r#""filter":{{"field":"city","op":"eq","value":"{secret}","value":"{secret}"}},"select""#),
    );
    let error = from_slice(doc.as_bytes()).unwrap_err();
    let rendered = serde_json::to_string(&error).unwrap();
    assert!(rendered.contains("json_duplicate_key"));
    assert!(!rendered.contains(secret) && !error.to_string().contains(secret));
}

#[test]
fn wire_profile_integer_positions_cover_every_schema_integer() {
    // Each of these is `integer` in the schema; `N.0` must be refused in all of them.
    let in_limits =
        |k: &str| BASE.replace(r#""query""#, &format!(r#""limits":{{"{k}":16.0}},"query""#));
    for key in [
        "timeout_ms",
        "max_memory_mb",
        "max_rows_scanned",
        "max_result_rows",
        "max_group_cardinality",
        "max_distinct_states",
        "max_partitions_scanned",
    ] {
        assert_eq!(
            reason(in_limits(key).as_bytes()),
            "json_integer_float",
            "{key}"
        );
    }
    let cache = BASE.replace(r#""query""#, r#""cache":{"ttl_seconds":60.0},"query""#);
    assert_eq!(reason(cache.as_bytes()), "json_integer_float");
    for member in ["\"limit\":10.0", "\"offset\":0.0"] {
        let doc = BASE.replace(r#""select""#, &format!("{member},\"select\""));
        assert_eq!(reason(doc.as_bytes()), "json_integer_float", "{member}");
    }
    let funnel = r#"{"spec_version":"1.0","source":{"kind":"events"},"time":{"from":"2026-11-04T00:00:00Z","to":"2026-12-04T00:00:00Z"},"query":{"kind":"funnel","steps":[{"event":"a"},{"event":"b"}],"identity":"user_id","within_seconds":3600.0}}"#;
    assert_eq!(reason(funnel.as_bytes()), "json_integer_float");
    let threshold = r#"{"spec_version":"1.0","source":{"kind":"events"},"time":{"from":"2026-11-04T00:00:00Z","to":"2026-12-04T00:00:00Z"},"query":{"kind":"threshold","measure":{"as":"n","fn":"count"},"window_seconds":600.0,"op":"gte","value":20}}"#;
    assert_eq!(reason(threshold.as_bytes()), "json_integer_float");
    // A threshold `value` is a schema `number`, not an integer: a float is fine there.
    from_slice(
        threshold
            .replace("600.0", "600")
            .replace("\"value\":20}", "\"value\":20.5}")
            .as_bytes(),
    )
    .unwrap();
}

#[test]
fn wire_profile_scanner_check_number_unit_cases() {
    use astrolab::error::SpecIssue::*;
    assert_eq!(profile::check_number("1", true), Ok(()));
    assert_eq!(profile::check_number("1.0", true), Err(JsonIntegerFloat));
    assert_eq!(profile::check_number("1.0", false), Ok(()));
    assert_eq!(profile::check_number("1e400", false), Err(JsonNonFinite));
    assert_eq!(profile::check_number("9007199254740992", true), Ok(()));
    assert_eq!(
        profile::check_number("9007199254740993", true),
        Err(JsonIntegerPrecision)
    );
    assert_eq!(
        profile::check_number("9223372036854775808", true),
        Err(JsonIntegerRange)
    );
}

#[test]
fn wire_profile_wrong_json_types_that_serde_would_tolerate_are_named() {
    // serde fills a struct from a positional array and resolves an enum tag from an integer;
    // the schema accepts neither. Found by the differential test.
    for doc in [
        BASE.replace(
            r#""time":{"from":"2026-11-04T00:00:00Z","to":"2026-12-04T00:00:00Z"}"#,
            r#""time":["2026-11-04T00:00:00Z","2026-12-04T00:00:00Z"]"#,
        ),
        BASE.replace(r#""fn":"count""#, r#""fn":0"#),
        BASE.replace(r#""kind":"aggregate""#, r#""kind":0"#),
        BASE.replace(r#"{"as":"n","fn":"count"}"#, r#"["n"]"#),
        BASE.replace(r#""source":{"kind":"events"}"#, r#""source":null"#),
        format!("[{BASE}]"),
    ] {
        assert_eq!(reason(doc.as_bytes()), "json_wrong_type", "{doc}");
    }
}
