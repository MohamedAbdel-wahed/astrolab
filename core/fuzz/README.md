# Fuzzing the spec deserialiser and the source parsers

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

## Parser targets (Phase 2b)

`fuzz_targets/{nginx,nginx_error,laravel,jsonl,ndjson}.rs` drive the five line parsers with arbitrary bytes.
The first two input bytes are read as `max_record_bytes` (little-endian `u16`) so the size-cap
boundary is explored along with the content. Each asserts that nothing panics and that
`rows_scanned + skipped_lines` equals the independently counted number of lines.

```bash
cd core
cargo +nightly fuzz run nginx   -- -max_len=65536 -max_total_time=300
cargo +nightly fuzz run nginx_error -- -max_len=65536 -max_total_time=300
cargo +nightly fuzz run laravel -- -max_len=65536 -max_total_time=300
cargo +nightly fuzz run jsonl   -- -max_len=65536 -max_total_time=300
cargo +nightly fuzz run ndjson  -- -max_len=65536 -max_total_time=300
```

They are not gates (nightly only). The gating counterpart is `core/tests/parser_properties.rs`,
which asserts the same invariants with `proptest` on every `cargo test`. They
were first run on 2026-12-24, five minutes each: nginx 2.9 M, laravel 4.0 M, jsonl 3.6 M and ndjson
3.5 M inputs, with no finding. The first run of `spec_from_slice` found that second 60 was accepted in
any minute; `core/tests/leap_second.rs` keeps that fixed.
