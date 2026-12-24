# Spec v1.0 binding semantics

The JSON Schema fixes the *shape* of a query. It cannot fix the *meaning* of one. Everything
below is a binding decision: three adapters cannot produce identical results unless these are
settled in one place. Each item is normative for the core and asserted by a conformance fixture.

## 1. Time

- `time.from` is **inclusive**, `time.to` is **exclusive**. A row exactly at `to` is excluded.
- Second `60` is accepted only where RFC 3339 has a leap second, `23:59:60` **in UTC** after the
  offset is applied, and means the first instant of the next minute. In any other minute the
  timestamp is invalid, in a spec and in an event's `ts`.
- `from < to` is required. **JSON Schema cannot express this**, so Rust enforces it and returns
  `spec_invalid`. This is the general rule: the Rust validator may be *strictly stricter* than
  the schema on cross-field semantics, never looser. The differential fuzz target asserts that
  direction only — Rust must never accept what the schema rejects.
- A bucket's label is the **RFC 3339 instant at the start of the bucket, in `time.timezone`**,
  rendered with an explicit offset: `2026-11-04T00:00:00+02:00` for `Africa/Cairo`.
  **`Z` is used only when `time.timezone` is literally `"UTC"`** (decision A13). Every other zone
  renders a numeric offset, so `Europe/London` in winter is `+00:00`, not `Z` — the rendering
  depends on the zone that was *requested*, never on the offset that happens to apply, which keeps
  it stable across a DST boundary. The column name is exactly `bucket`.
  Fractional seconds are omitted when zero and otherwise have trailing zeros trimmed. A zone whose
  offset has a seconds component (pre-1900 LMT) cannot be rendered in RFC 3339 and is an error.
  All current fixtures are UTC, which hides this rule; a non-UTC fixture is a Phase 2 task.
- `week_start` applies to `week` buckets and to `cohort_bucket: "week"`.
- DST: buckets are computed in the named zone, so a `day` bucket may be 23 or 25 hours long.
  That is correct and intended; UTC-based bucketing of local business days is the bug being
  avoided. A `from`/`to` that lands on a nonexistent local time (spring-forward gap) resolves
  forward to the next valid instant, and the choice is recorded in `meta.warnings`.

## 2. `rows_scanned` and `skipped_lines`

- `rows_scanned` = input records **successfully parsed and considered**, counted before any
  filter or event-name predicate is applied. It measures work done, which is why it is useful
  for spotting a missing partition prune.
- `skipped_lines` = input lines that could **not** be parsed. A malformed line increments this
  and is never counted in `rows_scanned`, so `rows_scanned + skipped_lines` equals lines read.
- Neither is ever an estimate. If a rollup is used, `rows_scanned` counts rollup rows read and
  `meta.rollup_used` names the grain, so the much smaller number is explained rather than
  looking like a bug.

## 3. Quantiles — linear interpolation (R-7)

For `n` sorted non-null samples and quantile `q`:

```
h = (n - 1) * q
i = floor(h);  f = h - i
result = (1 - f) * x[i] + f * x[i+1]        # NOT x[i] + f*(x[i+1] - x[i])
```

**The algebraically equivalent form `x[i] + f*(x[i+1] - x[i])` must not be used.** On finite
samples such as `[-1e308, 1e308]` the inner subtraction overflows to infinity and the median
comes back `inf` instead of `0`. The review reproduced this. The convex-combination form above
keeps every intermediate finite for finite inputs.

Any non-finite result is an error, never a row value: `inf` or `-inf` returns
`arithmetic_overflow` naming the field, and `NaN` (only reachable from a non-finite input value)
returns `spec_invalid`. A dashboard showing `Infinity` is worse than an error.

**Decision rationale:** this is `percentile_cont`, NumPy's default, and Excel's
`PERCENTILE.INC`. Choosing it keeps a `database` source's p95 equal to the same p95 computed
over logs or events — nearest-rank would make the SQL path disagree with the file path, which
would be a conformance failure that is not the core's fault and cannot be fixed in the core.

`n = 0` yields `null`, not `0`. `n = 1` yields that sample for every `q`.
The `nginx-p95-slowest` fixture is deliberately constructed so nearest-rank and R-7 **disagree**,
so the fixture pins the decision instead of passing under either.

