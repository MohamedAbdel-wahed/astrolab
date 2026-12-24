# Astrolab Constitution

Astrolab is a high-performance analytics engine that aggregates app events and server logs
into dashboard metrics. One shared Rust core serves three ecosystems: Laravel (PHP),
Laravel Rust, and Laravel Go (go.laravel.com).

## Core Principles

### I. One Core, Three Thin Adapters (NON-NEGOTIABLE)

All parsing, validation, planning, and aggregation logic lives in the `astrolab` Rust core
crate. Adapters translate idiomatic language calls into a spec document and translate result
documents back into language-native types. An adapter MUST NOT contain aggregation logic,
field-name validation, path resolution, or limit enforcement.

**Approved exception (owner, 2026-12-04, Deviation 2):** `errorRate()` divides two
engine-returned columns adapter-side. This is the single permitted piece of adapter arithmetic;
it exists because the spec contains no expressions by design. Any further adapter arithmetic
requires a new written exception.

Rationale: three implementations of the same arithmetic is three sets of bugs and three
different answers. Logic duplicated into an adapter is a conformance failure by construction.

### II. The Spec Is the Only Contract

Callers never pass SQL, expressions, file paths, or closures. Every query crosses the
boundary as a spec document. The JSON Schema in `/spec` is the published, language-independent
gate; **Rust is the authority**, via `#[serde(deny_unknown_fields)]` plus an explicit semantic
validation stage.

The invariant is **one-way, not equality**: *Rust must never accept a spec the JSON Schema
rejects.* Rust **may** reject a spec the schema accepts, because standard JSON Schema cannot
express cross-field semantics — `from < to`, `order_by` naming a declared column, output-name
uniqueness and reserved-name collisions, operator/type compatibility, timezone existence. A
differential fuzz target asserts that one direction and nothing more.

This is why the in-process adapter path, which validates in Rust alone, is sound: Rust is the
stricter side. It would be unsound if the schema were the authority. Semantic validation is a
named, tested stage — not an informal "Rust is a bit stricter".

The spec is versioned. A change that would reject a previously valid spec, or change the
result of one, is a MAJOR spec version bump and requires new conformance fixtures.

### III. Identical Results Across Adapters (NON-NEGOTIABLE)

Every adapter runs the same conformance suite from `/spec/conformance`, over the same input
fixtures, and must produce byte-identical normalized output. Identity covers row order,
numeric representation, null handling, and timezone bucketing — not merely "the same numbers."

"Identical" means identical **after normalization**: integers and money compare exactly,
floats within the declared tolerance in `spec/v1/semantics.md §6`. It does not mean
byte-identical JSON, which no three runtimes can promise.

A feature does not exist until it has a conformance fixture. An adapter that cannot pass a
fixture is not released with a partial implementation; it reports the capability as
unsupported and the fixture is marked as such explicitly in the manifest.

### IV. Deny by Default

Security posture is allowlist-only, enforced in the engine, never in the caller:

- Field names must match `^[a-zA-Z_][a-zA-Z0-9_.]{0,63}$`; an optional config allowlist
  narrows further.
- Sources are named in config. Paths are canonicalized and rejected outside configured base
  dirs, including traversal and symlink escape.
- Database access is read-only credentials, parameterized queries, configured tables and
  columns only.
- The dashboard is the only thing served over HTTP. It is read-only, one setting removes it, and outside
  the local environment nobody gets in until the application names who may.
- Unknown fields, oversized specs, and unknown spec versions are rejected, not ignored.

Every limit has a configured default and returns a typed, actionable error on breach. An OOM,
a panic, or a hang in place of a limit error is a release blocker, not a performance issue.
Output caps (result rows, group cardinality) do not bound accumulated state or planning work,
so `max_distinct_states` and `max_partitions_scanned` exist alongside them.

**Approved deviation (owner, 2026-12-04, decision D6):** the Laravel Rust adapter links the
core in-process by requirement, where a timeout is cooperative, memory accounting is advisory,
and the engine's concurrency semaphore does not apply. This is an accepted, documented
weakening of this principle for that one deployment, with the daemon available as the
hard-limit path. It is approved, not merely disclosed.

### V. Errors Are Safe and Typed

No error message may contain an absolute path, a credential, a connection string, or raw
row data. Errors carry a stable machine-readable code plus a human message built only from
safe components (source name, limit name, limit value, field name). Adapters map codes to
language-native exception/error types; they do not string-match messages.

### VI. Test-First, Proven by Fuzzing (NON-NEGOTIABLE)

Order of work for every parser and aggregation: conformance fixture → failing test →
implementation. Additionally:

