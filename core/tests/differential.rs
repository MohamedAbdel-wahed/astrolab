//! Differential property test (Constitution Principle II, VI): pseudo-random spec-shaped JSON is
//! given to both the `jsonschema` validator and the Rust parser, and the test fails if **Rust
//! ever accepts what the schema rejects**.
//!
//! The assertion is deliberately one-way. Rust may reject what the schema accepts (cross-field
//! rules, the wire profile, typing); asserting equality would be wrong and would hide nothing.
//! This test is stable-toolchain and gating. The coverage-guided counterpart is the `cargo-fuzz`
//! target in `core/fuzz/`, which needs nightly and so is not part of the gates.
//!
//! "Schema accepts" is judged on the same bytes Rust sees: the bytes are parsed with
//! `serde_json::Value` (duplicate keys keep the last, as most JSON Schema tooling does) and, if
//! that fails, the schema side counts as rejecting, because bytes no JSON parser can read are
//! not a document the schema accepts.
//!
//! One case has no schema verdict. `jsonschema` 0.41.0, a dev-dependency only, panics when it
//! compares a large integer with a number no `f64` holds (`uniqueItems` on an array with both).
//! The Rust side has to reject every such document anyway, so the invariant is still judged.
use astrolab::spec::from_slice;
use proptest::prelude::*;
use proptest::test_runner::{Config, TestCaseError, TestRunner};
use serde_json::{Map, Number, Value, json};
use std::{
    cell::Cell,
    fs,
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    path::PathBuf,
    sync::OnceLock,
};

fn spec_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../spec")
}

/// Compiled once: building the validator per case would dominate the run time.
fn validator() -> &'static jsonschema::Validator {
    static VALIDATOR: OnceLock<jsonschema::Validator> = OnceLock::new();
    VALIDATOR.get_or_init(|| {
        let document: Value = serde_json::from_slice(
            &fs::read(spec_dir().join("v1/astrolab-spec-1.0.json")).unwrap(),
        )
        .unwrap();
        jsonschema::options()
            .should_validate_formats(true)
            .build(&document)
            .unwrap()
    })
}

