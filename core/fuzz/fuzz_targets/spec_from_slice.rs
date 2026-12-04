//! Coverage-guided fuzzing of the spec deserialiser (Constitution Principle VI).
//!
//! Two properties are checked on arbitrary bytes:
//!
//! 1. `from_slice` never panics, hangs or overflows the stack (a panic is a libFuzzer crash).
//! 2. The one-way differential invariant of Principle II: if Rust accepts the bytes, the JSON
//!    Schema must accept the same document. The reverse is deliberately NOT asserted; Rust may
//!    reject what the schema accepts.
//!
//! Run it on a nightly toolchain, see `core/fuzz/README.md`. The stable, gating counterpart is
//! `core/tests/differential.rs`.
#![no_main]

use libfuzzer_sys::fuzz_target;
use std::sync::OnceLock;

const SCHEMA: &str = include_str!("../../../spec/v1/astrolab-spec-1.0.json");

fn validator() -> &'static jsonschema::Validator {
    static VALIDATOR: OnceLock<jsonschema::Validator> = OnceLock::new();
    VALIDATOR.get_or_init(|| {
        let document: serde_json::Value = serde_json::from_str(SCHEMA).expect("schema is JSON");
        jsonschema::options()
            .should_validate_formats(true)
            .build(&document)
            .expect("schema compiles")
    })
}

fuzz_target!(|data: &[u8]| {
    let Ok(spec) = astrolab::spec::from_slice(data) else {
        return;
    };
    // Rust accepted: the same bytes must be a document the schema accepts. Bytes that no JSON
    // parser can read are not a document the schema accepts, so that is a violation too.
    let value: serde_json::Value =
        serde_json::from_slice(data).expect("Rust accepted bytes that serde_json cannot parse");
    assert!(
        validator().is_valid(&value),
        "Principle II violation: Rust accepted a document the JSON Schema rejects"
    );
    // An accepted spec must stay accepted when re-checked and when re-serialised.
    spec.validate().expect("an accepted spec must re-validate");
    let encoded = serde_json::to_vec(&spec).expect("an accepted spec must serialise");
    astrolab::spec::from_slice(&encoded).expect("a serialised accepted spec must parse again");
});
