//! Parquet parts: lossless round trip, and a typed error for any damaged file.

use astrolab::{
    Error,
    compact::parquet::{decode, encode, part_name},
    error::IoKind,
    ingest::WriterId,
    parsers::ndjson::EventRecord,
    spec::Ident,
    timestamp::{MAX_MICROS, MIN_MICROS, Timestamp},
};
use chrono::{DateTime, FixedOffset, NaiveDate, SecondsFormat};
use proptest::prelude::*;
use serde_json::{Map, Value, json};

fn source() -> Ident {
    Ident::new("app").unwrap()
}

fn invalid_data() -> Error {
    Error::IoError {
        source: source(),
        kind: IoKind::InvalidData,
    }
}

fn record(micros: i64, props: Value) -> EventRecord {
    EventRecord {
        ts: Timestamp::from_micros(micros).unwrap(),
        event: "order_paid".into(),
        user_id: None,
        session_id: None,
        anon_id: None,
        writer_id: None,
        ingest_seq: None,
        props: match props {
            Value::Object(map) => map,
            _ => panic!("props must be an object"),
        },
    }
}

fn round_trip(rows: &[EventRecord]) -> Vec<EventRecord> {
    let bytes = encode(&source(), rows).unwrap();
    decode(&source(), &bytes).unwrap()
}

fn sample() -> Vec<EventRecord> {
    let exact: Value =
        serde_json::from_str(r#"{"big":123456789012345678901234567890,"d":0.10}"#).unwrap();
    let mut first = record(
        MIN_MICROS,
        json!({"amount": i64::MIN, "kind": 1, "note": null, "city": "القاهرة 🚀 \u{0}\n"}),
    );
    first.user_id = Some(String::new());
    first.writer_id = Some("w1".into());
    first.ingest_seq = Some(u64::MAX);
    let mut second = record(
        MAX_MICROS,
        json!({"amount": i64::MAX, "kind": "one", "nested": {"a": [null, true, 1.5]}}),
    );
    second.event = "صفحة".into();
    second.session_id = Some("s".into());
    second.anon_id = Some("a".into());
    second.ingest_seq = Some(0);
    let third = record(-1, json!({}));
    let fourth = record(1, exact);
    vec![first, second, third, fourth]
}

#[test]
fn round_trip_keeps_every_value() {
    let rows = sample();
    let back = round_trip(&rows);
    assert_eq!(back, rows);
    assert_eq!(back[0].props["amount"].as_i64(), Some(i64::MIN));
    assert_eq!(back[1].props["amount"].as_i64(), Some(i64::MAX));
    // Null is a value; absent is not.
    assert_eq!(back[0].props.get("note"), Some(&Value::Null));
    assert_eq!(back[1].props.get("note"), None);
    assert_eq!(back[0].user_id.as_deref(), Some(""));
    assert_eq!(back[1].user_id, None);
    assert_eq!(
        back[3].props["big"].to_string(),
        "123456789012345678901234567890"
    );
}

#[test]
fn no_rows_round_trip() {
    assert_eq!(round_trip(&[]), Vec::<EventRecord>::new());
}

/// Queries see `ts` as text, so the text has to survive, not just the instant.
#[test]
fn timestamp_text_round_trips_exactly() {
    let texts = [
        "2026-11-04T09:15:00Z",
        "2026-11-04T09:15:00+00:00",
        "2026-11-04T11:15:00+02:00",
        "2026-11-04T05:45:00.000001-03:30",
        "1969-12-31T23:59:59.999999-03:30",
        "0000-01-01T23:59:00+23:59",
        "9999-12-31T00:00:00-23:59",
    ];
    let rows: Vec<EventRecord> = texts
        .iter()
        .map(|text| {
            let mut row = record(0, json!({}));
            row.ts = Timestamp::parse(text).unwrap();
            row
        })
        .collect();
    let back = round_trip(&rows);
    let written: Vec<String> = back.iter().map(|r| r.ts.to_string()).collect();
    assert_eq!(written, texts);
    assert_eq!(back, rows);
}

#[test]
fn encoding_is_deterministic() {
    assert_eq!(
        encode(&source(), &sample()).unwrap(),
        encode(&source(), &sample()).unwrap()
    );
}

#[test]
fn every_truncation_is_a_typed_error() {
    let bytes = encode(&source(), &sample()).unwrap();
    assert_eq!(decode(&source(), &bytes).unwrap().len(), 4);
    for len in 0..bytes.len() {
        assert_eq!(
            decode(&source(), &bytes[..len]),
            Err(invalid_data()),
            "truncated to {len} bytes"
        );
    }
}

#[test]
fn every_flipped_byte_is_a_typed_error() {
    let bytes = encode(&source(), &sample()).unwrap();
    assert_eq!(decode(&source(), &bytes).unwrap().len(), 4);
    for at in 0..bytes.len() {
        for mask in [0x01, 0xff] {
            let mut damaged = bytes.clone();
            damaged[at] ^= mask;
            assert_eq!(
                decode(&source(), &damaged),
                Err(invalid_data()),
                "byte {at} xor {mask:#04x}"
            );
        }
    }
}

#[test]
fn files_that_are_not_our_parts_are_typed_errors() {
    use polars::prelude::{DataFrame, NamedFrom, Series};
    use polars_io::prelude::ParquetWriter;
    let column = Series::new("x".into(), [1i64]).into();
    let mut frame = DataFrame::new(1, vec![column]).unwrap();
    let mut foreign = Vec::new();
    ParquetWriter::new(&mut foreign).finish(&mut frame).unwrap();
    for bytes in [foreign.as_slice(), b"", b"PAR1", b"PAR1garbagePAR1"] {
        assert_eq!(decode(&source(), bytes), Err(invalid_data()));
    }
}

/// A fingerprint as the manifest's raw checkpoint holds it: 64 lowercase hex characters.
fn sha(raw: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(raw)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[test]
fn part_names_are_deterministic_and_distinct() {
    let day = NaiveDate::from_ymd_opt(2026, 3, 9).unwrap();
    let writer = WriterId::new("web-1").unwrap();
    let prefix = sha(b"first file\n");
    let name = part_name(day, &writer, 0, 4096, &prefix).unwrap();
    assert_eq!(
        name,
        format!(
            "part-2026-03-09-web-1-00000000000000000000-00000000000000004096-{}.parquet",
            &prefix[..16]
        )
    );
    // The same bytes again give the same name.
    assert_eq!(
        name,
        part_name(day, &writer, 0, 4096, &sha(b"first file\n")).unwrap()
    );
    let others = [
        part_name(day.succ_opt().unwrap(), &writer, 0, 4096, &prefix),
        part_name(day, &WriterId::new("web-2").unwrap(), 0, 4096, &prefix),
        part_name(day, &writer, 1, 4096, &prefix),
        part_name(day, &writer, 0, 4097, &prefix),
    ];
    assert!(others.iter().all(|other| other.as_deref() != Some(&*name)));
}

#[test]
fn a_rotated_file_with_the_same_range_gets_a_different_name() {
    let day = NaiveDate::from_ymd_opt(2026, 3, 9).unwrap();
    let writer = WriterId::new("web-1").unwrap();
    let before = part_name(day, &writer, 0, 4096, &sha(b"before rotation\n"));
    let after = part_name(day, &writer, 0, 4096, &sha(b"after rotation\n"));
    assert!(before.is_some() && after.is_some());
    assert_ne!(before, after);
}

#[test]
fn part_names_satisfy_the_manifest_rules() {
    let writer = WriterId::new(&"w_-Z9".repeat(13)[..64]).unwrap();
    let day = NaiveDate::from_ymd_opt(9999, 12, 31).unwrap();
    let name = part_name(day, &writer, u64::MAX, u64::MAX, &sha(b"x\n")).unwrap();
    assert!(name.len() <= 255, "{}", name.len());
    assert!(!name.starts_with('.') && name.ends_with(".parquet"));
    assert!(
        name.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    );
}

#[test]
fn a_fingerprint_that_is_not_a_sha256_names_nothing() {
    let day = NaiveDate::from_ymd_opt(2026, 3, 9).unwrap();
    let writer = WriterId::new("web-1").unwrap();
    let good = sha(b"x\n");
    for bad in [
        "",
        &good[..63],
        &good.to_uppercase(),
        &format!("{}/", &good[..63]),
        &format!("{}é", &good[..62]),
    ] {
        assert_eq!(part_name(day, &writer, 0, 1, bad), None, "{bad:?}");
    }
}

fn json_value() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::from),
        any::<i64>().prop_map(Value::from),
        any::<u64>().prop_map(Value::from),
        any::<f64>()
            .prop_filter("finite", |f| f.is_finite())
            .prop_map(Value::from),
        any::<String>().prop_map(Value::from),
    ];
    leaf.prop_recursive(3, 16, 4, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..4).prop_map(Value::from),
            prop::collection::btree_map(any::<String>(), inner, 0..4)
                .prop_map(|m| Value::Object(m.into_iter().collect())),
        ]
    })
}