/// Valid documents the mutations start from: every example and every conformance fixture spec.
fn seeds() -> Vec<Value> {
    let mut out = Vec::new();
    let mut files: Vec<PathBuf> = fs::read_dir(spec_dir().join("v1/examples"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .collect();
    for entry in fs::read_dir(spec_dir().join("conformance/fixtures")).unwrap() {
        let path = entry.unwrap().path().join("spec.json");
        if path.is_file() {
            files.push(path);
        }
    }
    files.sort();
    for file in files {
        out.push(serde_json::from_slice(&fs::read(file).unwrap()).unwrap());
    }
    assert!(out.len() >= 8, "seed corpus missing");
    // Relative windows (section 16) are schema-valid, so Rust must accept them: seed one of every
    // unit, with matching and mismatching buckets, so the generator mutates around them.
    for (unit, bucket) in [
        ("minutes", "minute"),
        ("hours", "hour"),
        ("days", "day"),
        ("weeks", "week"),
        ("months", "month"),
        ("days", "none"),
        ("months", "year"),
    ] {
        out.push(json!({
            "spec_version":"1.0","source":{"kind":"events"},
            "time":{"last":{unit:3},"bucket":bucket,"timezone":"Africa/Cairo","week_start":"sunday"},
            "query":{"kind":"aggregate","select":[{"as":"n","fn":"count"}]}
        }));
    }
    out
}

fn number(text: &str) -> Value {
    Value::Number(serde_json::from_str::<Number>(text).unwrap())
}

/// Scalars chosen because they sit on a boundary of the schema, the profile, or a runtime.
fn pool() -> Vec<Value> {
    let mut pool = vec![
        Value::Null,
        json!(true),
        json!(false),
        json!(0),
        json!(1),
        json!(-1),
        json!(2),
        json!(16),
        json!(365),
        json!(86400),
        json!(1_000_000),
        json!(0.5),
        json!(0.95),
        json!(1.5),
        json!(""),
        json!("a"),
        json!("A"),
        json!("a.b"),
        json!("a..b"),
        json!("a."),
        json!(".a"),
        json!("1a"),
        json!("bucket"),
        json!("Bucket"),
        json!("step"),
        json!("censored"),
        json!("window_start"),
        json!("peak"),
        json!("UTC"),
        json!("Africa/Cairo"),
        json!("Not/AZone"),
        json!("day"),
        json!("none"),
        json!("week"),
        json!("tumbling"),
        json!("sliding"),
        json!("count"),
        json!("sum"),
        json!("avg"),
        json!("events"),
        json!("logs"),
        json!("ts"),
        json!("1.0"),
        json!("2.0"),
        json!("2026-11-04T00:00:00Z"),
        json!("2026-11-04T00:00:00+02:00"),
        json!("2026-11-04T00:00:00.1234567891Z"),
        json!("2026-11-04 00:00:00Z"),
        json!("report.csv"),
        json!("../x"),
        json!("\u{e9}"),
        json!("e\u{301}"),
        json!("x".repeat(512)),
        json!("x".repeat(513)),
        json!([]),
        json!({}),
        json!([1, "1"]),
        json!([1, 1]),
        json!(["a", "a"]),
        json!([null, true]),
        json!({"field":"city","op":"eq","value":1}),
        json!({"field":"city","op":"contains","value":1}),
        json!({"field":"city","op":"between","low":10,"high":1}),
        json!({"field":"city","op":"in","values":[1,"1"]}),
        json!({"all":[{"field":"a","op":"is_null"}]}),
        json!({"not":{"not":{"not":{"not":{"field":"a","op":"is_null"}}}}}),
        json!({"as":"bucket","fn":"count"}),
        json!({"field":"step"}),
        json!({"kind":"funnel"}),
        json!({"last":{"days":7}}),
        json!({"last":{"months":1},"bucket":"month","timezone":"America/New_York"}),
        json!({"minutes":5}),
        json!({"days":1.0}),
        json!({"days":0}),
        json!({"days":3651}),
        json!({"weeks":520}),
        json!({"days":1,"hours":1}),
        json!({"fortnights":1}),
        json!({"from":"2026-11-04T00:00:00Z","to":"2026-12-04T00:00:00Z","last":{"days":1}}),
        json!({"last":{"days":1},"from":"2026-11-04T00:00:00Z"}),
    ];
    for text in [
        "1.0",
        "-0",
        "1e3",
        "1E3",
        "1e400",
        "-1e400",
        "1e-400",
        "9007199254740992",
        "9007199254740993",
        "-9007199254740993",
        "9223372036854775807",
        "9223372036854775808",
        "18446744073709551616",
        "0.1",
        "100000000000",
        "100000000001",
    ] {
        pool.push(number(text));
    }
    pool
}

fn pointers(value: &Value, here: String, out: &mut Vec<String>) {
    out.push(here.clone());
    match value {
        Value::Object(map) => {
            for (k, v) in map {
                pointers(
                    v,
                    format!("{here}/{}", k.replace('~', "~0").replace('/', "~1")),
                    out,
                );
            }
        }
        Value::Array(items) => {
            for (i, v) in items.iter().enumerate() {
                pointers(v, format!("{here}/{i}"), out);
            }
        }
        _ => {}
    }
}

fn split(pointer: &str) -> (&str, &str) {
    pointer.rsplit_once('/').unwrap_or(("", ""))
}

const KEYS: &[&str] = &[
    "extra",
    "limit",
    "offset",
    "limits",
    "cache",
    "output",
    "filter",
    "events",
    "as",
    "field",
    "bucket",
    "timezone",
    "window_mode",
    "window_seconds",
    "within_seconds",
    "offsets",
    "max_rows_scanned",
    "timeout_ms",
    "ttl_seconds",
    "value",
    "values",
    "low",
    "high",
    "op",
    "q",
    "select",
    "group_by",
    "order_by",
    "report",
    "last",
    "name",
    "table",
    "kind",
    "from",
    "to",
    "week_start",
    "mode",
    "identity",
    "steps",
    "measure",
    "format",
    "filename",
];

#[derive(Debug, Clone)]
enum Mutation {
    Set {
        path: u32,
        value: u32,
    },
    Delete {
        path: u32,
    },
    Insert {
        path: u32,
        key: u32,
        value: u32,
    },
    Duplicate {
        path: u32,
    },
    Random {
        path: u32,
        json: Value,
    },
    /// Replaces `time` with a relative window, so relative-window validity is exercised under
    /// every other mutation. The count is deliberately allowed to leave the schema bounds.
    Relative {
        unit: u8,
        count: u32,
        bucket: u8,
        zone: u8,
    },
}

fn arb_json() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::Bool),
        any::<i64>().prop_map(|n| json!(n)),
        any::<u64>().prop_map(|n| json!(n)),
        (-1.0e6_f64..1.0e6).prop_map(|f| json!(f)),
        "[ -~]{0,12}".prop_map(Value::String),
        any::<String>().prop_map(Value::String),
    ];
    leaf.prop_recursive(3, 24, 4, |inner| {
        prop_oneof![
            proptest::collection::vec(inner.clone(), 0..4).prop_map(Value::Array),
            proptest::collection::vec(("[a-z_]{1,8}", inner), 0..4)
                .prop_map(|pairs| Value::Object(pairs.into_iter().collect::<Map<_, _>>())),
        ]
    })
}

