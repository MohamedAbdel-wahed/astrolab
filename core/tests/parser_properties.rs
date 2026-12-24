//! Gating property tests for the four parsers (Constitution VI). The `cargo-fuzz` targets in
//! `core/fuzz/` explore the same invariants coverage-guided, but need nightly and are not part of
//! the gates; these run on every `cargo test`.
//!
//! Invariants, for arbitrary bytes and arbitrary `max_record_bytes`:
//!
//! 1. no parser panics;
//! 2. `rows_scanned + skipped_lines == lines read`, where "lines read" is counted independently of
//!    the code under test (`\n` count plus a non-empty unterminated tail);
//! 3. every counter is consistent (`oversize_lines <= skipped_lines`);
//! 4. a record is handed to the sink exactly `rows_scanned` times and is never partial.
use astrolab::{
    config::EndpointFallback,
    parsers::{
        LineParser, MoneyPolicy, ParseStats, count_lines,
        jsonl::{JsonlFieldMap, JsonlParser},
        laravel::LaravelParser,
        ndjson::NdjsonParser,
        nginx::NginxParser,
        nginx_error::NginxErrorParser,
        parse_bytes,
    },
    redact::{IncomingEvent, Redactor},
};
use proptest::prelude::*;

const NGINX: &str = r#"192.0.2.12 - alice [03/Dec/2026:10:02:00 +0200] "GET /users/42?x=1 HTTP/1.1" 200 514 "-" "Mozilla/5.0" 0.600"#;
const NGINX_ERROR: &str = r#"2026/12/24 10:07:58 [error] 1234#1234: *56 connect() failed (111: Connection refused) while connecting to upstream, client: 203.0.113.20, server: shop.test, request: "POST /checkout HTTP/1.1", upstream: "fastcgi://127.0.0.1:9000", host: "shop.test", referrer: "https://shop.test/cart""#;
const LARAVEL: &str = r#"[2026-12-04 09:30:17] production.ERROR: Login failed {"outcome":"failed","user":{"id":7}} []"#;
const JSONL: &str = r#"{"ts":"2026-12-04T09:30:17Z","level":"INFO","channel":"app","message":"m","context":{"a":1},"x":2}"#;
const EVENT: &str = r#"{"ts":"2026-11-04T09:15:00Z","event":"order_paid","user_id":"u1","city":"Cairo","amount":10000,"ingest_seq":3}"#;

fn parsers() -> (NginxParser, LaravelParser, JsonlParser, NdjsonParser) {
    (
        NginxParser::new(Vec::new(), EndpointFallback::Other).unwrap(),
        LaravelParser::new("Africa/Cairo", MoneyPolicy::none()).unwrap(),
        JsonlParser::new(JsonlFieldMap::default(), MoneyPolicy::none()),
        NdjsonParser::new(MoneyPolicy::none()),
    )
}

fn nginx_error() -> NginxErrorParser {
    NginxErrorParser::new("Africa/Cairo", Vec::new(), EndpointFallback::Path).unwrap()
}

fn check<P: LineParser>(parser: &P, data: &[u8], max: u64) -> ParseStats {
    let mut delivered = 0u64;
    let stats = parse_bytes(data, parser, max, |_| delivered += 1)
        .expect("no money policy is configured, so no parser may return an error");
    assert_eq!(stats.rows_scanned + stats.skipped_lines, count_lines(data));
    assert_eq!(stats.lines_read(), count_lines(data));
    assert_eq!(delivered, stats.rows_scanned);
    assert!(stats.oversize_lines <= stats.skipped_lines);
    stats
}

fn run_all(data: &[u8], max: u64) {
    let (nginx, laravel, jsonl, ndjson) = parsers();
    check(&nginx, data, max);
    check(&laravel, data, max);
    check(&jsonl, data, max);
    check(&ndjson, data, max);
    check(&nginx_error(), data, max);
}

