# Astrolab conformance fixtures

A fixture is one self-contained, deterministic query: a spec, raw source data and the exact expected
normalized result. Any engine (the Rust core, an adapter's in-process fallback, a future reimplementation)
is conformant for a capability if it reproduces `expected.json` for every fixture whose `requires` it claims.

## Layout

```
fixtures/<name>/
  fixture.toml    name, description, spec_version, requires
  spec.json       a spec valid under ../v1/astrolab-spec-1.0.json
  input/          raw source data, read-only
  expected.json   { "rows": [...], "meta": { "rows_scanned": N, "skipped_lines": N } }
  README.md       optional: hand computation and assumptions
```

`<name>` equals the directory name and `fixture.toml`'s `name`; lowercase, digits and hyphens.

## fixture.toml

| key | type | meaning |
| --- | --- | --- |
| `name` | string | fixture id, equals directory name |
| `description` | string | one sentence |
| `spec_version` | string | spec version of `spec.json`; harness skips fixtures it does not implement |
| `requires` | array of string | capability tags; an engine runs the fixture only if it claims every tag |

Tags in use: `aggregate`, `funnel`, `retention`, `threshold`, `events`, `logs`, `ndjson`,
`nginx_combined_request_time`, `bucket_day`, `sum`, `quantile`, `quantile_linear_r7`, `group_by`,
`order_by`, `limit`, `funnel_ordered`, `funnel_within`, `skip_malformed_lines`, `day_partitions`,
`retention_first_ever`, `retention_look_ahead`, `retention_censoring`. New tags are added
here when a fixture introduces one.

## Source binding (how the harness maps `spec.source` to `input/`)

The harness builds a throwaway config per fixture; no paths appear in the spec.

| spec source | bound to |
| --- | --- |
| `{"kind":"events"}` (default store) | `input/events.ndjson`, one JSON object per line, timestamp in `ts` (RFC 3339) |
| `{"kind":"logs","name":"nginx"}` | `input/nginx.log`, parser `nginx_combined_request_time` (see below) |
| `{"kind":"logs","name":N}` | `input/N.log` with the parser named in the fixture README |

Only the single bound file is read; no rotation, no globbing.

A fixture that requires `day_partitions` is instead stored as the engine stores events: each line of
`input/events.ndjson` goes, in order, to `events/raw/dt=<UTC day of ts>/events.ndjson`, and the
configured store is queried. Retention needs this, because it reads history before the window. Its
`rows_scanned` counts the lines of the days from `time.from` to the end of the look-ahead.

### nginx parser fields

Format: `$remote_addr - $remote_user [$time_local] "$request" $status $body_bytes_sent "$http_referer" "$http_user_agent" $request_time`.
Fields exposed: `remote_addr`, `remote_user`, `time_local` (default time field, RFC 3339 UTC after parsing),
`method`, `path` (request target before `?`), `target` (after `?`, may be empty), `protocol`, `status` (integer),
`body_bytes_sent` (integer), `http_referer`, `http_user_agent`, `request_time` (float seconds).
`-` for `remote_user` and `http_referer` is a real string `"-"`, not null.

The field `path` is this README's naming. The schema does not define any log field names; the parser
config does. Treat `path` as a proposal to confirm.

## expected.json

- `rows`: array of objects, compared in the given order. Every fixture query specifies `order_by`
  (or has a canonical order, see funnel) so order is deterministic. Object key order is irrelevant.
- `meta.rows_scanned`: integer, exact match.
- `meta.skipped_lines`: integer, exact match.
- `duration_ms`, `cache_hit` and any other `meta` key are never part of `expected.json`; the harness ignores them.

### Value comparison

- Strings and integers: exact.
- Floats (`sum`, `avg`, `quantile`): equal if `|a-b| <= 1e-9 * max(1, |a|, |b|)`. A JSON `100` and `100.0` are equal.
- Timestamps: RFC 3339 UTC strings with `Z`, second precision unless the data has sub-seconds.

### Result shapes assumed by the fixtures (to confirm)

- Aggregate: one row per (bucket, group) with columns in this order: `bucket` (only when `time.bucket != "none"`,
  the bucket start instant in UTC `Z` form for `timezone` UTC), then each `group_by` output name
  (`as` or `field`), then each measure `as`. Groups with no matching rows produce no row.
- Funnel (no `group_by`): one row per step in step order: `step` (1-based integer), `event`, `identities`
  (count of distinct identities that completed that step, and every prior step, within `within_seconds`).

### Counting rules

- `skipped_lines`: non-blank source lines that could not be parsed (invalid JSON; line not matching the log format).
  Blank lines are ignored entirely.
- `rows_scanned`: number of successfully parsed non-blank lines the engine read from the bound source,
  BEFORE time-window, event-name and filter predicates. Skipped lines are not included.
  Fixtures are single small files, so an engine must not prune: every parsed line counts.

DECISION NEEDING CONFIRMATION: `rows_scanned` is defined as "parsed lines read", which is unambiguous for
a full scan but would break once an engine prunes by file or index (it would report fewer). Either keep
fixtures prune-free (as here) or redefine the field as "rows examined after pruning" and add a `no_pruning` tag.

DECISION NEEDING CONFIRMATION: quantile method. Fixture `nginx-p95-slowest` assumes exact linear
interpolation (R-7). See its README; the nearest-rank values are listed there.

## Adding a fixture

1. Write `spec.json`; validate: `uvx check-jsonschema --schemafile ../v1/astrolab-spec-1.0.json fixtures/<name>/spec.json`.
2. Keep input tiny and hand-computable; include the awkward cases (boundary instants, malformed line, out-of-window row).
3. Compute `expected.json` by hand, record the arithmetic in the fixture README, and have a second person or an
   independent script recompute it. Never generate `expected.json` by running the engine under test.
4. Add any new capability tag to this file.