fn arb_mutation() -> impl Strategy<Value = Mutation> {
    prop_oneof![
        4 => (any::<u32>(), any::<u32>()).prop_map(|(path, value)| Mutation::Set { path, value }),
        2 => any::<u32>().prop_map(|path| Mutation::Delete { path }),
        2 => (any::<u32>(), any::<u32>(), any::<u32>())
            .prop_map(|(path, key, value)| Mutation::Insert { path, key, value }),
        1 => any::<u32>().prop_map(|path| Mutation::Duplicate { path }),
        1 => (any::<u32>(), arb_json()).prop_map(|(path, json)| Mutation::Random { path, json }),
        3 => (any::<u8>(), 0_u32..4_000, any::<u8>(), any::<u8>())
            .prop_map(|(unit, count, bucket, zone)| Mutation::Relative { unit, count, bucket, zone }),
    ]
}

fn apply(doc: &mut Value, mutation: &Mutation, pool: &[Value]) {
    let mut all = Vec::new();
    pointers(doc, String::new(), &mut all);
    let pick = |sel: u32| all[sel as usize % all.len()].clone();
    match mutation {
        Mutation::Set { path, value } => {
            let target = pick(*path);
            if let Some(slot) = doc.pointer_mut(&target) {
                *slot = pool[*value as usize % pool.len()].clone();
            }
        }
        Mutation::Random { path, json } => {
            let target = pick(*path);
            if let Some(slot) = doc.pointer_mut(&target) {
                *slot = json.clone();
            }
        }
        Mutation::Delete { path } => {
            let target = pick(*path);
            let (parent, key) = split(&target);
            match doc.pointer_mut(parent) {
                Some(Value::Object(map)) => {
                    map.remove(&key.replace("~1", "/").replace("~0", "~"));
                }
                Some(Value::Array(items)) => {
                    if let Ok(i) = key.parse::<usize>()
                        && i < items.len()
                    {
                        items.remove(i);
                    }
                }
                _ => {}
            }
        }
        Mutation::Insert { path, key, value } => {
            let target = pick(*path);
            if let Some(Value::Object(map)) = doc.pointer_mut(&target) {
                map.insert(
                    KEYS[*key as usize % KEYS.len()].to_owned(),
                    pool[*value as usize % pool.len()].clone(),
                );
            }
        }
        Mutation::Relative {
            unit,
            count,
            bucket,
            zone,
        } => {
            const UNITS: &[&str] = &["minutes", "hours", "days", "weeks", "months", "years"];
            const BUCKETS: &[&str] = &[
                "none",
                "minute",
                "five_minutes",
                "fifteen_minutes",
                "hour",
                "day",
                "week",
                "month",
                "quarter",
                "year",
                "decade",
            ];
            const ZONES: &[&str] = &[
                "UTC",
                "Africa/Cairo",
                "America/New_York",
                "Asia/Kathmandu",
                "Not/AZone",
                "utc",
            ];
            let time = json!({
                "last": { UNITS[*unit as usize % UNITS.len()]: *count },
                "bucket": BUCKETS[*bucket as usize % BUCKETS.len()],
                "timezone": ZONES[*zone as usize % ZONES.len()],
            });
            if let Some(root) = doc.as_object_mut() {
                root.insert("time".to_owned(), time);
            }
        }
        Mutation::Duplicate { path } => {
            let target = pick(*path);
            if let Some(Value::Array(items)) = doc.pointer_mut(&target)
                && let Some(first) = items.first().cloned()
            {
                items.push(first);
            }
        }
    }
}