- Every log/event parser and the spec parser have a `cargo-fuzz` target. Parsers must never
  panic on arbitrary bytes; malformed input increments `skipped_lines` and continues.
- Property tests (proptest) cover parser round-trips and aggregation invariants.
- `#![forbid(unsafe_code)]` in the core. No exceptions.

### VII. Measured, Not Claimed

Performance targets are claims until a committed benchmark produces a number on the stated
hardware (2 vCPU / 2 GB). The README reports actual measured numbers with the machine and
dataset described, alongside a pure-PHP/MySQL `GROUP BY` baseline. A target that is not met
is published as not met, with the real number. Unmeasured targets are labeled unmeasured.

### VIII. Pinned, Verified Dependencies

Upstream APIs that post-date the implementer's knowledge (Laravel Rust, Laravel Go) are read
from their official documentation before code is written, never recalled. The exact version
read is pinned and recorded in `/docs/upstream-versions.md` together with the date and the
doc URL. Release binaries are fetched over HTTPS from this repository's GitHub Releases at a
pinned version, verified by SHA256 and signature, and never auto-updated.

## Security Requirements

Non-negotiable, verified by test, not by review alone:

1. No shell string construction anywhere. Process invocation passes an argument array; the
   spec travels over stdin or a socket, never argv.
2. Daemon socket is mode 0600, owned by the app user. Event and Parquet files are 0640 and
   live outside any web-served directory.
3. Ingest-time privacy: configurable redaction/hashing of IPs, emails, and phone numbers;
   property allowlist; enforced maximum properties per event and maximum value length.
4. Supply chain gates in CI: `cargo audit`, `cargo deny`, `clippy -D warnings`,
   `composer audit`, `govulncheck`, and the fuzz corpus. A failing gate blocks merge.
5. Every security control has a test that demonstrates the attack is refused — traversal,
   symlink escape, unknown field, oversized spec, cardinality bomb, concurrent-query flood.

## Development Workflow

Phases are approved by the project owner in sequence and work does not run ahead of
approval. Within a phase:

1. Opus plans, writes the brief, and reviews. Implementation is delegated.
2. Implementers (Sonnet subagents, Codex CLI) work from a written brief containing the
   actual gate commands. An implementer's self-report is never trusted: the orchestrator
   re-runs every gate and reads the diff before landing.
3. Gates for every change: `cargo clippy --all-targets -- -D warnings`, `cargo test`,
   `cargo fmt --check`, plus the adapter's own gates for adapter changes.
4. Scope creep is reported, not absorbed. Work that requires exceeding the brief stops and
   asks.

## Governance

This constitution supersedes convenience. Where a principle and a deadline conflict, the
principle wins or the scope shrinks — never the principle.

- Amendments require: the amendment text, its rationale, and the version bump, recorded in
  this file's version line.
- Versioning: MAJOR for removing or redefining a principle; MINOR for adding a principle or
  materially expanding one; PATCH for clarification.
- **Spec versioning applies from the 1.0 freeze**, which occurs when Phase 2 lands a passing
  conformance suite. Until that moment `1.0` is an unreleased draft and may change without a
  bump; `spec/v1/CHANGELOG.md` records every such change. After the freeze, Principle II's
  versioning rules bind absolutely.
- Compliance review: every phase hand-off states, per principle, whether the delivered work
  complies, and names any accepted deviation explicitly. Silence is not compliance.
- Any deviation from Principles I, III, IV, or VI requires the project owner's explicit
  written approval in the phase hand-off.

**Version**: 1.2.0 | **Ratified**: 2026-12-04 | **Last Amended**: 2026-12-24

<!-- 1.1.0: adversarial review of the Phase 1 design (Codex, 2026-12-04) found that Principle II
     as written ("both validations must agree") contradicted the actual design, in which Rust is
     deliberately stricter and the in-process path validates in Rust alone. Principle II now
     states the one-way invariant. Principle III's "byte-identical" was unachievable across three
     runtimes and now reads "identical after normalization". Principles I and IV record the two
     owner-approved deviations explicitly, since disclosure is not approval. -->

<!-- 1.1.1: owner decision D18 (2026-12-22): Astrolab serves exactly the three official Laravels.
     The introduction and Principle VIII now name Laravel Go instead of Goravel and plain Go.
     PATCH: a clarification of the targets; no principle is added, removed or redefined. -->

<!-- 1.2.0: the owner asked on 2026-12-24 for a dashboard that every application gets, in the way of
     Laravel Telescope. The rule "No HTTP routes exist unless explicitly enabled, and then only behind a
     gate" now allows a read-only dashboard that is there by default and closed outside the local
     environment. MINOR: it changes one security rule; no principle is removed. -->