/// A timestamp in `Z` or in any whole-minute offset. The instant stays a day inside the range so
/// that its local rendering does too.
fn timestamp() -> impl Strategy<Value = Timestamp> {
    const DAY: i64 = 86_400_000_000;
    (
        MIN_MICROS + DAY..=MAX_MICROS - DAY,
        prop::option::of(-1439i32..=1439),
    )
        .prop_map(|(micros, offset)| {
            let Some(minutes) = offset else {
                return Timestamp::from_micros(micros).unwrap();
            };
            let zone = FixedOffset::east_opt(minutes * 60).unwrap();
            let local = DateTime::from_timestamp_micros(micros)
                .unwrap()
                .with_timezone(&zone);
            Timestamp::parse(&local.to_rfc3339_opts(SecondsFormat::Micros, false)).unwrap()
        })
}

fn event_record() -> impl Strategy<Value = EventRecord> {
    let text = || prop::option::of(any::<String>());
    (
        (timestamp(), any::<String>()),
        (text(), text(), text(), text()),
        prop::option::of(any::<u64>()),
        // A small key pool, so one name carries different types across events.
        prop::collection::btree_map("[a-c]|\\PC{0,4}", json_value(), 0..5),
    )
        .prop_map(
            |((ts, event), (user_id, session_id, anon_id, writer_id), ingest_seq, props)| {
                EventRecord {
                    ts,
                    event,
                    user_id,
                    session_id,
                    anon_id,
                    writer_id,
                    ingest_seq,
                    props: props.into_iter().collect::<Map<_, _>>(),
                }
            },
        )
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 64,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn round_trip_is_identity(rows in prop::collection::vec(event_record(), 0..8)) {
        prop_assert_eq!(round_trip(&rows), rows);
    }
}
