# Astrolab architecture

One Rust core. Three adapters. The core holds every decision; adapters translate.

## Monorepo layout

```
astrolab/
├── spec/                                 # The contract. Language-independent.
│   ├── v1/
│   │   ├── astrolab-spec-1.0.json        # JSON Schema (draft 2020-12), closed
│   │   ├── astrolab-result-1.0.json      # Result + meta envelope schema
│   │   ├── astrolab-protocol-1.json      # Daemon wire protocol envelope
│   │   ├── examples/                     # Valid specs, one per documented API call
│   │   │   └── invalid/                  # Specs that MUST be rejected, with reasons
│   │   └── CHANGELOG.md
│   └── conformance/
│       ├── README.md                     # Fixture format
│       ├── manifest.toml                 # Fixture list + capability tags
│       └── fixtures/<name>/{spec.json,input/,expected.json,fixture.toml}
│
├── core/                                 # crate `astrolab` — pure library
│   ├── src/
│   │   ├── lib.rs                        # #![forbid(unsafe_code)]
│   │   ├── spec/                         # serde types, deny_unknown_fields, validation
│   │   ├── config/                       # typed config, allowlists, limit maxima
│   │   ├── sources/                      # events (NDJSON/Parquet), nginx, app logs, sql
│   │   ├── parsers/                      # line parsers; never panic, count skips
│   │   ├── plan/                         # spec -> Polars LazyFrame plan
│   │   ├── exec/                         # aggregate | funnel | retention | threshold
│   │   ├── rollup/                       # hourly/daily summaries + checkpointing
│   │   ├── limits/                       # timeout, memory, rows, cardinality, concurrency
│   │   ├── paths.rs                      # canonicalisation + base-dir containment
│   │   ├── redact.rs                     # ingest-time IP/email/phone redaction
│   │   ├── result.rs                     # typed rows + meta
│   │   └── error.rs                      # stable codes, leak-free messages
│   ├── fuzz/                             # cargo-fuzz targets (parsers + spec)
│   ├── benches/                          # criterion
│   └── tests/conformance.rs              # runs /spec/conformance
│
├── engine/                               # crate `astrolab-engine`, binary `astrolab`
│   └── src/
│       ├── main.rs
│       ├── cli/                          # batch mode: query, compact, aggregate, prune, doctor
│       └── daemon/                       # Unix socket, length-prefixed JSON, versioned
│
├── adapters/
│   ├── laravel-php/                      # composer mohamedabdel-wahed/laravel-astrolab, ns Astrolab\
│   │   ├── src/{Astrolab.php,Report.php,Query.php,Client/,Commands/,Jobs/,Support/}
│   │   ├── config/astrolab.php
│   │   └── tests/                        # Pest
│   ├── laravel-rust/                     # crate `laravel-astrolab` — core IN-PROCESS
│   │   └── src/{lib.rs,provider.rs,config.rs,report.rs,commands/,jobs/}
│   └── go/                               # module github.com/MohamedAbdel-wahed/laravel-astrolab/adapters/go
│       ├── *.go                          # package astrolab: the Laravel Go package and the
│       │                                 # client it is built on
│       └── astrolabtest/                 # fake for application tests
│
├── examples/laravel-demo/                # a Laravel app with a page of its own (docs/TRY-IT.md)
├── docs/
└── .github/workflows/
```

### Why these boundaries

`/spec` is a sibling of the code, not a child of the core, because all four consumers (core,
three adapters) are equal clients of it. If it lived under `core/`, the Go and PHP adapters
would be importing from a Rust crate's directory, and the contract would quietly become
"whatever the Rust side does".

`core` is a library with no side effects beyond reading configured sources. It opens no
sockets, spawns no processes, writes no files except exports the spec asked for. That is what
makes it safe to link in-process for the Laravel Rust adapter.

`engine` owns all I/O and all enforcement that needs a process boundary: the socket, its
permissions, the concurrency semaphore, the timeout watchdog.

## How each adapter reaches the core