/// Edits applied to the serialized text, to reach what a `Value` cannot represent: duplicate
/// keys, leading zeros, comments, trailing commas, BOMs, trailing content, bad escapes.
#[derive(Debug, Clone)]
enum TextEdit {
    None,
    Insert { at: u32, snippet: u32 },
    Delete { at: u32 },
    Truncate { at: u32 },
    Append { snippet: u32 },
    DuplicateMember { at: u32 },
}

const SNIPPETS: &[&str] = &[
    ",",
    "/*c*/",
    "//c\n",
    "0",
    "00",
    "+",
    "-",
    ".",
    "e",
    "E",
    "1e400",
    "NaN",
    "Infinity",
    "-Infinity",
    "0x1F",
    " ",
    "\n",
    "\t",
    "\u{feff}",
    "\"\\ud800\"",
    "\"\\udc00\"",
    "\\u0061",
    "{}",
    "[]",
    "1.0",
    "1e3",
    "9007199254740993",
    "9223372036854775808",
    "\"",
    "\\",
    "}",
    "]",
    ",}",
    ",]",
    ":",
    "null",
    "true",
    "\u{0}",
    "\u{c}",
];

fn arb_edit() -> impl Strategy<Value = TextEdit> {
    prop_oneof![
        6 => Just(TextEdit::None),
        3 => (any::<u32>(), any::<u32>()).prop_map(|(at, snippet)| TextEdit::Insert { at, snippet }),
        1 => any::<u32>().prop_map(|at| TextEdit::Delete { at }),
        1 => any::<u32>().prop_map(|at| TextEdit::Truncate { at }),
        1 => any::<u32>().prop_map(|snippet| TextEdit::Append { snippet }),
        2 => any::<u32>().prop_map(|at| TextEdit::DuplicateMember { at }),
    ]
}

fn edit(mut bytes: Vec<u8>, edit: &TextEdit) -> Vec<u8> {
    match edit {
        TextEdit::None => {}
        TextEdit::Insert { at, snippet } => {
            let at = *at as usize % (bytes.len() + 1);
            let text = SNIPPETS[*snippet as usize % SNIPPETS.len()];
            bytes.splice(at..at, text.bytes());
        }
        TextEdit::Delete { at } => {
            if !bytes.is_empty() {
                bytes.remove(*at as usize % bytes.len());
            }
        }
        TextEdit::Truncate { at } => {
            let at = *at as usize % (bytes.len() + 1);
            bytes.truncate(at);
        }
        TextEdit::Append { snippet } => {
            bytes.extend_from_slice(SNIPPETS[*snippet as usize % SNIPPETS.len()].as_bytes());
        }
        TextEdit::DuplicateMember { at } => {
            // Repeat the text from a key start to the next comma: yields a duplicate key.
            let starts: Vec<usize> = bytes
                .windows(2)
                .enumerate()
                .filter(|(_, w)| w == b",\"")
                .map(|(i, _)| i + 1)
                .collect();
            if let Some(&start) = starts.get(*at as usize % starts.len().max(1)) {
                let end = bytes[start..]
                    .iter()
                    .position(|b| *b == b',' || *b == b'}')
                    .map_or(bytes.len(), |p| start + p);
                let member = bytes[start..end].to_vec();
                let mut insert = vec![b','];
                insert.extend_from_slice(&member);
                bytes.splice(end..end, insert);
            }
        }
    }
    bytes
}