## 4. Null handling

- Aggregates **ignore nulls**: `sum`/`avg`/`min`/`max`/`quantile` skip them; `count` counts
  rows; `count_distinct` does not count null as a value.
- `sum` over zero non-null values is **`null`**, not `0`. An empty sum reported as zero is
  indistinguishable from a real zero and silently misleads a dashboard.
- `sum`, `min` and `max` over a **money** field are exact integers, never floats. See §11.
- `avg` over zero non-null values is `null`.
- A **group key** that is null is a real group, labelled `null` in JSON. It is not dropped,
  because dropping it loses rows and breaks the invariant that group counts sum to the total.
- `null` sorts per `order_by[].nulls`, default `last`.

## 5. Row order is part of the result

Conformance compares row order, so order must be total. After applying `order_by`, the engine
appends a deterministic tiebreak: all group-by columns ascending, then `bucket` ascending. A
spec with no `order_by` is ordered by `bucket` ascending, then each group-by column ascending,
left to right. There is no "unordered" result.

## 6. Float comparison in conformance

Integers compare exactly. **Money columns compare exactly, as strings** — a tolerance on money
would defeat the point of exact integer arithmetic (§11). Other floats compare with a
**relative tolerance of 1e-9**, falling back to an absolute tolerance of 1e-12 near zero. Rationale: Polars may sum in a different order than a
hand-computed fixture, and bit-exact float sums across platforms are not a promise the project
can keep. Money is **not** summed as a float — see §11.

## 7. Result column shapes per query kind

**aggregate** — `bucket` (if `time.bucket != "none"`), then one column per `group_by` entry
(named by `as`, else `field`), then one column per `select` measure (named by `as`).

**Empty buckets are omitted, not gap-filled (A11).** A 7-day window with no data on two days
returns five rows. Gap-filling would need a defined fill per measure — `0` for `count` but `null`
for `sum` (D2) — and would interact badly with `limit` and pagination. Callers wanting a dense
series fill client-side, where the intended fill value is known.

**funnel** — one row per step, per group:
`step` (1-based int), `event`, `identities` (count reaching this step), `conversion_from_start`
(f64, step/step1), `conversion_from_previous` (f64), plus any `group_by` columns. Step 1's two
conversion columns are `1.0`. If step 1 has zero identities, they are `null`, not `0` or NaN.

**retention** — one row per cohort bucket per offset:
`cohort` (bucket label), `offset` (int), `cohort_size`, `returned`, `rate` (f64, `null` when
`cohort_size` is 0), and `censored` (bool). `cohort_size` counts only identities whose offset
day has **fully elapsed** (D14), so it varies per offset; `censored` is true when any identity
was excluded for that reason. See §15.

**threshold** — the shape depends on `window_mode`, because the two modes answer different
questions. Only breaching groups/windows are returned; a non-breach is an absent row, never
`breached: false`, so an empty result means "no breach".

- `tumbling` — one row **per breaching window per group**: `window_start`, `window_end`, the
  `group_by` columns, the measure column, `breached`.
- `sliding` — one row **per breaching group**: the `group_by` columns, `first_breach_at`, `peak`,
  `peak_window_start`, `peak_window_end`, `breached`. A continuous burst is one alert carrying
  when it started and how bad it got, not hundreds of near-identical rows.

`peak` is the most extreme measure value in the direction of the breach: the maximum for `gte`/`gt`,
the minimum for `lte`/`lt`.

## 8. Field resolution

### Event sources

Reserved columns, resolved **first**: `ts`, `event`, `user_id`, `session_id`, `anon_id`.
Any other identifier resolves against the event's property map; a dotted name walks nested JSON
(`billing.country`).

`track()` **rejects** a property whose name is a reserved column, at ingest, with a clear error.
Allowing it would mean a property could shadow `event` and silently change which events a report
matches.

A field absent from a record is `null` for that record — not an error. Logs and events are
schemaless at the edges, and a report must not break because one old record lacks a field. A
field absent from **every** record in the window produces an all-null column and a
`meta.warnings` entry naming it, so a typo is visible without being fatal.

### Nginx source (combined + `request_time`)

Log format is configurable; the canonical field set a parser must expose is fixed:

