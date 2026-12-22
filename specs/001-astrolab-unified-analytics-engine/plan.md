# Implementation Plan: Astrolab unified analytics engine

**Branch**: `001-astrolab-unified-analytics-engine` | **Date**: 2026-12-04
**Spec**: `specs/001-astrolab-unified-analytics-engine/spec.md`

## Summary

One Rust core (`astrolab`) owns parsing, validation, planning and aggregation. A binary
(`astrolab-engine`) wraps it as a CLI and a Unix-socket daemon. Three adapters translate
idiomatic calls into a strict spec document and typed results back: Laravel PHP over the
socket (CLI fallback), Laravel Rust in-process, Laravel Go over the socket (CLI fallback). The
versioned JSON spec in `/spec` is the only contract, and the conformance suite in
`/spec/conformance` is what makes "identical results" a test rather than an aspiration.

## Technical Context

| Area | Choice | Version / note |
| --- | --- | --- |
| Core language | Rust, `#![forbid(unsafe_code)]` | toolchain ≥ 1.99 required by Laravel Rust (local 1.92.0 → `rustup update`) |
| Dataframe engine | Polars, lazy + streaming | predicate pushdown, column projection, partition pruning |
| Columnar storage | Parquet, partitioned `dt=YYYY-MM-DD/` | 0640, outside web roots |
| Spec validation | JSON Schema draft 2020-12 + serde `deny_unknown_fields` | differential fuzz proves agreement |
| Wire protocol | Unix socket, `u32` length-prefixed JSON, versioned | 256 KiB request cap, socket 0600 |
| PHP adapter | PHP 8.5 / Composer, Pest | `mohamedabdel-wahed/astrolab`, ns `Astrolab\` |
| Laravel Rust adapter | `laravel-rust = "=0.5.0"`, `default-features = false` | beta `0.x`; in-process core |
| Laravel Go adapter | Go 1.27, `go.laravel.com v0.5.0` | `github.com/MohamedAbdel-wahed/astrolab/adapters/go` |
| Optional SQL | `sqlx` behind a cargo feature | read-only creds, parameterised, allowlisted |
| Benchmarks | criterion | targets measured on 2 vCPU / 2 GB, published as measured |
| Fuzzing | cargo-fuzz | 5 parser targets + spec + differential target |

## Constitution Check

| Principle | How this plan satisfies it | Deviation |
| --- | --- | --- |
| I. One core, thin adapters | All logic in `core/`; adapters build specs and map errors by code | **One accepted**: `errorRate()` divides two returned columns adapter-side. Presentation, not logic — the spec has no arithmetic by design. |
| II. Spec is the only contract | Dual validation; differential fuzz target | Rust is *strictly stricter* on cross-field rules JSON Schema cannot express (`from < to`, `order_by.key` referential integrity). Direction is asserted one-way; see `spec/v1/semantics.md §1`. |
| III. Identical results | `/spec/conformance` run by all three adapters in CI; `semantics.md` fixes nulls, quantiles, order, bucket labels | none |
| IV. Deny by default | Closed schema, named sources, allowlists, six clamped limits | **One accepted**: in-process timeout is cooperative and memory is advisory for the Laravel Rust adapter. Documented, tested, with the daemon offered as the hard-limit deployment. |
| V. Safe typed errors | Stable codes; error type cannot hold a `PathBuf`; Display test asserts no storage root appears | none |
| VI. Test-first + fuzzing | Fixture → failing test → implementation; fuzz targets in Phase 2 | none |
| VII. Measured, not claimed | SC-003..005 labelled unverified until benchmarked | none |
| VIII. Pinned, verified deps | `docs/upstream-versions.md` records versions, dates, URLs | Signing tool (cosign vs minisign) undecided; neither installed. Must be chosen before Phase 6. |

Both accepted deviations are in Principles I and IV, which the constitution says require the
owner's explicit written approval. **They are listed in the Phase 1 hand-off for that approval.**

## Project Structure

### Documentation (this feature)

```
specs/001-astrolab-unified-analytics-engine/
├── spec.md            # what and why
├── plan.md            # this file
└── tasks.md           # generated per phase, not all at once
docs/
├── architecture.md            # layout, wire protocol, data layout, rollup rules
├── api-surface.md             # three adapters side by side
├── security-and-limits.md     # threat model, controls, attack matrix
└── upstream-versions.md       # pinned Laravel Rust / Laravel Go facts
spec/v1/
├── astrolab-spec-1.0.json     # the contract
├── semantics.md               # binding meaning
├── CHANGELOG.md               # deferred decisions, recorded
└── examples/{,invalid/}
spec/conformance/              # fixture format + fixtures
```

### Source Code (repository root)

See `docs/architecture.md` for the full annotated tree. Four build units: `core/`, `engine/`,
`adapters/{laravel-php,laravel-rust,go}/`, plus `examples/dashboard/`.

## Phased delivery and the delegation lane map

The owner approves each phase before the next begins. Opus plans, writes briefs and reviews;
implementers write code. **No implementer self-report is trusted** — the orchestrator re-runs
every gate and reads every diff before landing (Constitution, Development Workflow §2).

| Phase | Deliverable | Implementer | Why that lane |
| --- | --- | --- | --- |
| 1 | This design: layout, spec schema, 3-adapter API, security/limits | Opus + Sonnet (fixtures, adversarial review) | Design is the orchestrator's job; fixtures are mechanical; an independent attacker finds what the author cannot |
| 2 | Core + engine + conformance runner + fuzz + benches | **Sonnet 5** | Split into 2a–2e so each lands with gates green and is reviewable. 2a (spec/errors/config/limits/result) is complete. |
| 3 | Laravel PHP adapter | **Sonnet** | Idiomatic framework plumbing, Pest tests, terminable middleware |
| 4 | Laravel Rust adapter | **Sonnet 5**, brief carrying the verbatim Laravel Rust facts | A beta API that must not be guessed; the brief supplies every signature |
| 5 | Go adapter + Laravel Go package | **Sonnet** | Framework plumbing against the pinned Laravel Go v0.5.0 contracts |
| 6 | Docs, benchmarks, Inertia + React dashboard | **Sonnet**, benchmarks run and reported by Opus | Benchmark numbers must be measured and published by the reviewer, not the implementer |

**All implementation is delegated to Sonnet 5 subagents** (owner instruction 2026-12-04, recorded
as A7 in `docs/decisions.md`); Codex is no longer used in any lane. Every brief states the goal,
the current state, what not to touch, the project's actual gate commands, and a report contract.
Opus plans, reviews, re-runs every gate, and commits.

Working mode (owner, 2026-12-04): phases no longer stop for approval. Decisions are taken using
the recommended option and recorded in `docs/decisions.md`. Work stops only for something
irreversible or destructive, a change to the public API names/shape, a weakening of a security
requirement, a change to the owner's global system, or a contradiction unresolvable within the
constitution. Each sub-phase is committed once all gates pass.

### Gate commands every brief must carry

```bash
cargo fmt --all --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all
cargo test -p astrolab --test conformance
# adapter lanes additionally:
composer audit && ./vendor/bin/pest          # PHP
go vet ./... && go test ./... && govulncheck ./...   # Go
```

> **PAUSED 2026-12-05** pending an AWS vCPU quota increase; all AWS resources destroyed.
> Restart here: [`tasks.md`](tasks.md) — T001 closes Phase 2d and is a ten-minute fix.
> Full state and open findings: [`docs/RESUME.md`](../../docs/RESUME.md).

## Revised delivery order (owner, 2026-12-04 — decision A21)

Reordered so the owner can **test by hand as early as possible**. The original order finished all
three adapters before anything was demonstrable; this one front-loads the shortest path to a
working Laravel app.

| # | Deliverable | Status |
| --- | --- | --- |
| 1 | **2d** — engine binary: CLI + Unix-socket daemon | **branch `phase-2d`, 1 assertion from green** (tasks.md T001) |
| 2 | **2e** — compaction, rollups, `first_seen` index, data generator, criterion benches | |
| 3 | **Phase 3** — Laravel PHP adapter | **done** on `main`, 372 Pest tests |
| 4 | **`examples/laravel-demo` + `docs/TRY-IT.md`** | **the owner's manual test** |
| 5 | Phase 4 — Laravel Rust adapter | |
| 6 | Phase 5 — Go adapter + Laravel Go package | |
| 7 | Rest of Phase 6 — per-adapter READMEs, spec reference, measured benchmarks, dashboard | |

Pushed to GitHub after **each green sub-phase**, not at the end.

Moving the demo ahead of Phases 4 and 5 has one consequence worth stating: verification check 5
(cross-adapter identity) cannot run until all three adapters exist, so it stays `SKIP` through the
demo. The demo therefore proves the PHP adapter works end to end, not that the three agree. That
is the right trade — a demonstrable product earlier, with the identity guarantee still enforced
before release.

## Phase 2 entry criteria (what must be true before any core code is written)

1. Owner approval of this plan, including the two accepted constitution deviations.
2. `rustup update` applied; `rustc --version` ≥ 1.99.
3. `cargo-fuzz`, `cargo-audit`, `cargo-deny` installed.
4. The open decisions below resolved — each one silently guessed is a conformance bug later.

## Open decisions — ALL RESOLVED by the owner on 2026-12-04

D1 R-7 · D2 `null` · **D3 overridden: exact `i64` minor units, not `f64`** · D4 cosign ·
D5 both paths, explicit default · D6 option (a)+(c) · D7 owner upgrades Go; plain Go before
Goravel. Rust pinned repo-locally in `rust-toolchain.toml` (1.100.1); global default untouched.
(D7 is superseded by D18, 2026-12-22: the targets are the three official Laravels.)

## Open decisions requiring the owner (historical)

| # | Decision | Default if you say nothing |
| --- | --- | --- |
| D1 | Quantile method: **linear interpolation / R-7** vs nearest-rank | R-7, so SQL and file sources agree (`semantics.md §3`) |
| D2 | `sum` over zero non-null rows → `null` vs `0` | `null` (a zero is indistinguishable from a real zero) |
| D3 | ~~Money as `f64`~~ → **DECIDED: exact `i64` minor units** | owner overrode the default; see `semantics.md §11` |
| D4 | Release signing: **cosign** (keyless, GitHub-native) vs minisign (offline key) | cosign |
| D5 | Laravel Rust report discovery: explicit list (default) + `linkme` auto-discovery behind a feature flag | ship both, explicit is the default |
| D6 | In-process hard limits: accept the cooperative-timeout caveat, or require the daemon for Laravel Rust too | accept the caveat, document it, offer the daemon |
| D7 | Go upgrade to ≥ 1.25 — needed for Goravel; who performs it | blocks Phase 5 only (superseded by D18) |

## Complexity Tracking

| Choice | Why needed | Simpler alternative rejected because |
| --- | --- | --- |
| Four query kinds instead of one generic query | Funnel, retention and threshold need different execution shapes | A single generic query would need expressions or `having`, which reopens the injection surface the closed schema exists to close |
| Unrolled `filter_d1..d4` in JSON Schema | Both validators must enforce the same depth bound | A recursive `$ref` is unbounded in schema, leaving Rust as the only enforcer — Principle II forbids one validator trusting the other |
| Two report-discovery paths in Laravel Rust | Laravel Rust's attribute discovery scans one crate and cannot see a third-party attribute in the host app | Explicit-only is less ergonomic than the brief asks; `linkme`-only is fragile under some LTO/`--gc-sections` setups |
| `endpoint` derived by config rules | Grouping by raw path explodes cardinality and answers nothing useful | Caller-supplied regex is an injection and ReDoS surface; raw path is a wrong answer |
| Per-measure filter in the spec | `errorRate()` otherwise needs two queries plus a join reimplemented three times | Two queries doubles the scan and puts join logic in adapters, violating Principle I |