/// Whether `value` holds a number that no finite `f64` can, such as `1e30000`.
fn holds_a_number_beyond_f64(value: &Value) -> bool {
    match value {
        Value::Number(n) => n.as_f64().is_none(),
        Value::Array(items) => items.iter().any(holds_a_number_beyond_f64),
        Value::Object(map) => map.values().any(holds_a_number_beyond_f64),
        _ => false,
    }
}

/// Runs the validator on `value`. `None` means it hit its known numeric-comparison panic on a
/// document with a number beyond `f64`; every other panic goes on and fails the test.
fn verdict(value: &Value, validate: impl FnOnce(&Value) -> bool) -> Option<bool> {
    catch_unwind(AssertUnwindSafe(|| validate(value)))
        .map_err(|panic| {
            let message = panic
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| panic.downcast_ref::<&str>().copied());
            let known = message.is_some_and(|m| m.contains("not parseable as any numeric type"));
            if !(known && holds_a_number_beyond_f64(value)) {
                resume_unwind(panic);
            }
        })
        .ok()
}

/// The schema's answer for `bytes`, or `None` where the validator has none to give.
fn schema_accepts(validator: &jsonschema::Validator, bytes: &[u8]) -> Option<bool> {
    let Ok(value) = serde_json::from_slice::<Value>(bytes) else {
        return Some(false);
    };
    verdict(&value, |v| validator.is_valid(v))
}

/// The single assertion of this file. Returns (rust_accepts, schema_accepts); the latter is
/// `None` where the validator panicked, and there Rust must have rejected.
fn check(
    validator: &jsonschema::Validator,
    bytes: &[u8],
) -> Result<(bool, Option<bool>), TestCaseError> {
    let parsed = from_slice(bytes);
    let rust = parsed.is_ok();
    let schema = schema_accepts(validator, bytes);
    prop_assert!(
        !rust || schema == Some(true),
        "PRINCIPLE II VIOLATION: Rust accepted a document the JSON Schema rejects:\n{}",
        String::from_utf8_lossy(bytes)
    );
    if let Ok(spec) = parsed {
        // An accepted spec re-validates, and its canonical re-encoding is accepted by Rust and
        // by the schema alike (in-process specs are serialised to the daemon this way).
        prop_assert!(
            spec.validate().is_ok(),
            "accepted spec failed re-validation"
        );
        let encoded = serde_json::to_vec(&spec).unwrap();
        prop_assert!(
            from_slice(&encoded).is_ok(),
            "re-encoded spec rejected: {}",
            String::from_utf8_lossy(&encoded)
        );
        prop_assert!(
            schema_accepts(validator, &encoded) == Some(true),
            "re-encoded spec rejected by the schema: {}",
            String::from_utf8_lossy(&encoded)
        );
    }
    Ok((rust, schema))
}

fn spec_shaped() -> impl Strategy<Value = (usize, Vec<Mutation>, TextEdit)> {
    (
        any::<usize>(),
        proptest::collection::vec(arb_mutation(), 0..5),
        arb_edit(),
    )
}

fn build(
    seeds: &[Value],
    pool: &[Value],
    seed: usize,
    mutations: &[Mutation],
    text: &TextEdit,
) -> Vec<u8> {
    let mut doc = seeds[seed % seeds.len()].clone();
    for mutation in mutations {
        apply(&mut doc, mutation, pool);
    }
    edit(serde_json::to_vec(&doc).unwrap(), text)
}

