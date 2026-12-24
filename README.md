# Astrolab

A high-performance analytics engine that aggregates app events and server logs into dashboard
metrics. One shared Rust core serves three ecosystems: **Laravel (PHP)**, **Laravel Rust**, and
**Laravel Go** (<https://go.laravel.com>). These three are the only targets.

> **Status: 0.1 is published; young.** State and open findings:
> [`docs/RESUME.md`](docs/RESUME.md); task list:
> [`tasks.md`](specs/001-astrolab-unified-analytics-engine/tasks.md).
>
> The brief's performance targets have been measured: memory is met, daily revenue is on the line of
> its 2 seconds, and the nginx one is **missed**.
> See [Targets](#targets).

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

In your application's directory:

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

### Updating

Laravel (PHP), in your application's directory:

```bash
php artisan astrolab:update
```

It shows the installed and the newest version, asks once, updates the package with Composer, puts
the matching engine binary in place (SHA-256 checked), adds new settings to your
`config/astrolab.php` (your changes stay, and a copy of the old file is kept), writes `astrolab.toml`
again and runs the doctor. `--dry-run` only looks; `--yes` does not ask. Running it again is safe.
[Details](adapters/laravel-php/README.md#updating).

### The dashboard

Laravel (PHP) applications get a dashboard at `/astrolab`: events, every report as a chart, logs, and a
health page. It is open on your own computer and closed everywhere else until you name who may see it.
[How](adapters/laravel-php/README.md#the-dashboard). Laravel Go ([how](docs/api-surface.md#the-dashboard)) and Laravel Rust ([how](adapters/laravel-rust/README.md#dashboard)) have an earlier design of these pages in this repository, not yet published: [what is left](docs/rust-and-go-later.md).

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

## Targets

Measured on an AWS `m7i-flex.large` (2 vCPU, which is **one physical core with two threads**, Intel
Xeon Platinum 8488C) with a **125 MB/s disk**, inside `docker --cpus=2 --memory=2g` with no swap, by
`scripts/perf.sh`: 3 cold runs (file cache dropped first) and 5 warm runs on each of three machines.

| Target | Cold | Warm | Peak RSS | Verdict |
|---|---|---|---|---|
| 10 M events, daily revenue, after compaction: < 2 s | 1.94 to 2.03 s | 1.76 to 1.87 s | 31 MB | **on the line**: met on two machines, 0.03 s over on a third |
| 5 GiB nginx log, slowest endpoints: < 15 s | 40.12 to 40.49 s | 21.57 to 22.30 s | 309 MB | **missed** |
| Peak RSS under 1 GB, both queries | | | 309 MB | **met** |

- **The nginx target is missed, by a wide margin.** The default `timeout_ms` of 5 s refuses the
  query; the times above are with `timeout_ms` raised to 1800000 and every other limit at its
  default. A cold run reads 5.4 GB from the disk and its time is bound by the disk's speed, so no
  engine change can bring it under 15 s on this disk. The warm time is the engine's own, and it is
  over the target too.
- The events figures are for a compacted store. Compacting the 10 M events (1.5 GB of raw files)
  takes 34 to 40 s, once. The same report over the raw files takes 13 s and is refused by the default
  `timeout_ms`.
- Other reports over the same 10 M compacted events and 200,000 users, on one machine: a threshold
  takes 1.9 s, a three-step funnel 3.0 to 3.3 s (530 MB) and a weekly retention 3.5 to 3.8 s (145 MB).
- **A funnel or a retention with a `filter` takes about 7 s at this size, and a funnel with a
  `group_by` about 11 s**: raise `timeout_ms` above its default of 5 s for those. The default memory
  limit is enough.
- These are the engine binary's times. An application using the Rust crate is compiled with its own
  release profile, so its speed differs unless it sets the same one (see
  [`adapters/laravel-rust/README.md`](adapters/laravel-rust/README.md)).

### Against PHP and MySQL

The same daily revenue over the same 10 M events, on the same kind of machine with the same 2 CPUs and
2 GB. Every method gave the same answer. Median seconds:

| | Cold | Warm | On disk |
|---|---|---|---|
| MySQL 8.4, covering index built for this query | **1.11** | **0.28** | 1,267 MB |
| MySQL 8.4, primary key only | 14.23 | 1.78 | 759 MB |
| Astrolab, compacted | 1.96 | 1.80 | 99 MB, plus 1.5 GB of raw files until they are pruned |

**MySQL is faster when an index is built for the one report you need.** Astrolab is faster cold without
such an index, and needs none chosen in advance. Method, a third index and the cost of `track()`:
[`docs/benchmarks-baseline.md`](docs/benchmarks-baseline.md).

## Licence

[MIT](LICENSE). The third-party code inside the engine binary keeps its own licences.