| Field | Type | Notes |
| --- | --- | --- |
| `remote_addr` | string | subject to ingest redaction |
| `remote_user` | string | |
| `time_local` | timestamp | default `time.field` for this source |
| `method` | string | parsed from `$request` |
| `target` | string | full request target including query string |
| `path` | string | `target` with the query string stripped |
| `protocol` | string | |
| `status` | int | |
| `body_bytes_sent` | int | |
| `http_referer` | string | |
| `http_user_agent` | string | |
| `request_time` | f64 | seconds |
| `endpoint` | string | **derived**, see below |

### `endpoint` normalisation — required, not optional

`slowestEndpoints(10)` grouped by raw `path` is useless on any REST API: `/users/1`,
`/users/2` … become millions of groups, which both produces a meaningless answer and triggers
`max_group_cardinality`. So `endpoint` is a derived field produced by **config-declared** rules:

```toml
[[sources.nginx.endpoint_rules]]
match = "/users/:id"          # a path template, NOT a caller-supplied regex
[[sources.nginx.endpoint_rules]]
match = "/orders/:id/items/:item_id"
```

Segments beginning `:` match exactly one path segment. The first matching rule wins; an
unmatched path falls back to a config choice of `path` verbatim or the literal `"(other)"`.
Rules come only from config — never from a spec — so a caller can neither supply a pattern nor
cause pattern compilation. Templates are compiled once at config load and are not regexes, so
there is no catastrophic-backtracking surface.

### Nginx error log source

