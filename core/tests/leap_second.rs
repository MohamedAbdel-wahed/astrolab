//! Second 60 is valid only at 23:59:60 UTC. Found by the `spec_from_slice` fuzz target: Rust took
//! it in any minute, where the JSON Schema does not.
use astrolab::{spec::from_slice, timestamp::Timestamp};
use serde_json::{Value, json};

/// Each written time, and the instant it means if it is valid.
const CASES: [(&str, Option<&str>); 12] = [
    ("2016-12-31T23:59:60Z", Some("2017-01-01T00:00:00Z")),
    ("2016-12-31T23:59:60.5Z", Some("2017-01-01T00:00:00.5Z")),
    ("2016-12-31T23:59:60+00:00", Some("2017-01-01T00:00:00Z")),
    ("2017-01-01T01:59:60+02:00", Some("2017-01-01T00:00:00Z")),
    ("2016-12-31T18:29:60-05:30", Some("2017-01-01T00:00:00Z")),
    ("2026-11-02T00:00:60Z", None),
    ("2026-11-02T23:58:60Z", None),
    ("2026-11-02T22:59:60Z", None),
    ("2026-11-02T00:00:60.000Z", None),
    ("2026-11-02T23:59:60+02:00", None),
    ("2026-11-02T23:59:61Z", None),
    ("2026-11-02T00:00:59Z", Some("2026-11-02T00:00:59Z")),
];

#[test]
fn second_sixty_is_a_leap_second_or_invalid() {
    for (text, means) in CASES {
        let got = Timestamp::parse(text).ok().map(|t| t.micros());
        let expected = means.map(|m| Timestamp::parse(m).unwrap().micros());
        assert_eq!(got, expected, "{text}");
    }
}

#[test]
fn a_spec_and_the_schema_agree_on_second_sixty() {
    let schema: Value =
        serde_json::from_str(include_str!("../../spec/v1/astrolab-spec-1.0.json")).unwrap();
    let validator = jsonschema::options()
        .should_validate_formats(true)
        .build(&schema)
        .unwrap();
    for (text, means) in CASES {
        let spec = json!({"spec_version":"1.0","source":{"kind":"events"},
            "time":{"from":text,"to":"2027-01-01T00:00:00Z"},
            "query":{"kind":"aggregate","select":[{"as":"n","fn":"count"}]}});
        assert_eq!(validator.is_valid(&spec), means.is_some(), "schema: {text}");
        let rust = from_slice(spec.to_string().as_bytes());
        assert_eq!(rust.is_ok(), means.is_some(), "rust: {text}");
    }
}
