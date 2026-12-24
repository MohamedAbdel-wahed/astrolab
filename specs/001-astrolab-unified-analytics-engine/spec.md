# Feature Specification: Astrolab unified analytics engine

**Feature Branch**: `001-astrolab-unified-analytics-engine`
**Created**: 2026-12-04
**Status**: Phase 1 — awaiting owner approval
**Input**: Product brief: an analytics engine aggregating app events and server logs into
dashboard metrics, usable from Laravel (PHP), Laravel Rust and Laravel Go (go.laravel.com) from one
shared Rust core.

## User Scenarios & Testing *(mandatory)*

### User Story 1 — Define a report once, run it from any of three stacks (Priority: P1)

A developer declares a named report (`daily-revenue`) once as a class/struct/type, then runs it
by name with a time window, gets typed rows plus metadata, and gets the **same numbers** whether
the calling app is PHP, Rust or Go.

**Why P1**: this is the product. Without cross-stack identity, Astrolab is three analytics
libraries that happen to share a name.

**Independent Test**: run the `/spec/conformance` suite against all three adapters over the same
fixture inputs and diff the normalized outputs. Delivers value on its own: a team running a PHP
monolith and a Go service gets one definition of "revenue".

**Acceptance Scenarios**:
1. Given the `agg-daily-revenue-by-city` fixture, when the report runs through each of the three
   adapters, then all three return byte-identical normalized rows in identical order.
2. Given a report name that does not exist, when it is run, then each adapter raises its native
   "unknown report" error naming the report, and no source is opened.
3. Given a result, when a caller reads it, then they receive a typed object exposing `rows` and
   `meta` (`rows_scanned`, `skipped_lines`, `duration_ms`, `cache_hit`) — never a bare array.

### User Story 2 — Track events without slowing the request (Priority: P1)

An application calls `track()` on a hot path. It must cost under 1 ms and must never be able to
break the request it is in.

**Why P1**: an analytics call that can throw into checkout, or that adds 30 ms, gets removed by
the first on-call engineer who notices. Ingest reliability gates everything downstream.

**Independent Test**: benchmark `track()` in isolation at p99 under concurrent load; assert no
disk write occurs during the call; assert oversized/invalid input is truncated-and-warned rather
than thrown.

**Acceptance Scenarios**:
1. Given a `track()` call, when it returns, then nothing has been written to disk and p99 is
   under 1 ms; the buffer flushes once per request/worker cycle under a file lock.
2. Given an event with 10 000 properties, when tracked, then it is truncated to the configured
   maximum, a warning is recorded, and no exception reaches the caller.
3. Given a property named `event` (a reserved column), when tracked, then it is rejected with a
   clear error, because a property that shadows a reserved column would change which events
   later reports match.
4. Given a worker killed mid-cycle, when it restarts, then previously flushed events are intact
   and at most the unflushed buffer is lost.

### User Story 3 — Answer log and security questions over large files (Priority: P2)

An operator asks for the 10 slowest endpoints over 24 h of nginx logs, the error rate per
endpoint, and whether any address exceeded 20 failed logins in 10 minutes.

**Why P2**: high value and the main performance proof, but the event path (P1) is the foundation
these reuse.

**Independent Test**: run against a generated 5 GB nginx log and assert both the result and the
peak RAM / wall-clock targets.

**Acceptance Scenarios**:
1. Given 5 GB of nginx logs, when the slowest-endpoints report runs, then it completes within the
   published measured time at under 1 GB peak RAM, with endpoints normalised by config rules so
   `/users/1` and `/users/2` are one group.
2. Given a log file containing corrupt and non-UTF-8 lines, when a report runs, then it completes,
   `skipped_lines` reflects the bad lines, and no panic occurs.
3. Given `security()` with no `[security]` config, when `failedLogins()` runs, then it fails with
   `security_not_configured` naming the key — it never returns an empty result, because an empty
   security report that actually means "misconfigured" is dangerous.

### User Story 4 — Operate it safely (Priority: P2)

An operator installs the package, runs `astrolab:doctor`, schedules nightly compaction and
hourly rollups, and exports a large report through a queue.

**Why P2**: required for production use; depends on P1 existing.

**Independent Test**: on a fresh app, run install → doctor → seed data → compact → aggregate →
report, and assert `doctor` catches each misconfiguration when deliberately introduced.

**Acceptance Scenarios**:
1. Given a storage dir reachable under `public/`, when `doctor` runs, then it fails with that
   finding.
2. Given compaction interrupted mid-write, when it re-runs, then no partition is double-counted
   and no partial Parquet file is visible to readers.
3. Given a pinned engine version and a tampered downloaded binary, when verification runs, then
   it refuses to execute and says so; there is no flag to skip verification.

### Edge Cases

- A query whose group cardinality explodes → typed `limit_exceeded` *during* aggregation, never
  an OOM, and no partial rows alongside the error.
- A spec 1 MiB long → rejected on byte size before being parsed.
- A symlink inside a configured log dir pointing outside it, including one swapped between
  canonicalisation and open → containment error.
- DST transitions in a `day` bucket in a non-UTC zone → 23/25-hour buckets, which is correct.
- A field missing from every record in the window → all-null column plus a named warning, not a
  hard failure.
- An engine daemon that is down → PHP and Go fall back to the CLI; the fallback is reported in
  `meta`, not hidden.
- `sum` over zero non-null values → `null`, not `0`.

## Requirements *(mandatory)*