| Adapter | Transport | Process model |
| --- | --- | --- |
| Laravel PHP | Unix socket to `astrolab` daemon; falls back to `proc_open` of the CLI with args as an **array** and the spec on **stdin** | separate process |
| Laravel Rust | **In-process** `astrolab` crate call. No subprocess, no socket. | same process |
| Laravel Go | Unix socket to the daemon; falls back to `exec.Command` with args as a slice, spec on stdin | separate process |

The Laravel Rust adapter being in-process is the one asymmetry in the design, and it has a
consequence worth stating plainly: **limits that the engine enforces with a process boundary
cannot be enforced the same way in-process.** A timeout becomes a cooperative cancellation
token checked by the Polars streaming loop; a memory cap becomes a configured Polars memory
budget plus an allocator-level accounting check, not an OS-level ceiling. The in-process path
therefore carries a documented, tested caveat rather than a false claim of equivalence. See
`docs/security-and-limits.md`.

## Daemon protocol

Unix domain socket, path from config, created `0600` and owned by the app user. The socket
file is unlinked and recreated on start; a stale socket from a dead process is replaced only
after a connect attempt proves nothing is listening.

Framing: `u32` big-endian byte length, then that many bytes of UTF-8 JSON. One frame per
message. Request frames are capped at **256 KiB** and the engine closes the connection on a
longer declared length without reading the body. Response frames are capped at the configured
`max_response_bytes`; a result that would exceed it returns a `result_too_large` error naming
the limit, never a truncated body.

```jsonc
// request
{ "protocol_version": 1, "id": "01JF…", "op": "query", "payload": { /* a spec document */ } }
// success
{ "protocol_version": 1, "id": "01JF…", "ok": true,  "result": { "rows": [ … ], "meta": { … } } }
// failure
{ "protocol_version": 1, "id": "01JF…", "ok": false, "error": { "code": "limit_exceeded",
    "message": "query exceeded max_group_cardinality (100000)", "details": { "limit": "max_group_cardinality", "value": 100000 } } }
```

`op` is a closed enum: `query`, `entries` (`log-entries.md`), `export`, `ingest`, `compact`, `aggregate`, `prune`, `ping`,
`version`.

### Why `ingest` exists

`track()` buffers in memory and flushes once per request/worker cycle. The flush cannot write
NDJSON directly from PHP or Go: ingest-time redaction, the property allowlist and the
per-event size caps are **core** responsibilities (Principle I), and raw PII must never reach
disk. An adapter writing the file itself would mean three implementations of redaction — and
the first bug would land unredacted PII permanently.

So a flush sends an `ingest` frame carrying the buffered batch, and the core redacts, validates
and appends. The CLI fallback is `astrolab ingest` reading NDJSON on stdin — one process per
flush, not per event, so the sub-millisecond `track()` budget is unaffected.

**If neither transport is available, the batch is dropped and a warning is logged.** It is not
spooled unredacted to be processed later: losing analytics events is recoverable, and writing
unredacted PII to disk is not.
`protocol_version` is independent of the spec version: the protocol describes the envelope,
the spec describes the question. A client sending an unknown `protocol_version` gets a
`protocol_version_unsupported` error listing the versions the daemon speaks, and the
connection closes. There is no negotiation-by-guessing.

## Result envelope

Every adapter returns a typed object, never a bare array:

```jsonc
{
  "rows": [ { "bucket": "2026-11-04T00:00:00Z", "city": "Cairo", "amount_sum": "1845000" } ],
  "meta": {
    "spec_version": "1.0",
    "columns": [
      { "name": "bucket",     "type": "timestamp" },
      { "name": "city",       "type": "string" },
      { "name": "amount_sum", "type": "money", "currency": "EGP", "scale": 2 }
    ],
    "engine_version": "0.1.0",
    "rows_scanned": 1048576,
    "skipped_lines": 3,
    "duration_ms": 412,
    "cache_hit": false,
    "partitions_scanned": 31,
    "rollup_used": "daily",
    "truncated": false,
    "effective_limits": { "max_result_rows": 10000, "timeout_ms": 5000 },
    "effective_window": { "from": "2026-11-04T00:00:00Z", "to": "2026-12-04T00:00:00Z" },
    "tzdata_version": "2026b",
    "skipped_null_identity": 0,
    "warnings": []
  }
}
```