#[test]
fn rust_never_accepts_what_the_schema_rejects() {
    let validator = validator();
    let seeds = seeds();
    let pool = pool();
    let both = Cell::new(0_u32);
    let stricter = Cell::new(0_u32);
    let relative = Cell::new(0_u32);
    let neither = Cell::new(0_u32);
    let unjudged = Cell::new(0_u32);
    let mut runner = TestRunner::new(Config {
        cases: 6_000,
        ..Config::default()
    });
    runner
        .run(&spec_shaped(), |(seed, mutations, text)| {
            let bytes = build(&seeds, &pool, seed, &mutations, &text);
            match check(validator, &bytes)? {
                (true, Some(true)) => {
                    both.set(both.get() + 1);
                    if from_slice(&bytes).is_ok_and(|spec| {
                        matches!(spec.time.window, astrolab::spec::TimeWindow::Relative(_))
                    }) {
                        relative.set(relative.get() + 1);
                    }
                }
                (false, Some(true)) => stricter.set(stricter.get() + 1),
                (false, Some(false)) => neither.set(neither.get() + 1),
                (false, None) => unjudged.set(unjudged.get() + 1),
                (true, _) => unreachable!("check() fails the case first"),
            }
            Ok(())
        })
        .unwrap();
    // Non-vacuity: the generator must reach documents both sides accept (so the assertion has
    // teeth), documents only the schema accepts (Rust being stricter), and rejects.
    assert!(
        both.get() > 200,
        "too few jointly-accepted cases: {}",
        both.get()
    );
    assert!(
        stricter.get() > 100,
        "too few Rust-stricter cases: {}",
        stricter.get()
    );
    assert!(
        relative.get() > 100,
        "too few accepted relative-window cases: {}",
        relative.get()
    );
    assert!(
        neither.get() > 200,
        "too few rejected cases: {}",
        neither.get()
    );
    // At most 1% of the 6000 cases may go without the validator's answer.
    assert!(
        unjudged.get() <= 60,
        "too many cases without a schema verdict: {}",
        unjudged.get()
    );
}

#[test]
fn every_seed_and_every_single_text_edit_keeps_the_invariant() {
    // Exhaustive companion to the random run: each seed with each snippet inserted at every
    // byte offset. Deterministic, so a regression names the exact document.
    let validator = validator();
    for seed in seeds() {
        let base = serde_json::to_vec(&seed).unwrap();
        let (rust, schema) = check(validator, &base).unwrap();
        // Every seed is valid for both sides, relative windows included (section 16).
        assert_eq!(schema, Some(true), "seed must be schema-valid: {seed}");
        assert!(rust, "seed rejected by Rust: {seed}");
        for snippet in SNIPPETS {
            for at in (0..=base.len()).step_by(11) {
                let mut mutated = base.clone();
                mutated.splice(at..at, snippet.bytes());
                check(validator, &mutated).unwrap();
            }
        }
    }
}

proptest! {
    #![proptest_config(Config { cases: 1_500, ..Config::default() })]

    /// Fully random JSON: almost never valid, but must never be accepted by Rust alone.
    #[test]
    fn random_json_is_never_accepted_by_rust_alone(value in arb_json()) {
        let validator = validator();
        check(validator, &serde_json::to_vec(&value).unwrap())?;
    }

    /// Principle VI: the spec parser never panics on arbitrary bytes.
    #[test]
    fn arbitrary_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..2048)) {
        let _ = from_slice(&bytes);
    }

    /// Arbitrary text built from JSON-ish tokens, which reaches the scanner's deeper states.
    #[test]
    fn jsonish_token_soup_never_panics_or_over_accepts(
        tokens in proptest::collection::vec(0..SNIPPETS.len(), 0..60)
    ) {
        let text: String = tokens.iter().map(|i| SNIPPETS[*i]).collect();
        let validator = validator();
        check(validator, text.as_bytes())?;
    }
}