/// A valid seed line with random byte-level damage: deletions, insertions, replacements, so the
/// parsers are driven deep into their states rather than failing on the first byte.
fn mutated(seed: &'static str) -> impl Strategy<Value = Vec<u8>> {
    prop::collection::vec((any::<u16>(), 0u8..3, any::<u8>()), 0..12).prop_map(move |edits| {
        let mut bytes = seed.as_bytes().to_vec();
        for (at, op, byte) in edits {
            if bytes.is_empty() {
                break;
            }
            let i = usize::from(at) % bytes.len();
            match op {
                0 => {
                    bytes.remove(i);
                }
                1 => bytes.insert(i, byte),
                _ => bytes[i] = byte,
            }
        }
        bytes
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(400))]

    #[test]
    fn arbitrary_bytes_never_panic_and_the_invariant_holds(
        data in prop::collection::vec(any::<u8>(), 0..4096),
        max in prop_oneof![Just(0u64), 1u64..64, Just(1_048_576u64)],
    ) {
        run_all(&data, max);
    }

    #[test]
    fn newline_heavy_bytes_hold_the_invariant(
        data in prop::collection::vec(prop_oneof![Just(b'\n'), Just(b'\r'), Just(b'{'), Just(b'['), Just(b'"'), any::<u8>()], 0..2048),
        max in 0u64..200,
    ) {
        run_all(&data, max);
    }

    #[test]
    fn damaged_valid_lines_never_panic(
        n in mutated(NGINX), l in mutated(LARAVEL), j in mutated(JSONL), e in mutated(EVENT), r in mutated(NGINX_ERROR),
        max in 16u64..4096,
    ) {
        let (nginx, laravel, jsonl, ndjson) = parsers();
        let join = |line: Vec<u8>| { let mut v = line; v.push(b'\n'); v.extend_from_slice(NGINX.as_bytes()); v };
        check(&nginx, &join(n), max);
        check(&laravel, &join(l), max);
        check(&jsonl, &join(j), max);
        check(&ndjson, &join(e), max);
        check(&nginx_error(), &join(r), max);
    }

    #[test]
    fn a_giant_line_is_bounded_by_max_record_bytes(extra in 1usize..200_000) {
        let (nginx, ..) = parsers();
        let cap = NGINX.len() as u64;
        let mut data = vec![b'x'; NGINX.len() + extra];
        data.extend_from_slice(b"\n");
        data.extend_from_slice(NGINX.as_bytes());
        data.extend_from_slice(b"\n");
        let stats = check(&nginx, &data, cap);
        prop_assert_eq!(stats.oversize_lines, 1);
        prop_assert_eq!(stats.rows_scanned, 1);
    }

    #[test]
    fn valid_lines_parse_at_every_size_cap_at_or_above_their_length(pad in 0usize..64) {
        let (nginx, laravel, jsonl, ndjson) = parsers();
        for (line, which) in [(NGINX, 0), (LARAVEL, 1), (JSONL, 2), (EVENT, 3), (NGINX_ERROR, 4)] {
            let data = format!("{line}\n");
            let max = (line.len() + pad) as u64;
            let stats = match which {
                0 => check(&nginx, data.as_bytes(), max),
                1 => check(&laravel, data.as_bytes(), max),
                2 => check(&jsonl, data.as_bytes(), max),
                3 => check(&ndjson, data.as_bytes(), max),
                _ => check(&nginx_error(), data.as_bytes(), max),
            };
            prop_assert_eq!(stats.rows_scanned, 1, "{}", line);
            // One byte below the line's own length it must be refused, never truncated into a row.
            let below = check(&nginx, data.as_bytes(), (line.len() as u64).saturating_sub(1));
            prop_assert_eq!(below.oversize_lines, 1);
        }
    }

    #[test]
    fn redaction_never_panics_on_arbitrary_unicode(
        values in prop::collection::vec(".{0,200}", 0..8),
        at in prop::collection::vec(prop_oneof![Just('@'), Just('.'), Just('+'), Just('1'), Just(' '), any::<char>()], 0..300),
    ) {
        let config = astrolab::config::Config::default();
        let key = astrolab::redact::HashKey::from_bytes(&[9u8; 32]).unwrap();
        let clock = astrolab::clock::FixedClock::from_micros(0);
        for redactor in [
            Redactor::new(&config, "events", None).unwrap(),
            Redactor::new(&config, "events", Some(key)).unwrap(),
        ] {
            let mut props = serde_json::Map::new();
            for (i, v) in values.iter().enumerate() {
                props.insert(format!("p{i}"), serde_json::Value::String(v.clone()));
            }
            props.insert("ip".into(), serde_json::Value::String(at.iter().collect()));
            props.insert("note".into(), serde_json::Value::String(at.iter().collect()));
            let event = IncomingEvent {
                event: "e".into(),
                user_id: Some(at.iter().collect()),
                properties: props,
                ..IncomingEvent::default()
            };
            let prepared = redactor.prepare(event, &clock).unwrap().unwrap();
            for v in prepared.properties.values() {
                if let Some(s) = v.as_str() {
                    prop_assert!(s.len() <= 1024);
                }
            }
        }
    }
}
