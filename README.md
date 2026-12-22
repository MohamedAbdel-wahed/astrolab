# Astrolab

A high-performance analytics engine that aggregates app events and server logs into dashboard
metrics. One shared Rust core serves three ecosystems: **Laravel (PHP)**, **Laravel Rust**, and
**Go (Goravel + plain Go)**.

> **Status: PAUSED 2026-12-05**, pending an AWS vCPU quota increase. All AWS resources destroyed.
>
> **Restart here:** [`specs/001-astrolab-unified-analytics-engine/tasks.md`](specs/001-astrolab-unified-analytics-engine/tasks.md)
> — task T001 closes Phase 2d and is a ten-minute fix. Full state and the seven open findings are
> in [`docs/RESUME.md`](docs/RESUME.md).
>
> **Done and green on `main`:** the contract (Phase 1), the core library (2a–2c: spec validation,
> parsers, path containment, redaction, ingest, planner, the four analyses, conformance runner),
> and the Laravel PHP adapter (Phase 3, 372 Pest tests). The DuckDB oracle agrees with the engine
> on 20 of 20 comparisons.
>
> **On branch `phase-2d`:** the engine binary (CLI + Unix-socket daemon), one assertion from green.
>
> **Not started:** compaction and rollups (2e), the Laravel Rust and Go adapters (4, 5), the demo
> app and `TRY-IT.md`, measured benchmarks and the dashboard (6).
>
> Performance targets below are the brief's targets and remain **unverified**; per Constitution
> Principle VII this README will publish measured numbers, including misses.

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
| [`docs/upstream-versions.md`](docs/upstream-versions.md) | Laravel Rust and Goravel facts, read from the docs on 2026-12-04, with URLs |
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

## Targets (unverified — Phase 6 will replace these with measurements)

On 2 vCPU / 2 GB: 10 M events daily-revenue report < 2 s; 5 GB nginx slowest-endpoints < 15 s;
peak RAM < 1 GB. A pure-PHP/MySQL `GROUP BY` baseline will be measured on the same data and
published alongside.

## Licence

TBD — to be chosen before the first release.
