//! Decisions D17 and A1: `i64` microseconds UTC internally, RFC 3339 with an explicit offset on
//! the wire; plus the result-envelope additions (`effective_window`, `tzdata_version`,
//! `skipped_null_identity`) and the retention `censored` column.
use astrolab::{
    limits::Limits,
    result::{Column, ColumnType, QueryResult, TZDATA_VERSION, Value},
    spec::Ident,
    timestamp::{MAX_MICROS, MIN_MICROS, Timestamp, micros_from_nanos_floor},
};
use serde_json::json;

fn ident(s: &str) -> Ident {
    serde_json::from_value(json!(s)).unwrap()
}

#[test]
fn wire_form_is_rfc3339_with_offset_and_micros_is_canonical() {
    let zulu = Timestamp::parse("2026-11-04T00:00:00Z").unwrap();
    assert_eq!(zulu.micros(), 1_793_750_400_000_000);
    assert_eq!(zulu.to_string(), "2026-11-04T00:00:00Z");
    let cairo = Timestamp::parse("2026-11-04T00:00:00+02:00").unwrap();
    assert_eq!(cairo.micros(), zulu.micros() - 2 * 3_600 * 1_000_000);
    assert_eq!(cairo.offset_seconds(), 7_200);
    assert_eq!(cairo.to_string(), "2026-11-04T00:00:00+02:00");
    // Same instant, different wire label: they are distinct cell values but one instant.
    let utc_equivalent = Timestamp::from_micros(cairo.micros()).unwrap();
    assert_eq!(utc_equivalent.to_string(), "2026-11-03T22:00:00Z");
    assert_ne!(cairo, utc_equivalent);
    assert_eq!(cairo.micros(), utc_equivalent.micros());
    assert_eq!(
        Timestamp::from_micros(0).unwrap().to_string(),
        "1970-01-01T00:00:00Z"
    );
    // Lowercase input is accepted, output is canonical.
    assert_eq!(
        Timestamp::parse("2026-11-04t00:00:00z")
            .unwrap()
            .to_string(),
        "2026-11-04T00:00:00Z"
    );
    // Negative offset.
    assert_eq!(
        Timestamp::parse("2026-11-04T00:00:00-05:30")
            .unwrap()
            .to_string(),
        "2026-11-04T00:00:00-05:30"
    );
}

#[test]
fn in_zone_labels_carry_the_offset_in_force_at_that_instant() {
    let cairo: chrono_tz::Tz = "Africa/Cairo".parse().unwrap();
    let winter = Timestamp::parse("2026-11-03T22:00:00Z").unwrap();
    assert_eq!(
        Timestamp::in_zone(winter.micros(), cairo)
            .unwrap()
            .to_string(),
        "2026-11-04T00:00:00+02:00"
    );
    // Egypt observes DST (2023 onwards): summer is +03:00, so a day bucket is 23 or 25 hours.
    let summer = Timestamp::parse("2026-06-30T21:00:00Z").unwrap();
    assert_eq!(
        Timestamp::in_zone(summer.micros(), cairo)
            .unwrap()
            .to_string(),
        "2026-07-01T00:00:00+03:00"
    );
    // UTC renders as Z, never +00:00.
    assert_eq!(
        Timestamp::in_zone(0, chrono_tz::UTC).unwrap().to_string(),
        "1970-01-01T00:00:00Z"
    );
    // A non-UTC zone that happens to be at offset zero keeps a numeric offset (judgement call).
    let london: chrono_tz::Tz = "Europe/London".parse().unwrap();
    assert_eq!(
        Timestamp::in_zone(0, london).unwrap().to_string(),
        "1970-01-01T01:00:00+01:00",
        "1970 London was on British Standard Time, +01:00"
    );
    let winter_london = Timestamp::parse("2026-01-15T12:00:00Z").unwrap();
    assert_eq!(
        Timestamp::in_zone(winter_london.micros(), london)
            .unwrap()
            .to_string(),
        "2026-01-15T12:00:00+00:00"
    );
    let kolkata: chrono_tz::Tz = "Asia/Kolkata".parse().unwrap();
    assert_eq!(
        Timestamp::in_zone(0, kolkata).unwrap().to_string(),
        "1970-01-01T05:30:00+05:30"
    );
    // Local mean time has a seconds component RFC 3339 cannot write: an error, not a lie.
    let lmt = Timestamp::parse("1800-01-01T00:00:00Z").unwrap();
    assert!(Timestamp::in_zone(lmt.micros(), cairo).is_err());
}