Parser `nginx_error`, fields `ts` (default `time.field`), `level` (Laravel's names), `channel`
(`nginx`), `message`, `ip`, `server`, `method`, `path`, `endpoint`, `target`, `protocol`,
`upstream`, `host`, `referer`. `ip` is not redacted and none is numeric. A query reads one line at
a time; the rules for the line are in `docs/log-entries.md`.

### Application log sources

Two parsers. `laravel` for the PHP log format, exposing `ts`, `level`, `channel`, `message`,
`context` (nested). `jsonl` for generic JSON lines, with a config field-name map so a Laravel
Rust or Go app's `tracing`/`slog` output maps onto the same four names. Both expose the same
field set, so one report works across all three ecosystems — which is the whole point.

## 9. `security()` presets

`security()` is **not** a source. It is a set of named presets, each resolving to a configured
source plus a configured field mapping. Without this, `security()->failedLogins()` has no
defined meaning and each adapter would invent one.

```toml
[security]
source = "auth"                    # must name a configured log or event source

[security.failed_logins]
outcome_field = "outcome"
failed_value  = "failed"
actor_field   = "remote_addr"      # what the threshold groups by
```

`failedLogins()` therefore builds a `threshold` query over `source = security.source`, filtered
to `outcome_field == failed_value`, grouped by `actor_field`. If `[security]` is unconfigured,
`security()` fails with `security_not_configured` and names the config key to set. It does not
guess a source, and it does not silently return an empty result — an empty security report that
means "misconfigured" is actively dangerous.

`perMinutes(10)` sets `window_seconds: 600`, and `failedLogins()` defaults to
**`window_mode: "sliding"`** (A5).

This default is deliberate and is a security requirement, not a preference. Tumbling windows are
**evadable**: an attacker pacing 19 attempts per aligned 10-minute window stays under a threshold
of 20 forever, and every window looks clean. A sliding window over `(t - 600s, t]` sees 19 + 19 = 38
across a boundary and fires. Shipping the tumbling default would have been shipping a
brute-force detector that misses paced brute force. The fixture
`threshold-sliding-evasion` pins exactly this difference.

## 10. `errorRate()`

Returns `requests` and `errors` as two measures in **one** query, using the per-measure filter
(`status >= 400`), grouped by `endpoint`. The adapter divides the two returned columns for
presentation. The spec contains no arithmetic, and the engine performs one scan rather than two.

## 11. Money — exact integer minor units

**Decision (owner, 2026-12-04): money is never a float.** It is stored, transported and summed
as an integer count of **minor units** (cents, piastres, fils): `450.75` is `45075` at scale 2.
`f64` is permitted only for `avg` and `quantile`, which are inherently fractional.

### Declaring a money field

Exactness is a property of the **field**, declared in config — never something a caller can
request or waive:

```toml
[sources.events.money.amount]
currency = "EGP"
scale    = 2          # 2 => minor unit is 1/100 of the currency unit
```

A field not declared here is an ordinary number. A spec cannot make a field money, and cannot
make a money field inexact, so no caller can opt out of exact arithmetic.

### Ingest

`track()` requires an **integer** for a declared money field. A float or a numeric string is
**rejected** with `money_must_be_minor_units`, naming the field. It is not rounded, scaled or
coerced.

This is deliberately blunt: if `track('order_paid', ['amount' => 450])` silently meant "450
major units" in one adapter and "450 minor units" in another, every revenue number would be
wrong by 100x and all three adapters would still agree with each other, so conformance would
not catch it. The convention is therefore stated once, enforced at ingest, and documented in
`docs/configuration.md`: **a money value is always minor units.** `450` is 4.50 EGP.

A money value in *existing source data* that is not an integer is governed by
`sources.<name>.on_invalid_money`, default **`"error"`**. The default fails the report loudly,
because a silently nulled money value understates revenue — the worst available outcome.
`"skip_record"` and `"null"` are available for messy legacy data, and both record a count in
`meta.warnings`.

### Arithmetic

| Function | Money result | Notes |
| --- | --- | --- |
| `sum` | exact `i64` minor units | **checked** addition |
| `min`, `max` | exact `i64` minor units | |
| `count`, `count_distinct` | `i64` | unaffected |
| `avg` | `f64` minor units | fractional by nature; adapters divide by **`10^scale`** for display |
| `quantile` | `f64` minor units | R-7 interpolation (§3) returns a fractional value by construction; divide by `10^scale` for display |

Addition is **checked**, not wrapping. An overflow returns `arithmetic_overflow` naming the
field; it never wraps to a negative revenue figure. `i64` at scale 2 covers ±9.2×10^16 currency
units, so overflow means corrupt data, and reporting that is more useful than a plausible-looking
wrong number.

Storage is Parquet `INT64`. No decimal logical type, no float column, anywhere in the money path.

### Wire format: money is a JSON **string**

In the daemon protocol, the CLI's JSON output, and `expected.json`, a money column is a JSON
string of its integer minor units: `"amount_sum": "12550"`.

**Why, specifically:** Go's `encoding/json` decodes an untyped JSON number into `float64`, which
silently loses precision above 2^53. PHP's `json_decode` is safe for `i64` only on a 64-bit
build. A bare JSON number would therefore be corrupted by the standard library of one of the
three target languages — reintroducing exactly the float error this decision removes. A string
is the only representation that survives every JSON parser unchanged.

The **in-process Laravel Rust path does not serialise at all** and carries `i64` directly, so it
pays none of this cost.

Adapters convert at the edge, and only there:

| Adapter | Native type |
| --- | --- |
| Laravel PHP | `int` on 64-bit PHP; the raw string is also exposed for `BCMath`/arbitrary-precision callers |
| Laravel Rust | `i64` |
| Go | `int64` via `json.Decoder.UseNumber()` — never `interface{}` number decoding |

### `meta.columns`

Because money is typed, the result envelope must say so. Every result carries a column schema so
an adapter converts by **declared type**, never by guessing from a value's shape:

```jsonc
"columns": [
  { "name": "bucket",     "type": "timestamp" },
  { "name": "city",       "type": "string" },
  { "name": "amount_sum", "type": "money", "currency": "EGP", "scale": 2 }
]
```

Types: `string`, `i64`, `f64`, `money`, `bool`, `timestamp`, `null`. An adapter that encounters an
unknown type errors rather than falling back to a string, so a future type cannot be silently
mangled by an old adapter.

## 12. Reserved result columns and output-name uniqueness

Each query kind emits fixed columns (§7). A measure `as` or a `group_by` output name that
collides with one of them is **rejected** (`spec_invalid`), as are duplicates among measures and
dimensions. Without this rule a spec with four columns all named `bucket` validates, and a JSON
row cannot hold four addressable values under one name — the review demonstrated exactly that.

| Kind | Reserved output names |
| --- | --- |
| `aggregate` | `bucket` |
| `funnel` | `step`, `event`, `identities`, `conversion_from_start`, `conversion_from_previous` |
| `retention` | `cohort`, `offset`, `cohort_size`, `returned`, `rate`, `censored` |
| `threshold` | `window_start`, `window_end`, `breached`, `first_breach_at`, `peak`, `peak_window_start`, `peak_window_end` |

**`order_by` may name a reserved column of its own kind.** Ordering a tumbling threshold by
`window_start`, or a sliding one by `peak`, is the obvious thing to want; an earlier draft's rule
("a measure, a dimension, or `bucket`") rejected both. Allowed `order_by` keys per kind:

| Kind | Allowed `order_by` keys |
| --- | --- |
| `aggregate` | measure `as`, dimension output name, `bucket` (when bucketing) |
| `threshold`, tumbling | measure `as`, dimension output name, `window_start`, `window_end` |
| `threshold`, sliding | dimension output name, `first_breach_at`, `peak` |

`funnel` and `retention` have a fixed natural order (step, then cohort/offset) and do not accept
`order_by`.

`bucket` is reserved for `aggregate` only when `time.bucket != "none"`. For `funnel`, `retention`
and `threshold`, `time.bucket` has **no defined effect**, so any value other than `"none"` is
rejected rather than silently ignored — those kinds carry their own grain
(`cohort_bucket`, `window_seconds`).

Empty dotted segments are rejected: the schema regex admits `a..b` and `a.`, so Rust rejects any
identifier with an empty segment or a trailing dot. Field lookup is **case-sensitive**: `A` and
`a` are different fields.

## 13. Predicate typing and comparison

Three adapters cannot agree unless these are fixed. All are validated or evaluated in the core.

### Operator type domains — mismatches are rejected, not coerced

| Operator | Operand must be |
| --- | --- |
| `contains`, `starts_with`, `ends_with` | a string |
| `lt`, `lte`, `gt`, `gte` | a number or a string (ordered within one type) |
| `between` | two operands of the **same** type, with `low <= high` |
| `eq`, `ne`, `in`, `not_in` | any scalar; `in`/`not_in` values must all be the same type |
| `is_null`, `is_not_null` | no operand |

`{"field":"city","op":"contains","value":false}` is `spec_invalid`, not "coerced" and not "always
false". A reversed range (`low: 10, high: 1`) and a mixed-type range are both `spec_invalid`
rather than silently matching nothing — an empty result that actually means "your filter was
nonsense" is the failure mode this design exists to avoid.

### No cross-type coercion, ever

`1`, `"1"` and `true` are three different values and never compare equal. At runtime a value
whose type differs from the operand's type **does not match**, and the count of such rows per
filtered field is reported in `meta.warnings` — so a type mismatch against schemaless event
properties is visible instead of looking like missing data.

### Nulls are two-valued, not SQL three-valued

Every leaf evaluates to exactly `true` or `false`. A comparison involving a null field value is
**`false`**, including `ne`. `is_null` / `is_not_null` are the only null tests. `not` is ordinary
boolean negation of that result.

**This deliberately differs from SQL**, where `NOT (x = 1)` is unknown for null `x`. Two-valued
logic is total and gives one obvious answer in all three languages; SQL's three-valued logic
would have to be reimplemented identically in a PHP adapter, a Go adapter and Polars, and would
not be. The cost is that `not_in` on a null field is `true`; documented, tested, fixture-pinned.

### Strings are compared bytewise, with no normalisation

Comparison is byte-for-byte over UTF-8, **case-sensitive**, with **no Unicode normalisation and
no collation**. Composed `é` (U+00E9) and decomposed `é` (U+0065 U+0301) are different values.

Rationale: any normalisation or collation choice would have to be identical in PHP, Go, Rust and
Polars, including across ICU versions. Bytewise equality is the only rule all four can guarantee.
Normalisation, if ever added, happens at **ingest** so the stored bytes are already canonical —
never at query time. Duplicate `in` values are deduplicated and have no semantic effect.

### Aggregate/field type compatibility

`sum`, `avg` and `quantile` require a numeric field. For a source with declared field types
(nginx, app logs, database) an incompatible measure such as `sum(http_user_agent)` is rejected at
validation. For schemaless event properties the type is discovered at scan time, and a
non-numeric value is an error naming the field — **not** silently skipped as null, because
silently dropping values understates a sum.

## 14. JSON wire profile

"Valid JSON" is not one language. The review found concrete documents that `check-jsonschema`
accepts and `serde_json` rejects, and values that cross Go's and PHP's numeric boundaries. All
four must apply the same profile, so it is fixed here and enforced by the core before validation.

| Case | Rule |
| --- | --- |
| **Duplicate object keys** | **Rejected** (`spec_invalid`). JSON Schema validators keep the last and serde rejects, so a document like `{"spec_version":"2.0","spec_version":"1.0",…}` would mean different things in different layers. |
| **Integer-valued floats** where an integer is required (`1.0` for `max_rows_scanned`) | **Rejected.** JSON Schema counts `1.0` as an integer; serde does not. Rust's stricter behaviour is the rule. |
| **Non-finite literals** (`1e400`, `-1e400`) | **Rejected.** |
| `NaN`, `Infinity` bare words | **Rejected** — not JSON. |
| **Lone surrogates** (`"\ud800"`) | **Rejected** — an escape that does not form a valid Unicode scalar value. |
| **Malformed UTF-8 bytes** (e.g. a raw `0xFF` inside a string) | **Rejected** before parsing; a spec must be well-formed UTF-8. Distinct from a lone surrogate escape, which is syntactically valid JSON. |
| **Integers outside i64** | **Rejected.** |
| **Integers outside ±2^53** | **Rejected everywhere in a spec.** A spec cannot name a money field — money is declared in config only (§11) — so there is no reachable exception here: *every* integer token in a spec is bounded by ±2^53. The bound exists because Go would decode a larger value to `float64` and PHP's behaviour is build-dependent. Money itself is never a JSON number: it travels as a string, and only in *results*. |
| **Leading zeros, `+` signs, hex** | **Rejected** — not JSON. |
| **Byte-order mark** | **Rejected.** |
| **Trailing content after the document** | **Rejected.** |
| **Comments, trailing commas** | **Rejected** — not JSON. |

The core parses with these settings and rejects before `deny_unknown_fields` ever runs, so the
error is a clear `spec_invalid` naming the offending construct rather than a serde message.

Adapters must not pre-serialise through a permissive encoder that would produce any of the above.
A conformance fixture directory `fixtures/json-profile/` holds one rejected document per row of
this table; each adapter must refuse all of them.

## 15. Analysis semantics: funnel, retention, threshold

Settled by decisions D8–D17 in `docs/decisions.md`. Each rule below is fixture-pinned, because
three adapters cannot converge on anything left to interpretation.

### Funnel

**Matching (D8).** An identity is credited with the **deepest step reachable by any valid ordered
subsequence** of its events, each event consumed at most once. Two steps naming the same event
therefore require two distinct events.

**Algorithm (D8a) — normative, because a different algorithm can produce a different answer.**
Per identity, events sorted by `(timestamp, ingest_seq)`, then one pass maintaining
`best[1..K]`, where `best[j]` is the **latest step-1 start time** among partial matches that
reached step `j`:

```
for each event e at time t, for j = K down to 1:
    if e matches step j:
        if j == 1:            best[1] = max(best[1], t)
        else if best[j-1] set and t - best[j-1] <= W:
                              best[j] = max(best[j], best[j-1])
```

- Iterating `j` **downwards** is what enforces consume-once: level `j` reads `best[j-1]` as it
  was before this event touched it.
- `max` is optimal, not heuristic: the start time affects only the budget `t - start <= W`, so a
  later start strictly dominates. This is also what credits a user who abandons and converts in a
  later session.
- `best[j]` is set only if `best[j-1]` is set, so **identities(step k+1) <= identities(step k)**
  holds by construction. It is fixtured regardless.
- Complexity: **O(n log n) sort + O(n·K) scan, O(K) memory per identity.**

**Window (D11).** The budget is measured from that identity's step-1 event and is **inclusive**
(`t - start <= W`). Step 1 must fall inside `[time.from, time.to)`. Later steps may fall up to `W`
**past** `time.to`, capped at now — so the tail of the window is not systematically
under-reported. The planner therefore scans beyond `time.to` (A2) and reports the real range in
`meta.effective_window`.

**Equal timestamps (D9).** Timestamps need only be **non-decreasing**. Ordering within a tie is by
`ingest_seq`, a monotonic sequence assigned by the core at ingest, so ties resolve identically in
every runtime. Events sharing a timestamp may fill consecutive steps in `seq` order.

**Null identities (D10).** Events whose identity field is null or absent are **excluded**, and the
count is reported as `meta.skipped_null_identity`. Treating all nulls as one actor would fabricate
conversions; treating each as its own actor would inflate step 1 and crush the rate.

**Group attribution.** When a `group_by` dimension differs across an identity's steps, the value
from the **step-1** event is used. Per-step attribution is a v2 item.

### Retention

**Cohort (D12).** An identity belongs to the cohort of its **first-ever** occurrence of
`cohort_event` — not its first occurrence inside the query range. An identity whose first-ever
occurrence predates `time.from` is therefore **not** a new cohort member inside the window.

- First-ever means the earliest `ts` over all stored data: raw files and compacted parts, every
  writer and every day. A late event with an earlier `ts` moves it earlier.
- The query's `filter` and the money policy (`on_invalid_money`) do not change it: an occurrence
  they exclude still happened. An identity is a member only if the earliest of its cohort events
  that the query matches is its first-ever occurrence and lies in `[time.from, time.to)`.
- For `user_id`, `session_id` and `anon_id` the engine asks the `first_seen` index that compaction
  maintains, and reads the raw lines not yet compacted. Any other identity field is not indexed:
  every stored day up to the window's end is read.
- Reading history does not add to `meta.rows_scanned`, `skipped_lines`, `partitions_scanned` or
  `warnings`. It is bound by the query's timeout, cancellation and memory limits.
- `prune` removes old data but never an index entry, so a pruned occurrence still decides who is
  new. For any other identity field there is no index: once a day's compacted data has been
  pruned, such a retention fails with `first_seen_unavailable`.
- If the manifest names an index that is missing or damaged, the query fails (`io_error`). A plan
  with no store to search answers `first_seen_unavailable`.

**Offsets (D13).** Offsets are **calendar days in `time.timezone`**, counted from the cohort day.
An identity is retained on day *N* if it has a qualifying `return_event` at any point during that
calendar day. Because the days are calendar days in a named zone, a day may be 23 or 25 hours long
across a DST transition; that is correct.

**Return events.** The query's `filter` applies to return events as it does to cohort events. When
`return_event` is omitted it is the cohort event, and the occurrence that made an identity a member
is itself a return on day 0.

**Look-ahead.** `time.from` and `time.to` bound the cohorts, not the days they are followed for.
Events are read past `time.to` up to the end of the day `time.to` falls in (the last instant before
it) plus the largest offset, capped at now, and `meta.effective_window` reports that range.

**Censoring (D14).** An identity whose day *N* has not **fully elapsed** as of now is excluded
from day *N*'s denominator — not counted as not-returned. `cohort_size` is therefore per
`(cohort, offset)`, `censored` is true for any row where an exclusion occurred, and `rate` is
`null` when no identity is eligible (consistent with D2). Counting immature cohorts as churned is
the single most common way a retention chart lies.

**Null identities:** excluded, as in funnels (D10).

### Threshold

**Tumbling (D15).** Fixed windows of `window_seconds`, aligned to the **Unix epoch in UTC**:
window *k* is `[k * window_seconds, (k+1) * window_seconds)` in epoch seconds. Alignment is to the
epoch, not to `time.from`, so the same burst yields the same windows regardless of when the query
ran — a breach is a property of the data, not of the question. Endpoints are half-open.

**Sliding (A5) — normative algorithm.** Evaluated continuously over `(t - window_seconds, t]` at
every event. Per group, events sorted by `(timestamp, ingest_seq)`, then a two-pointer scan:

```
left = 0
for right in 0..n:
    while ts[left] <= ts[right] - W:        # window is (t-W, t], so <= evicts
        retract(left); left += 1
    admit(right)
    v = measure over [left ..= right]
    if v satisfies (op, value):
        first_breach_at = first_breach_at or ts[right]
        if v is more extreme than peak: peak, peak_window_start, peak_window_end = v, ts[right]-W, ts[right]
```

**O(n) after the sort, O(1) extra memory.** That O(1) is why v1 restricts sliding to `count` and
`sum`: both are exactly invertible as the left pointer advances. `min`/`max` would need a monotonic
deque (O(window)), and `count_distinct`/`quantile` a full multiset — so the schema **rejects** them
with `window_mode: "sliding"` rather than quietly degrading the memory guarantee.

One row per breaching group, carrying `first_breach_at` and `peak` (§7). "Sliding for general
aggregations" remains a v2 item; this is `threshold` only.

### Ingest sequence

`ingest_seq` is assigned by the core at ingest: a monotonically increasing `u64` per writer, stored
**flat** on the event next to `writer_id`, giving a total order `(timestamp, writer_id,
ingest_seq)` that is stable across compaction and identical in all three adapters.

**Both `ingest_seq` and `writer_id` are reserved event field names**, and `track()` rejects a
property of either name, as it does for every reserved column (§8) — a property that shadowed one
would be indistinguishable from the real field and would silently corrupt event ordering.

The sequence is persisted per writer and **fails closed**: the high-water mark is advanced before
the data is appended, so a crash leaves a gap but never a duplicate, and a corrupt mark errors
rather than restarting at 1. A gap does not affect ordering; a duplicate would.

## Pruned days

A day past `storage.retention_days_parquet` is deleted by `prune`. A query whose window reaches
into such days answers from what is left, exactly as if those events had never been stored:
`meta.effective_window` is unchanged and no warning marks it.

## 16. Relative windows (decision A3)

A spec may carry an **unresolved** relative window instead of absolute instants:

```json
"time": { "last": { "days": 30 }, "bucket": "day", "timezone": "Africa/Cairo" }
```

Adapters **never** resolve these and never perform calendar or timezone arithmetic. The core is the
only time authority, which is what makes D16 (one pinned tzdata, one implementation) true rather
than aspirational. Exactly one unit may be given; `minutes`, `hours`, `days`, `weeks` and `months`
are the closed set.

### Resolving `to`

`to` is **now, floored to `cache.resolution`** (default 60 s, configurable, `0` disables flooring).
This is decision **A8**. Flooring is applied whether or not caching was requested, so a report's
answer never depends on whether the caller asked for a cache — and without it a relative window
would produce a new cache key on every call and never hit. The cost is up to `resolution` of
recency, which `meta.effective_window` makes visible.

### Resolving `from`

Two cases, both computed in `time.timezone`:

- **`bucket` is set and its unit matches the `last` unit** (the common case — `days`/`day`,
  `hours`/`hour`, `weeks`/`week`, `months`/`month`, `minutes`/`minute`):

  ```
  from = start_of_bucket(to, tz) - (N - 1) * bucket_step
  ```

  So `last: {days: 30}` with `bucket: "day"` is **today plus the previous 29 full calendar days** —
  30 buckets, with no partial bucket at the start. The *current* bucket is naturally partial; that
  is inherent to asking a question mid-day, not an alignment error.

- **`bucket` is `none`, or its unit differs from the `last` unit**:

  ```
  from = to - N units            (bucket none)
  from = start_of_bucket(to - N units, tz)   (units differ)
  ```

  `days`, `weeks` and `months` subtract **calendar** units in `tz`; `hours` and `minutes` subtract
  exact durations.

### Consequences that must be tested, not assumed

- Because days are calendar days in a named zone, a DST transition makes one of them 23 or 25 hours
  long. `last: {days: 7}` across a spring-forward boundary in a DST-observing zone therefore spans
  167 hours, not 168. This is correct.
- `Africa/Cairo` reintroduced DST in 2023, so it is not a fixed-offset zone and exercises the same
  path. Both zones have conformance fixtures.
- `months` arithmetic clamps to the end of a shorter month: one month before 31 March is 28 or 29
  February, never 2 or 3 March.
- The resolved range appears in `meta.effective_window` and is what the cache key hashes (A4), so a
  cached answer always corresponds to the window it was computed for.

### Frozen clock for fixtures

A fixture whose spec uses `last` is meaningless without a fixed "now", so `fixture.toml` may carry:

```toml
now = "2026-12-04T09:30:17Z"
```

The conformance runner must inject this as the core's clock. A fixture with a relative window and
no `now` is a fixture authoring error and the runner fails it rather than using the wall clock.