/// Defects this test found in Phase 2b, pinned as deterministic regressions. Each of these
/// documents is REJECTED by the schema and was ACCEPTED by Rust before the fix.
#[test]
fn regressions_found_by_the_differential_test() {
    let validator = validator();
    let base =
        fs::read_to_string(spec_dir().join("v1/examples/nginx-slowest-endpoints.json")).unwrap();
    let base: Value = serde_json::from_str(&base).unwrap();
    let mut cases: Vec<(&str, Value)> = Vec::new();
    // serde fills a struct from a positional array.
    let mut doc = base.clone();
    doc["time"] = json!(["2026-12-03T00:00:00Z", "2026-12-04T00:00:00Z"]);
    cases.push(("struct as positional array: time", doc));
    let mut doc = base.clone();
    doc["query"]["select"][1] = json!(["requests"]);
    cases.push(("struct as positional array: measure", doc));
    let mut doc = base.clone();
    doc["query"]["group_by"][0] = json!(["path"]);
    cases.push(("struct as positional array: dimension", doc));
    let mut doc = base.clone();
    doc["source"] = json!(["logs", "nginx"]);
    cases.push(("struct as positional array: source", doc));
    // serde resolves an enum tag by variant index when given an integer.
    let mut doc = base.clone();
    doc["query"]["select"][1]["fn"] = json!(0);
    cases.push(("integer enum tag: fn", doc));
    let mut doc = base.clone();
    doc["query"]["kind"] = json!(0);
    cases.push(("integer enum tag: kind", doc));
    let mut doc = base.clone();
    doc["source"]["kind"] = json!(1);
    cases.push(("integer enum tag: source kind", doc));
    let mut doc = base.clone();
    doc["time"]["bucket"] = json!(0);
    cases.push(("integer enum value: bucket", doc));
    for (name, doc) in cases {
        let bytes = serde_json::to_vec(&doc).unwrap();
        assert_eq!(
            schema_accepts(validator, &bytes),
            Some(false),
            "{name}: schema should reject"
        );
        assert!(
            from_slice(&bytes).is_err(),
            "{name}: Rust accepted what the schema rejects"
        );
    }
    let mut doc = base;
    doc["query"]["select"][0]["q"] = number("1e-400");
    let bytes = serde_json::to_vec(&doc).unwrap();
    assert_eq!(schema_accepts(validator, &bytes), Some(false));
    assert!(from_slice(&bytes).is_err(), "q=1e-400 is 0 as a double");
    doc["query"]["select"][0]["q"] = number("0.99999999999999999999");
    let bytes = serde_json::to_vec(&doc).unwrap();
    assert_eq!(schema_accepts(validator, &bytes), Some(false));
    assert!(from_slice(&bytes).is_err(), "q=0.999..9 is 1 as a double");
    doc["query"]["select"][0]["q"] = number("0.95");
    assert!(from_slice(&serde_json::to_vec(&doc).unwrap()).is_ok());
}

/// A case the random run produced once: the text edit drops `1e3` inside one of three large
/// integers in an array the schema requires to be unique. It fails the same way every time.
#[test]
fn the_case_the_validator_cannot_judge_is_rejected_by_rust() {
    let array = json!([
        1_000_000_000_000_000_000_u64,
        1_000_000_000_000_000_001_u64,
        100_000_000_001_000_001_u64
    ]);
    let bytes = build(
        &seeds(),
        &pool(),
        usize::try_from(9_586_461_037_859_969_128_u64).unwrap(),
        &[
            Mutation::Set {
                path: 3_126_267_300,
                value: 2_810_007_146,
            },
            Mutation::Random {
                path: 2_671_586_534,
                json: array,
            },
            Mutation::Delete {
                path: 1_503_810_589,
            },
        ],
        &TextEdit::Insert {
            at: 2_817_136_510,
            snippet: 3_585_841_687,
        },
    );
    // Rust's parser runs outside any `catch_unwind`: a panic of its own would fail here.
    assert!(from_slice(&bytes).is_err());
    // Turns red once the validator answers: remove the work-around then.
    assert_eq!(schema_accepts(validator(), &bytes), None);
    assert_eq!(check(validator(), &bytes).unwrap(), (false, None));
}

#[test]
#[should_panic(expected = "some other failure")]
fn an_unknown_validator_panic_still_fails_the_test() {
    let huge: Value = serde_json::from_str("[1e400]").unwrap();
    let _ = verdict(&huge, |_| panic!("some other failure"));
}

#[test]
#[should_panic(expected = "not parseable")]
fn the_known_panic_on_ordinary_numbers_still_fails_the_test() {
    let _ = verdict(&json!([1]), |_| {
        panic!("Right is not parseable as any numeric type")
    });
}