#[test]
fn sub_microsecond_input_is_floored_including_before_the_epoch() {
    // 100 ns before the epoch is -0.1 us, which floors to -1 us (truncation would give 0).
    let before = Timestamp::parse("1969-12-31T23:59:59.9999999Z").unwrap();
    assert_eq!(before.micros(), -1);
    assert_eq!(before.to_string(), "1969-12-31T23:59:59.999999Z");
    let after = Timestamp::parse("1970-01-01T00:00:00.0000009Z").unwrap();
    assert_eq!(after.micros(), 0);
    // The schema admits up to nineteen fractional digits.
    let long = Timestamp::parse("1969-12-31T23:59:59.9999999999999999999Z").unwrap();
    assert_eq!(long.micros(), -1);
    // The helper adapter authors mirror: floor, not truncate.
    for (nanos, micros) in [
        (0, 0),
        (999, 0),
        (1_000, 1),
        (-1, -1),
        (-999, -1),
        (-1_000, -1),
        (-1_001, -2),
        (i64::MIN, i64::MIN.div_euclid(1_000)),
    ] {
        assert_eq!(micros_from_nanos_floor(nanos), micros, "{nanos}");
    }
    // Truncating division disagrees for exactly the negative non-multiples.
    assert_ne!(-1_i64 / 1_000, micros_from_nanos_floor(-1));
}

#[test]
fn fractional_seconds_are_trimmed_and_round_trip() {
    for (micros, text) in [
        (1_500_000, "1970-01-01T00:00:01.5Z"),
        (1_000_001, "1970-01-01T00:00:01.000001Z"),
        (1_120_000, "1970-01-01T00:00:01.12Z"),
        (1_000_000, "1970-01-01T00:00:01Z"),
    ] {
        let ts = Timestamp::from_micros(micros).unwrap();
        assert_eq!(ts.to_string(), text);
        assert_eq!(Timestamp::parse(text).unwrap(), ts);
        assert_eq!(serde_json::to_value(ts).unwrap(), json!(text));
        assert_eq!(
            serde_json::from_value::<Timestamp>(json!(text)).unwrap(),
            ts
        );
    }
}

#[test]
fn range_is_years_0000_to_9999_and_malformed_input_is_refused() {
    assert_eq!(
        Timestamp::from_micros(MIN_MICROS).unwrap().to_string(),
        "0000-01-01T00:00:00Z"
    );
    assert_eq!(
        Timestamp::from_micros(MAX_MICROS).unwrap().to_string(),
        "9999-12-31T23:59:59.999999Z"
    );
    assert!(Timestamp::from_micros(MIN_MICROS - 1).is_err());
    assert!(Timestamp::from_micros(MAX_MICROS + 1).is_err());
    assert!(Timestamp::from_micros(i64::MIN).is_err());
    assert!(Timestamp::from_micros(i64::MAX).is_err());
    // The local rendering must stay in range too.
    let late = Timestamp::parse("9999-12-31T23:59:59.999999Z").unwrap();
    let kiritimati: chrono_tz::Tz = "Pacific/Kiritimati".parse().unwrap();
    assert!(Timestamp::in_zone(late.micros(), kiritimati).is_err());
    for bad in [
        "",
        "2026-11-04",
        "2026-11-04T00:00:00",
        "2026-11-04 00:00:00Z",
        "2026-02-30T00:00:00Z",
        "10000-01-01T00:00:00Z",
        "2026-11-04T00:00:00+0200",
        "yesterday",
        "2026-11-04T00:00:00.Z",
    ] {
        assert!(Timestamp::parse(bad).is_err(), "{bad}");
        assert!(
            serde_json::from_value::<Timestamp>(json!(bad)).is_err(),
            "{bad}"
        );
    }
    assert!(serde_json::from_value::<Timestamp>(json!(5)).is_err());
}

