# Astrolab

A high-performance analytics engine that aggregates app events and server logs into dashboard
metrics. One shared Rust core serves three ecosystems: **Laravel (PHP)**, **Laravel Rust**, and
**Laravel Go** (<https://go.laravel.com>). These three are the only targets.

> **Status: in development, nothing published yet.** State and open findings:
> [`docs/RESUME.md`](docs/RESUME.md); task list:
> [`tasks.md`](specs/001-astrolab-unified-analytics-engine/tasks.md).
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

## Install

**Not published yet:** nothing below works until the first release. In your application's directory:

```bash
curl -fsSL https://github.com/MohamedAbdel-wahed/laravel-astrolab/releases/latest/download/install.sh | sh
```

It finds out whether the application is Laravel (PHP), Laravel Rust or Laravel Go, shows what it will
change, and asks once. Then it adds the package, puts the engine binary in place (PHP and Go; its
SHA-256 is checked), registers the package in Rust and Go applications that have the standard
skeleton's registration point, and runs Astrolab's install and doctor commands. An edit is kept only
if the project still builds. Anywhere else it prints the line for you to add.

- Without a terminal (CI, Docker): `curl ... | sh -s -- --yes`. To only look: `sh -s -- --dry-run`.
- PHP and Go need Linux (x86_64 or aarch64), where the engine runs.
- To read it first, download it and run `sh install.sh`.

### By hand

| You use | Add the package | Then |
| --- | --- | --- |
| Laravel (PHP) | `composer require mohamedabdel-wahed/laravel-astrolab` | engine binary, `php artisan astrolab:install` |
| Laravel Rust | `cargo add laravel-astrolab` | register the provider; no binary, the core runs inside your application |
| Laravel Go | `go get github.com/MohamedAbdel-wahed/laravel-astrolab/adapters/go@v0.1.0` | list the package, engine binary, `astrolab:install` |

The engine is one static binary. Download it from the [releases page](https://github.com/MohamedAbdel-wahed/laravel-astrolab/releases)
with `SHA256SUMS`, check it ([how, and what that proves](docs/RELEASING.md#verifying-a-download)) and
put it where `engine.binary` points. Details: [PHP](adapters/laravel-php/README.md),
[Rust](adapters/laravel-rust/README.md).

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
daemon socket is 0600; the engine binary's version and SHA256 are
pinned in configuration, and it is never auto-updated. Details and the per-attack test matrix: [`docs/security-and-limits.md`](docs/security-and-limits.md).

## Targets (unverified — Phase 6 will replace these with measurements)

On 2 vCPU / 2 GB: 10 M events daily-revenue report < 2 s; 5 GB nginx slowest-endpoints < 15 s;
peak RAM < 1 GB. A pure-PHP/MySQL `GROUP BY` baseline will be measured on the same data and
published alongside.

## Licence

[MIT](LICENSE). The third-party code inside the engine binary keeps its own licences.