### Functional Requirements

- **FR-001**: Every query crosses the adapter boundary as a spec document conforming to
  `spec/v1/astrolab-spec-1.0.json`, validated against that schema and again in Rust.
- **FR-002**: Four query kinds: `aggregate`, `funnel`, `retention`, `threshold`. No caller-supplied
  SQL, expression, regex, template or callback exists anywhere in the contract.
- **FR-003**: Sources are named in config. A spec never carries a path, DSN or glob.
- **FR-004**: Supported sources: NDJSON app events (compacted to date-partitioned Parquet),
  nginx access logs, Laravel PHP app logs, generic JSON-lines app logs, and optionally
  MySQL/PostgreSQL read-only via a cargo feature.
- **FR-005**: Specs carry relative windows unresolved; the core resolves them in `time.timezone`,
  and adapters do no calendar or timezone arithmetic (decision A3).
- **FR-006**: Results are typed objects with `rows` plus `meta`, including the effective limits
  actually applied after clamping.
- **FR-007**: Six resource limits, configured with defaults, clampable downward by a caller only,
  each returning a typed error naming the limit on breach.
- **FR-008**: All three adapters expose the same concepts with idiomatic names, and pass the same
  conformance suite with identical normalized output.
- **FR-009**: Console commands `astrolab:install|make-report|compact|aggregate|prune|daemon|doctor`
  wherever the host framework supports them, with documented, justified omissions.
- **FR-010**: Compaction is idempotent via a manifest, its single commit point, recording the
  consumed offset plus a SHA-256 content fingerprint (designed, in progress), so rotation cannot cause loss or double counting.
- **FR-011**: Rollups precompute hourly/daily summaries; reports use them only when every measure
  is rollup-safe, and `meta.rollup_used` reports which path ran.
- **FR-012**: An `Astrolab::fake()` equivalent in each adapter asserts tracked events without
  touching disk.
- **FR-013**: Parsers never panic on arbitrary bytes; malformed input increments `skipped_lines`
  and the report completes.
- **FR-014**: The dashboard is read-only, can be switched off, and outside the local environment is closed
  behind a gate until the application says who may see it. No other HTTP routes exist. (Changed
  2026-12-24 at the owner's request; before, no routes existed by default.)
- **FR-015**: Error messages carry a stable machine code and never contain an absolute path,
  credential, connection string or raw row data.

### Key Entities

- **Spec** — the versioned query document; the only contract.
- **Source** — a named, config-resolved input with a parser and a base directory.
- **Report** — a named, developer-declared spec builder, discovered per adapter.
- **Result** — rows plus meta.
- **Rollup** — a precomputed summary at hourly or daily grain.
- **Checkpoint** — the compaction cursor that makes compaction idempotent.
- **Limits** — the six-value resource budget, configured and clamped.

## Success Criteria *(mandatory)*

### Measurable Outcomes

- **SC-001**: The conformance suite passes on all three adapters with zero normalized-output
  differences.
- **SC-002**: `track()` p99 under 1 ms with no disk I/O in the call.
- **SC-003**: 10 M events, daily-revenue report, under 2 s on 2 vCPU / 2 GB.
- **SC-004**: 5 GB nginx log, slowest-endpoints, under 15 s on the same hardware.
- **SC-005**: Peak RSS under 1 GB for both benchmarks.
- **SC-006**: A published pure-PHP/MySQL `GROUP BY` baseline measured on the same data, so the
  comparison is real rather than rhetorical.
- **SC-007**: Every row of the attack matrix in `docs/security-and-limits.md` has a passing test
  asserting refusal.
- **SC-008**: Fuzz targets for all parsers and the spec parser run clean, and a differential fuzz
  target proves Rust never accepts a spec the JSON Schema rejects.
- **SC-009**: All CI gates green: clippy `-D warnings`, cargo audit/deny, composer audit,
  govulncheck, fmt, and the no-shell-string grep.

**Note on SC-003 to SC-005**: these are the brief's targets. Measured on one physical core with two
threads and a 125 MB/s disk: SC-003 **on the line** (worst 1.96, 1.97 and 2.03 s cold on three
machines, compacted store), SC-005 **met** (309 MB), SC-004 **missed** (worst 40.49 s cold, 22.30 s
warm, with `timeout_ms` raised because the default 5 s refuses the query). The full figures are in the
README. Per Constitution Principle VII the miss is published as one.

## Assumptions

1. **Laravel Rust 0.x is beta** and its documented APIs may break before 1.0. Pinned and
   recorded in `docs/upstream-versions.md`. The brief's claim of a Dec 2026 release is **not
   confirmed** by the documentation, which states only a `0.x` beta series with no date.
2. **Toolchain upgrades are required**: Rust ≥ 1.99 (local 1.92.0, upgradeable to 1.100.1) and
   Go ≥ 1.27, which Laravel Go v0.5.0 needs (decision D18).
3. Laravel Rust **has no `vendor:publish` mechanism**; package config is an env-driven
   `#[derive(Section)]` struct. `astrolab:install` therefore differs by adapter, by necessity.
4. Whether Laravel Rust discovers queued jobs defined in a **dependency crate** is undocumented.
   The Rust adapter's export job depends on it; a fallback is designed.
5. Money is exact `i64` minor units, never `f64`, and is sent as a JSON string (decision D3).
6. Benchmarks will run on a VPS matching the stated shape; local hardware differs, so published
   numbers must state the machine.