#[test]
fn censored_is_a_bool_column_and_decodes_only_booleans() {
    let column: Column = serde_json::from_value(json!({"name":"censored","type":"bool"})).unwrap();
    assert_eq!(column.column_type, ColumnType::Bool {});
    assert_eq!(column.decode(json!(true)).unwrap(), Value::Bool(true));
    assert_eq!(column.decode(json!(false)).unwrap(), Value::Bool(false));
    for bad in [json!(1), json!("true"), json!("false"), json!(0)] {
        assert!(column.decode(bad.clone()).is_err(), "{bad}");
    }
}

fn envelope() -> serde_json::Value {
    json!({
        "rows":[{"cohort":"2026-11-02T00:00:00+02:00","offset":7,"cohort_size":10,"returned":4,"rate":0.4,"censored":false}],
        "meta":{
            "spec_version":"1.0","columns":[
                {"name":"cohort","type":"timestamp"},
                {"name":"offset","type":"i64"},
                {"name":"cohort_size","type":"i64"},
                {"name":"returned","type":"i64"},
                {"name":"rate","type":"f64"},
                {"name":"censored","type":"bool"}
            ],
            "engine_version":"0.1.0","rows_scanned":1,"skipped_lines":0,"duration_ms":1,
            "cache_hit":false,"partitions_scanned":1,"rollup_used":null,"truncated":false,
            "effective_limits":serde_json::to_value(Limits::default()).unwrap(),
            "effective_window":{"from":"2026-11-04T00:00:00Z","to":"2026-11-05T00:00:00Z"},
            "tzdata_version":TZDATA_VERSION,"skipped_null_identity":3,"warnings":[]
        }
    })
}

#[test]
fn envelope_carries_effective_window_tzdata_and_skipped_null_identity() {
    let wire = envelope();
    let decoded: QueryResult = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(decoded.meta.skipped_null_identity, 3);
    assert_eq!(decoded.meta.tzdata_version, TZDATA_VERSION);
    assert_eq!(
        decoded.meta.effective_window.from.micros(),
        1_793_750_400_000_000
    );
    assert_eq!(
        decoded.meta.effective_window.to.micros() - decoded.meta.effective_window.from.micros(),
        86_400_000_000
    );
    assert!(matches!(
        decoded.rows[0][&ident("censored")],
        Value::Bool(false)
    ));
    // The cohort label keeps its explicit offset through decode and encode.
    let Value::Timestamp(cohort) = &decoded.rows[0][&ident("cohort")] else {
        panic!()
    };
    assert_eq!(cohort.offset_seconds(), 7_200);
    assert_eq!(serde_json::to_value(decoded).unwrap(), wire);
}

#[test]
fn envelope_fields_are_required_and_closed() {
    for missing in [
        "effective_window",
        "tzdata_version",
        "skipped_null_identity",
    ] {
        let mut wire = envelope();
        wire["meta"].as_object_mut().unwrap().remove(missing);
        assert!(
            serde_json::from_value::<QueryResult>(wire).is_err(),
            "{missing}"
        );
    }
    let mut wire = envelope();
    wire["meta"]["effective_window"]["extra"] = json!(1);
    assert!(serde_json::from_value::<QueryResult>(wire).is_err());
    let mut wire = envelope();
    wire["meta"]["effective_window"]["to"] = json!("not a time");
    assert!(serde_json::from_value::<QueryResult>(wire).is_err());
    let mut wire = envelope();
    wire["meta"]["skipped_null_identity"] = json!(-1);
    assert!(serde_json::from_value::<QueryResult>(wire).is_err());
    // A timestamp column rejects a malformed cell.
    let mut wire = envelope();
    wire["rows"][0]["cohort"] = json!("2026-11-02");
    assert!(serde_json::from_value::<QueryResult>(wire).is_err());
}

#[test]
fn tzdata_version_is_the_compiled_in_database_not_the_host() {
    assert_eq!(TZDATA_VERSION, chrono_tz::IANA_TZDB_VERSION);
    assert!(TZDATA_VERSION.len() >= 5, "{TZDATA_VERSION}");
}
