# Decision log

Every binding decision, with its reason. IDs are stable and referenced from `spec/v1/semantics.md`,
the constitution and the plan. Owner decisions are marked **[owner]**; ones taken under the
autonomous working mode agreed on 2026-12-04 are marked **[auto]** and may be overridden at any
time.

| ID | Question | Choice | Reason |
| --- | --- | --- | --- |
| **D1** [owner] | Percentile method | Linear interpolation, R-7 | Matches `percentile_cont`/NumPy/Excel, so a DB source and a file source agree. Nearest-rank would make them disagree in a way the core could not fix. |
| **D2** [owner] | `sum` over zero non-null rows | `null`, not `0` | `0` is a real possible value; conflating them hides a broken pipeline as a bad sales day. |
| **D3** [owner] | Money representation | Exact `i64` **minor units**, never `f64` | Must tie to the cent. `avg`/`quantile` may return `f64`. Declared per field in config; wire format is a JSON string. |
| **D4** [owner] | Release signing | cosign, keyless GitHub OIDC | No long-lived private key exists to leak. |
| **D5** [owner] | Laravel Rust report discovery | Explicit `with_reports(..)` default; `linkme` behind a cargo feature | Laravel Rust attribute discovery scans one crate and cannot see a third-party attribute in the host app. `doctor` prints the registry so an empty one is caught. |
| **D6** [owner] | In-process hard limits | In-process default + config switch to the daemon; soft-limit caveat documented | Honours "no subprocess" while offering real enforcement where it is needed. |
| **D7** [owner] | Go upgrade | Owner upgrades Go; Phase 5 builds plain Go first, Goravel second | Goravel v1.18 needs Go ≥ 1.25. |
| **D8** [owner] | Funnel occurrence matching | Deepest step reachable by **any** valid ordered subsequence; each event consumed once | Under first-match, a user who abandons then converts later is miscounted as non-converting. `[x, x]` requires two distinct `x` events. |
| **D8a** [owner] | Funnel algorithm | Descending-`j` scan with latest-start dominance; **O(n log n + n·K)** time, **O(K)** memory per identity | Only the start time affects the budget `t − start ≤ W`, so a later start strictly dominates. Step *k+1* ≤ step *k* is structural, and fixtured anyway. |
| **D9** [owner] | Equal timestamps | Order by `(timestamp, ingest_seq)`; equal timestamps may fill consecutive steps in `seq` order | A monotonic `ingest_seq` assigned by the core at ingest gives a total order that is identical in all three runtimes. Supersedes an earlier claim that no tiebreak was needed — it was wrong; a single-pass scan is order-dependent at ties. |
| **D10** [owner] | Null identities | Excluded from funnel and retention; count reported as `meta.skipped_null_identity` | Merging nulls into one actor fabricates conversions; one actor per null inflates step 1. Reporting the count makes broken tracking visible. |
| **D11** [owner] | Funnel window | Anchored at the step-1 event, inclusive (`t − start ≤ W`). Step 1 must fall inside the query range; later steps may fall up to `W` past the range end, capped at **now** | Avoids right-censoring the tail of every window. Consequence: the planner must read `W` beyond `time.to` — see A2. |
| **D12** [owner] | Retention cohort | Identity's **first-ever** cohort event, via a `first_seen` table maintained during compaction | "First in window" would call a returning user new. The index avoids a full history scan. |
| **D13** [owner] | Retention offsets | Calendar days in `time.timezone`, counted from the cohort day; retained if a qualifying event occurs on that day | Calendar days are what a retention chart means. |
| **D14** [owner] | Retention censoring | Identities whose day *N* has not fully elapsed are excluded from day *N*'s denominator; `null` when no identity is eligible | Counting them as not-returned is the classic retention-chart lie. `null` is consistent with D2. |
| **D15** [owner] | Threshold windows | **Tumbling** aligned to the Unix epoch in UTC, **and sliding** — both in v1, `threshold` only | Epoch alignment makes a breach a stable fact rather than an artifact of when the query ran. Sliding is required because tumbling alone is evadable (A5). |
| **D16** [owner] | tzdata | All timezone arithmetic in the Rust core only; adapters pass IANA names and never compute buckets. One pinned tzdata version, reported as `meta.tzdata_version` | A PHP host, a Go host and a VPS cannot be made to agree on system tzdata. |
| **D17** [owner] | Timestamp precision | `i64` microseconds since epoch, UTC, as the canonical representation. Go truncates nanoseconds with **floor** division (correct for negatives); PHP uses native microseconds | Matches Parquet `TIMESTAMP(MICROS)` and Polars' native unit, removing a conversion layer. |
| **A1** [auto] | Wire format for timestamps | Spec input and result timestamp columns stay **RFC 3339 with explicit offset**; `i64` micros is canonical internally and in storage | A bucket label must carry its zone to be interpretable and diffable in a fixture. Changing the wire shape would alter the already-approved public result shape. **Flagged for objection.** |
| **A2** [auto] | Partition pruning under D11 look-ahead | The planner extends the scanned range by `within_seconds` past `time.to`, capped at now, and records the actual range in `meta.effective_window` | D11 requires reading past `time.to`; pruning must follow or later steps would be silently missed. The cache key covers the extended range, so two queries differing only in look-ahead cannot collide. |
| **A3** [owner, revised] | Relative-window resolution | Specs carry the window **unresolved** (`{"last":{"days":30}}`); the **core** resolves it in `time.timezone`. Adapters do no calendar or timezone arithmetic at all. With a bucket set, the start aligns to the bucket boundary, so `lastDays(30)` + daily buckets is today plus the previous 29 full calendar days | Makes the core the single time authority, which is what actually delivers D16 rather than merely keeping tz code out of adapters. Supersedes the earlier elapsed-UTC version of A3. |
| **A4** [auto] | Cache key | Hash of the exact normalised spec, including the extended window from A2 | Flooring the key rather than the window returned a wrong answer for a different window; flooring the window keeps key and answer in agreement. |
| **A5** [owner, reversed] | `security()->failedLogins()` window mode | **Sliding**, and sliding windows are in v1 for `threshold` queries | An evadable security feature must not ship: 19 attempts per aligned 10-minute window defeats a threshold of 20 forever, while a sliding window sees 38 across the boundary. Two-pointer scan, O(n) after sort, O(1) memory. Reverses the earlier decision to defer sliding. |
| **A6** [auto] | `avg` of money | Returns `f64` **minor units**; adapters divide by `10^scale` for display | An earlier doc said "divide by `scale`", which is wrong for any scale other than 1. |
| **A8** [auto] | `to` for a relative window | Now, floored to `cache.resolution` (default 60 s; `0` disables) | Without flooring a relative window mints a new cache key on every call and never hits. Flooring applies whether or not caching was requested, so an answer never depends on that. Up to `resolution` of recency is lost, and `meta.effective_window` makes it visible. |
| **A9** [auto] | Measures allowed with sliding windows | `count` and `sum` only; others rejected by the schema | Those two are exactly invertible as the left pointer advances, which is what makes the O(1) memory guarantee real. `min`/`max` need a monotonic deque and `count_distinct`/`quantile` a full multiset — so they are rejected rather than quietly degrading the guarantee. "Sliding for general aggregations" is v2. |
| **A10** [auto] | Frozen clock for fixtures | `fixture.toml` may carry `now = "..."`; a relative-window fixture without it is an authoring error the runner fails | A fixture with a relative window and a wall clock is not reproducible, which would silently undermine the whole conformance suite. |
| **A11** [auto] | Empty time buckets | **Not** gap-filled in v1: only buckets containing data are emitted | Surfaced by the DST fixture, whose 7-day window has two empty days. Gap-filling needs a defined fill value per measure (`0` for `count`, but `null` for `sum` per D2) and interacts with `limit`/pagination. Emitting only observed buckets is unambiguous; callers that want a dense series fill client-side. Gap-fill is a v2 item. |
| **A12** [auto] | Verification tooling | Repo-local only: `cargo-mutants` via `cargo install --root ./tools`, DuckDB via `uv run --with duckdb`, Docker used but not installed, Pest as a Composer dev-dependency | The owner's global environment is not to be modified (see the toolchain memory). Everything the suite needs can be obtained without touching it. |
| **A13** [auto] | Timestamp zone rendering | `Z` only when `time.timezone` is literally `"UTC"`; every other zone renders a numeric offset, so `Europe/London` in winter is `+00:00` | Rendering follows the zone that was *requested*, not the offset that happens to apply, so a label's form does not change across a DST boundary. §1 was ambiguous and an implementer had to guess; now it does not. |
| **A14** [auto] | File modes set by explicit mode + `chmod`, never `umask` | `umask(2)` is process-global; the Laravel Rust adapter links the core in-process, so mutating the host's umask could affect an unrelated concurrent file creation. The engine, a dedicated process, may still scope a umask for the socket. Tested under `umask 077`. |
| **A15** [auto] | Raw event files named by `writer_id`, not `host`+`pid` | Pid reuse in a container breaks `ingest_seq` monotonicity across a restart, which D9's funnel determinism depends on. |
| **A16** [auto] | `ingest_seq` high-water mark advanced **before** appending data | A crash then leaves a gap, never a duplicate. A gap is harmless to ordering; a duplicate silently corrupts funnel step matching. A corrupt mark fails the flush rather than restarting at 1. |
| **A17** [auto] | PII is **replaced**, not dropped; an identity field containing PII becomes `h:<hmac>`, or null with no key | A shared placeholder would collapse every such user into one identity and fabricate funnel conversions — the same failure D10 avoids for null identities. Redaction runs before truncation, so truncating cannot leave half an email behind. |
| **A18** [auto] | All symlinks refused, even ones resolving inside the base dir | Makes the `openat2` path and the portable fallback behave identically. An earlier draft both implied in-base symlinks were fine and mandated `RESOLVE_NO_SYMLINKS`; those cannot both hold. |
| **A19** [owner] | Hard links, bind mounts and the old-kernel fallback | **Accepted as known limitations for v1.** Mitigated by ownership/permissions plus `astrolab:doctor` warnings on unsafe base-dir ownership and on any file with link count > 1. The fallback stays test-seam-only. Both documented in `docs/security-and-limits.md` and on the v2 list | Both attacks need local write or mount privileges, which the remote attacker in this threat model does not have. Mitigating by permissions is honest; claiming detection would not be. |
| **A20** [owner] | Go version policy | `adapters/go/go.mod` declares minimum `go 1.25` (Goravel v1.18's requirement) with **no** newer toolchain directive, so consumers need only Go >= 1.25. CI tests against 1.25 **and** latest stable | Pinning a newer toolchain in `go.mod` would force every consumer onto it for no benefit. |
| **A7** [auto] | Implementation lane | All implementation delegated to **Sonnet 5** subagents | Owner instruction, 2026-12-04. Supersedes the Codex lanes in `plan.md`. |

## v2 / later

Deferred deliberately, not overlooked:

- **CI job on an old-kernel image** to exercise the non-`openat2` containment fallback for real,
  rather than through the test seam (A19)
- Detection (not just mitigation) for hard links and bind mounts into a base directory (A19)
- Gap-filling empty time buckets (A11)
- Sliding windows for **general aggregations** (v1 has sliding for `threshold` only, A5/A9)
- `min`/`max`/`count_distinct`/`quantile` under sliding windows (needs a deque or multiset, A9)
- Nanosecond timestamp precision
- Per-step group attribution in funnels (v1 attributes to step 1)
- Unicode normalisation at ingest
- Exact decimal types beyond `i64` minor units (e.g. multi-currency arithmetic)
- Multi-source joins; `having`; sub-minute buckets; caller-supplied expressions (permanently out)
