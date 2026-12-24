# Astrolab

A high-performance analytics engine that aggregates app events and server logs into dashboard
metrics. One shared Rust core serves three ecosystems: **Laravel (PHP)**, **Laravel Rust**, and
**Laravel Go** (<https://go.laravel.com>). These three are the only targets.

> **Status, 2026-12-22: in development.** Work resumed after the 2026-12-05 pause. State and open
> findings: [`docs/RESUME.md`](docs/RESUME.md); task list:
> [`tasks.md`](specs/001-astrolab-unified-analytics-engine/tasks.md).
>
> **Done on `main`:** the contract (Phase 1), the core library (2a–2c: spec validation, parsers,
> path containment, redaction, ingest, planner, the four analyses, conformance runner) and the
> Laravel PHP adapter (Phase 3). The DuckDB oracle agrees with the engine on 20 of 20 comparisons.
>
> **On branch `phase-2d`, not yet on `main`:** the engine binary (CLI + Unix-socket daemon) and the
> Laravel Go adapter (not yet run against the real engine).
>
> **On other branches:** the first slice of the Laravel Rust adapter (`laravel-rust`), the demo app
> and `TRY-IT.md` (`demo`), and part of compaction and rollups (`phase-2e`).
>
> **Not started:** the dashboard (6).
>
> The brief's performance targets have been measured: two are met and the nginx one is
> **missed**. See [Targets](#targets).

## What it does

```php
Astrolab::track('order_paid', ['amount' => 450, 'city' => 'Cairo']);

Astrolab::report('daily-revenue')->lastDays(30)->cached(600)->get();
Astrolab::funnel(['product_viewed', 'added_to_cart', 'order_paid'])->within('1 day')->get();
Astrolab::logs('nginx')->slowestEndpoints(10)->lastHours(24)->get();
Astrolab::security()->failedLogins()->threshold(20)->perMinutes(10)->get();
```

The same report, defined once, returns the same numbers from PHP, Rust and Go — because all three
send the same strict spec document to the same core, and all three run the same conformance suite.

## Design documents

| Document | What it settles |
| --- | --- |
| [`.specify/memory/constitution.md`](.specify/memory/constitution.md) | The eight binding principles, and what requires sign-off to deviate from |
| [`spec/v1/astrolab-spec-1.0.json`](spec/v1/astrolab-spec-1.0.json) | The contract: a closed query schema. No SQL, expressions, regexes or paths |
| [`spec/v1/semantics.md`](spec/v1/semantics.md) | Binding meaning: time bounds, nulls, quantiles, money, predicate typing, funnel/retention/threshold |
| [`docs/decisions.md`](docs/decisions.md) | Every binding decision with its reason, and the explicit v2 deferral list |
| [`spec/v1/CHANGELOG.md`](spec/v1/CHANGELOG.md) | Decisions taken and deferred, recorded as decisions rather than oversights |
| [`docs/configuration.md`](docs/configuration.md) | Every path, credential, limit and allowlist — including the currency minor-unit convention |
| [`spec/conformance/`](spec/conformance/) | Fixture format, manifest and the fixtures all three adapters must pass |
| [`docs/architecture.md`](docs/architecture.md) | Monorepo layout, daemon wire protocol, data layout, rollup rules |
| [`docs/api-surface.md`](docs/api-surface.md) | The three adapters' public API, side by side |
| [`docs/security-and-limits.md`](docs/security-and-limits.md) | Threat model, every control, and the attack-refused test matrix |
| [`docs/configuration.md`](docs/configuration.md) | Every path, credential, limit and allowlist — the only place they live |
| [`docs/upstream-versions.md`](docs/upstream-versions.md) | Laravel Rust and Laravel Go facts, read from the docs (dated there), with URLs |
| [`specs/001-.../plan.md`](specs/001-astrolab-unified-analytics-engine/plan.md) | Phased delivery, lane map, and the open decisions |

## Security posture in one paragraph

The caller is not trusted and the adapters are not trusted either. Every query is a closed,
size-capped, dual-validated spec document; identifiers must match
`^[a-zA-Z_][a-zA-Z0-9_.]{0,63}$`; sources are **named** in config and paths are canonicalised and
containment-checked with a TOCTOU recheck; database access is read-only, parameterised and
allowlisted; six resource limits are enforced in the engine and a breach returns a typed error
rather than an OOM or a hang; no shell string is ever built and the spec travels on stdin; the
daemon socket is 0600; release binaries are pinned, hash- and signature-verified, and never
auto-updated. Details and the per-attack test matrix: [`docs/security-and-limits.md`](docs/security-and-limits.md).

## Targets

Measured on an AWS `m7i-flex.large` (2 vCPU, which is **one physical core with two threads**, Intel
Xeon Platinum 8488C) with a **125 MB/s disk**, inside `docker --cpus=2 --memory=2g` with no swap, by
`scripts/perf.sh`: 3 cold runs (file cache dropped first) and 5 warm runs.

| Target | Cold, median / worst | Warm, median / worst | Peak RSS | Verdict |
|---|---|---|---|---|
| 10 M events, daily revenue, after compaction: < 2 s | 1.95 s / 1.96 s | 1.78 s / 1.79 s | 31 MB | **met** |
| 5 GiB nginx log, slowest endpoints: < 15 s | 40.23 s / 40.46 s | 21.78 s / 21.99 s | 309 MB | **missed** |
| Peak RSS under 1 GB, both queries | | | 309 MB | **met** |

- **The nginx target is missed, by a wide margin.** The default `timeout_ms` of 5 s refuses the
  query; the times above are with `timeout_ms` raised to 1800000 and every other limit at its
  default. A cold run reads 5.4 GB from the disk and its time is bound by the disk's speed, so no
  engine change can bring it under 15 s on this disk. The warm time is the engine's own, and it is
  over the target too.
- The events figures are for a compacted store. Compacting the 10 M events (1.5 GB of raw files)
  took 39.08 s cold and 34.17 s at worst warm, once.
- These are the engine binary's times. An application using the Rust crate is compiled with its own
  release profile, so its speed differs unless it sets the same one (see
  [`adapters/laravel-rust/README.md`](adapters/laravel-rust/README.md)).

A pure-PHP/MySQL `GROUP BY` baseline will be measured on the same data and published alongside.

## Licence

[MIT](LICENSE). The third-party code inside the engine binary keeps its own licences.