`effective_window` is the range actually scanned, which is **not always** the spec's
`time.from`/`time.to` — and for a relative window (`{"last":{"days":30}}`) the spec carries no
instants at all, so this is the only place the answered range appears: a funnel reads up to `within_seconds` past `time.to` so the tail of the
window is not under-reported (decision D11/A2), and a relative window is floored to the cache
granularity (A3). Reporting it means a caller can always tell what question was really answered.
`tzdata_version` is the pinned database the core bucketed with (D16), so two results can be
compared with confidence.

`columns` declares every column's type, so an adapter converts by declared type rather than
guessing from a value's shape. Money columns are exact integer minor units carried as JSON
**strings** — a bare JSON number would be decoded into `float64` by Go's `encoding/json` and
silently lose precision above 2^53, which is exactly the error exact-integer money exists to
prevent. The in-process Laravel Rust path never serialises and carries `i64` directly. See
`spec/v1/semantics.md §11`.

`effective_limits` reports what the engine actually applied after clamping the caller's
request to config. A caller that asked for more than config allows learns so from the result
rather than silently receiving a different answer than it asked for.

## Data layout

```
storage/astrolab/            # 0750, outside any web-served directory
├── events/
│   ├── raw/dt=2026-12-04/events-<writer_id>.ndjson      # append-only, 0640
│   ├── writers/<writer_id>.seq                          # ingest_seq high-water mark
│   └── parquet/dt=2026-12-04/part-0000.parquet          # compacted, 0640
├── rollups/
│   ├── hourly/dt=2026-12-04/…parquet
│   └── daily/…parquet
├── checkpoints/compact.json                              # compaction manifest: the commit point
├── indexes/first_seen-<fingerprint>.parquet              # identity -> first-ever ts (decision D12)
├── exports/                                              # export target dir, 0750
└── astrolab.sock                                         # 0600
```

Every ingested event carries `ingest_seq`, a monotonically increasing `u64` assigned by the core
per writer, stored flat alongside `writer_id`. Raw files are named by **`writer_id`, not
`host`+`pid`** — pid reuse in a container would break monotonicity across a restart, which is
exactly what D9 depends on. The high-water mark lives in `events/writers/<writer_id>.seq` under an
exclusive lock and is **advanced before the data is appended**, so a crash leaves a gap in the
sequence but never a repeat; a gap is harmless to ordering, a repeat is not. A corrupt mark fails
the flush rather than restarting at 1. Together with the timestamp this gives a total order
`(ts, writer_id, ingest_seq)` that survives compaction and is identical in all three adapters —
which is what makes funnel step matching deterministic when timestamps tie (decision D9).

Compaction also maintains the first-seen index. Retention cohorts are defined by an identity's
**first-ever** occurrence (decision D12), and without it that would require reading all history on
every query. It maps (event name, identity field, value) to the earliest `ts` in microseconds, for
every event name and for `user_id`, `session_id` and `anon_id`. The file is immutable and named by
the manifest, so it is committed together with the parts it covers and covers exactly them. A
compaction commits in batches (256 MiB of raw input, and at the end): an interruption costs at most
one batch of work. A retention reads the index for the identities it found, then the raw lines not
yet compacted; an identity field outside the three is looked up in the parts and raw files instead.

**Prune.** `prune` is the only operation that deletes data, and when in doubt it keeps the file.
A day expires by its `dt=` date against the UTC date of the clock, never by file times. A raw file
goes only when it is wholly compacted and every part made from it is whole; the writer's ingest
lock is held between that check and the unlink. A day's parts go only past the parquet retention,
after its raw files, and only if the first-seen index covers them; the index is never pruned. It
holds the compaction lock. A query that a prune overtakes is planned again inside the engine.
A raw file that comes back with the bytes of one already compacted is that file restored, and is not
counted again. Ingest never writes such a file, because it uses no `ingest_seq` twice; another
program that writes raw files must not repeat one either.
Details: `core/src/compact/prune.rs`.

