# Fuzzing the spec deserialiser

Constitution Principle VI requires a `cargo-fuzz` target for the spec parser. It lives here and
is **not** part of the gates: `cargo-fuzz` instruments the build with libFuzzer's sanitizer
coverage, which needs a **nightly** toolchain, while this repository is pinned to stable
(`rust-toolchain.toml`, Rust 1.100.1). This directory is its own Cargo workspace precisely so
`cargo test --all`, `cargo clippy --all-targets` and `cargo fmt --all` never build it, and the
pin is never touched.

The stable, **gating** counterpart is `core/tests/differential.rs`, a `proptest` differential
test that asserts the same invariant on every `cargo test`. The fuzzer is for finding what a
random generator cannot: it is coverage-guided and will, over hours, reach parser states that
the proptest corpus does not.

## What it checks

`fuzz_targets/spec_from_slice.rs`, on arbitrary bytes:

1. `astrolab::spec::from_slice` never panics, hangs or exhausts the stack.
2. **One-way differential (Principle II):** if Rust accepts the bytes, the `jsonschema` validator
   must accept the same document. A violation is a crash. The reverse direction is *not*
   asserted, because Rust may legitimately reject what the schema accepts.
3. An accepted spec re-validates, re-serialises, and parses again.

## Running it

Use the explicit `+nightly` selector. It takes precedence over `rust-toolchain.toml`, so the
repository pin is unchanged and nothing needs `rustup default` or `rustup override`.

```bash
# one-time setup (does not alter the pinned toolchain or the default toolchain)
rustup toolchain install nightly --profile minimal
cargo install cargo-fuzz --locked

# from the repository root
cd core

# seed the corpus with every valid example, every invalid example, every conformance spec and
# every JSON-profile fixture, so the fuzzer starts at the interesting boundaries
mkdir -p fuzz/corpus/spec_from_slice
cp ../spec/v1/examples/*.json ../spec/v1/examples/invalid/*.json \
   ../spec/conformance/fixtures/*/spec.json \
   ../spec/conformance/fixtures/json-profile/*.json \
   fuzz/corpus/spec_from_slice/ 2>/dev/null || true

# run; the byte ceiling matches MAX_SPEC_BYTES so the size check is not the only thing exercised
cargo +nightly fuzz run spec_from_slice -- -max_len=262144 -max_total_time=600

# when it finds something, the reproducer is written under fuzz/artifacts/spec_from_slice/
cargo +nightly fuzz run spec_from_slice fuzz/artifacts/spec_from_slice/<crash-file>
```

If `cargo fuzz` is unavailable, `cargo +nightly check --manifest-path core/fuzz/Cargo.toml`
confirms the target at least compiles.

## Turning a finding into a regression test

A crash file is raw bytes. Add it as a document under `spec/conformance/fixtures/json-profile/`
(if it is a rejected input) with a row in that directory's `README.md`, or as a case in
`core/tests/wire_profile.rs` or `core/tests/differential.rs`, so the stable gates keep it
fixed. A fuzzer-only regression is not a regression test.