**Compaction commit.** The manifest `checkpoints/compact.json` is the single commit point. It
lists every committed Parquet part (`dt`, file name, `writer_id`, row count, skipped-line counts)
and, per raw file (`writer_id`, `dt`), the consumed byte offset, always just after a newline, with
two SHA-256 fingerprints; it also names the first-seen index, and what a prune has removed. Readers
use **only** the listed parts plus the raw bytes after each recorded offset, so a crash after
writing a part and before committing leaves an orphan nobody reads, never a duplicate; the next
compaction removes it. The manifest is committed by temp file, `fsync`, rename and directory
`fsync`. Compaction and prune hold the same exclusive lock; queries and ingest take neither. The
compactor verifies the fingerprint of the whole consumed prefix; a query checks a second one over
the offset and the first and last 64 KiB of that prefix. Details: `core/src/compact/run.rs` and
`core/src/compact/manifest.rs`.

**Rotation.** The SHA-256 content fingerprint replaces
inode+size, which a `copytruncate` rotation defeats. A raw file whose consumed prefix no longer
matches is a new file, read from offset 0; parts already committed stay.

**Do not shorten a raw event file by hand.** Cutting lines off the end of a file that was already
compacted leaves a file that looks new, while its remaining lines are also in committed parts, so
they would count twice. Astrolab only ever appends to these files. Rotating one (moving it away and
starting an empty file) is safe.

Query-time partition pruning: the planner converts the **effective** window into the exact set of
`dt=` partitions to open. For a funnel that window extends `within_seconds` past `time.to`
(capped at now), because pruning to `time.to` alone would silently drop the later steps D11
explicitly allows — a wrong answer, not a slow one. It converts that range into the partition set, so a 30-day report over two years of data opens 30 directories, not
730. Column projection is derived from the spec's referenced fields only.

A rollup may be read only when **all six** conditions hold. Measure safety alone is not
sufficient — a daily rollup cannot answer a one-hour window, and an earlier draft of this rule
would have tried:

1. **Grain**: `time.bucket` is coarser than or equal to the rollup grain.
2. **Alignment**: `time.from` and `time.to` both fall exactly on rollup-grain boundaries *in
   `time.timezone`*. A window of `09:00`–`10:00` with `bucket: day` is **not** eligible for the
   daily rollup, because the rollup aggregated the whole day.
3. **Timezone**: `time.timezone` and `week_start` match those the rollup was built with. A
   rollup bucketed in UTC cannot serve a query bucketed in `Africa/Cairo`.
4. **Measures**: every measure is rollup-safe. `count`, `sum`, `min`, `max` are safe; `avg` is
   reconstructed from a stored sum and count; **`count_distinct` and `quantile` are not** and
   force a raw scan.
5. **Dimensions**: every `group_by` field is among the rollup's materialised dimensions.
6. **Predicates**: the spec's `filter`, per-measure filters and `events` list are all
   expressible over the rollup's materialised dimensions. Any predicate on a field the rollup
   did not retain forces a raw scan.

If any condition fails, the raw path runs. `meta.rollup_used` reports which path ran — and
reports `null` with a reason in `meta.warnings` when a rollup was expected but rejected, so a
performance regression is diagnosable rather than mysterious.

### Partition key

The `dt=` partition key is derived from **one declared timestamp field per source**, named in
config (`ts` for events, `time_local` for nginx). **Partition pruning applies only when
`time.field` is that declared field.** A spec naming any other timestamp field disables pruning
and scans the window's full source, because the partition layout says nothing about where rows
with a different timestamp live. Pruning on an unindexed field would silently drop rows whose
other timestamp falls in the window — a wrong answer, not a slow one.
