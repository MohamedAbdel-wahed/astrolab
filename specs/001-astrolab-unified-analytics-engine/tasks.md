# Tasks: Astrolab unified analytics engine

**Status: PAUSED 2026-12-05**, pending an AWS vCPU quota increase. All AWS resources destroyed.
Full narrative and restart commands: [`docs/RESUME.md`](../../docs/RESUME.md).

**Worked on 2026-12-06 without AWS** (PHP, Go and text only; no `cargo` has run on this machine
and none will): T009, T010 and **T008 part 1** are done and verified locally — 387 Pest tests and
81 Go subtests, both in seconds. T001's edits are **written but unverified**; see the task.
Nothing else below has moved. Checks that moved from SKIP to PASS: **1e** (`go test -race`).

## Start here

`main` is green. The engine is on branch **`phase-2d`**, whose two edits are written but have
**never been compiled** — the first task is to run them, not to write them.

Format: `[ID] [branch] Description` — `[P]` marks tasks that can run in parallel with each other.

---

## T001 — Close Phase 2d `[phase-2d]` ← **first task on restart**

**Edits written 2026-12-06 in `f374db5` on `phase-2d`, NOT VERIFIED — no cargo here.**

1. `engine/tests/attacks.rs` asserted `ok + busy == 64` and got **60**; the other 4 returned
   `timeout`. The engine is correct — those 4 acquired a slot, ran under 2-vCPU contention and hit
   the timeout watchdog, the typed limit error `docs/security-and-limits.md` §5 requires. The test
   now counts `ok + too_busy + timeout` and still asserts the sum is exactly 64, so the outcome set
   stays closed, plus `ok >= 1` and `too_busy >= 1`.
2. Found while looking: `Cargo.toml` said `members = ["core"]` while `engine/` has no `[workspace]`
   of its own, and `Cargo.lock` has no `astrolab-engine` entry. **As pushed, the branch did not
   build at all**; the local fix had never been committed. Now `members = ["core", "engine"]`.

On restart, in this order: build the branch (`Cargo.lock` needs its `astrolab-engine` entry, which
only a build can write), then `./scripts/verify.sh --mutants-diff-file <diff>`; only when it is
green does `phase-2d` merge into `main`. Do not merge on the strength of the commit message.

## T002 — Install the supply-chain gates `[main]` `[P]`

Checks 1f/1g have **never run**. On the runner:
`cargo install --root ./tools cargo-audit cargo-deny --locked`, then write `deny.toml`.
The constitution lists both as blocking CI gates, so they are currently claimed but unproven.

## T003 — Make mutation testing actually complete `[main]`

It has never produced a meaningful result; four attempts were spoiled by four different causes
(see `docs/verification.md`). The counting bug and `examine_globs` are fixed, so a clean run is now
possible.

Per sub-phase: `./scripts/verify.sh --mutants-in-diff <previous phase commit>`, result in the phase
summary. Full sweep: once on the `c7i.4xlarge` during the benchmark window with `--jobs` = vCPUs;
report caught/missed/timeout/unviable.

## T004 — Kill the 67 surviving mutants `[main]`

The one partial sweep reported **67 survivors against 1 caught**, clustered in
`core/src/exec/mod.rs`: `order_and_page` comparison operators and match guards, `push_row`
arithmetic (`+` -> `*` survives), `infer_type`.

`semantics.md` §5 makes row order part of the result and the fixtures do compare order — so the
implication is their orderings **do not discriminate**. Add tests whose expected order *changes*
under a mutated comparator: asc vs desc on data where they differ, `nulls: first` vs `last`, the
implicit tiebreak with no `order_by`, `bucket: none` vs a real bucket, tumbling vs sliding threshold
ordering, and `limit`/`offset` interaction.

**Precondition for declaring Phase 2 complete.**

## T005 — Phase 2e: compaction, rollups, generator, benchmarks `[new branch]`

Compaction with the idempotent checkpoint (content fingerprint, not just inode+size — a
`copytruncate` rotation defeats inode+size and silently loses events), the `first_seen` index that
decision D12 depends on, hourly/daily rollups honouring the six eligibility conditions, the data
generator, and criterion benches.

Unblocks verification checks **8** (crash recovery), **9** (concurrency) and **10** (performance).

## T006 — `examples/laravel-demo` + `docs/TRY-IT.md` `[new branch]` ← **the owner's manual test**

A fresh Laravel app using the package via a Composer path repository: a seeder generating ~90 days
of realistic EGP e-commerce events, three named reports (DailyRevenue, CheckoutFunnel,
WeeklyRetention), an Inertia + React dashboard, and a sample nginx log wired into config.

`TRY-IT.md` must contain **verified** copy-paste steps — run them before publishing them — for both
running the demo and installing Astrolab into an existing Laravel app, plus a "what to check" list
and troubleshooting.

## T007 — Phase 4: Laravel Rust adapter `[new branch]` `[P]`

In-process core, explicit `with_providers` registration, both report-discovery paths (explicit
default, `linkme` behind a cargo feature, per D5). All signatures are pinned verbatim in
`docs/upstream-versions.md` — **do not guess the Laravel Rust API**; it post-dates the model's
knowledge and the docs were read on 2026-12-04.

## T008 — Phase 5: Go adapter + Laravel Go package `[main]` `[P]` — **parts 1-4 DONE (2026-12-06, 2026-12-22); not run against the real engine**

The client first, then the Laravel Go package over it (D18, which supersedes the Goravel plan).
`go.mod` declares minimum `go 1.27` with **no** `toolchain` line. Unblocks check **5**, cross-adapter
identity — which has never run and is the whole premise of the project.

Deliberately built on `main`, not a branch: it needs no engine, so it can be verified here while
AWS is down. `go test -race` is green on go1.27.4 (31 subtests) and **verify.sh check 1e now runs
instead of skipping**.

- [x] **Part 1 — spec builder.** DONE (`f471e8c`). `adapters/go/`: `Query`, `Filter`, `Measure`, identifier and
      duration grammars, and the eight reference specs in `spec/v1/examples/` reproduced exactly,
      read from disk at test time. 18 refusal cases.
- [x] **Part 2 — transport.** DONE 2026-12-06 (`3395c07`). Socket client, CLI fallback and
      `AutoTransport`, with the fallback in `Response.FallbackReason`. 50 subtests under
      `go test -race`, against a fake daemon and a fake engine (the test binary re-executed), so
      **the protocol is verified against the documented shape, not against `astrolab daemon`** —
      re-run them against the real binary when cargo is back.
- [x] **Part 3 — typed results and ingest.** DONE 2026-12-22 (`d8937d9`, `3a22e0d`, `4b3d597`). Money stays `int64` minor units and is decoded from
      the wire STRING, never through `float64`; buffered ingest with a flush at exit.
- [x] **Part 4 — Laravel Go package.** DONE 2026-12-22 (`60e0bbf`). `NewPackage` registers the
      client and tracker as services, the `astrolab:` commands, a flush tick and an opt-in
      maintenance schedule; `astrolabtest` fakes the engine.

**Not yet run against the real engine:** the Go tests use fakes, and the engine has not read the
`astrolab.toml` this package writes.

Two coordination notes for whoever picks this up:

1. The example fixtures are read at runtime, so when `phase-2d` merges, its edits to
   `nginx-*.json` and `security-failed-logins.json` (which exist on that branch only) will make
   the Go test fail loudly until the builder calls are updated. That is the intended behaviour —
   do not "fix" it by snapshotting the fixtures.
2. Part 2 cannot be verified against the real engine without cargo. A fake daemon in Go (the
   shape of `tests/Fixtures/fake-daemon.php`) tests the transport; only check 5 tests agreement.

## T009 — Fix the Laravel 11 constraint `[main]` `[P]` — **DONE 2026-12-06 (`fc6f8d4`)**

Measured, not assumed: Composer 2.10.3 with its default advisory policy refuses **every**
`laravel/framework` release from v11.0.0 to v11.57.2 (26–32 `PKSA-*` ids each), so
`orchestra/testbench ^9.0` has no resolvable framework and the Laravel 11 matrix could never have
been run. Reproduce with
`composer update --dry-run -W --with "illuminate/support:11.*" --with "orchestra/testbench:9.*"`.

`illuminate/*` is now `^12.0` and testbench `^10.0` — what the suite runs on.
`tests/Unit/ComposerConstraintTest.php` pins it and names the two conditions for re-adding `^11.0`:
the upstream block gone **and** a green Pest run on testbench `^9.0`. `composer.lock` was refreshed
with `--lock` (resolved versions unchanged), so a fresh checkout gets no stale-lock warning.

## T010 — Wire `astrolab:install` to emit `astrolab.toml` `[main]` `[P]` — **DONE 2026-12-06 (`ad8be71`)**

`Support/EngineConfig` projects `config/astrolab.php` onto the keys the engine accepts (an
allowlist: every table in `core/src/config.rs` is `deny_unknown_fields`, so `reports.namespace`,
`schedule` and `queue` must not travel), `Support/Toml` writes it, `astrolab:install` writes the
file atomically at `storage.file_mode` and never replaces one without `--force`, and
`CliTransport` + `astrolab:daemon` pass `--config` — but only when the file exists, since an
explicit missing path is a hard error in the engine. `astrolab:doctor` reports the file as missing
or stale. Paths are absolutised: the engine resolves a relative path against its own working
directory, which for a web request is the document root.

**Open, needs cargo:** nothing has proved the engine PARSES the emitted file. The key allowlist in
`tests/Unit/EngineConfigTest.php` is transcribed from `core/src/config.rs` by hand. Add a
conformance check on the runner — `astrolab version --config <emitted>` must exit 0 — and wire it
into `scripts/verify.sh`. Also still undocumented (deliberately deferred with the rest of the
docs): `engine.config` is missing from `docs/configuration.md`, which `[engine]` otherwise mirrors
key for key.

## T011 — Phase 6 remainder `[new branch]`

Per-adapter READMEs, spec reference, security notes, the **measured** benchmark numbers (publish what
was measured, including misses — Principle VII), and the dashboard if not already done in T006.

---

## Blocked on the owner

| Item | Needed |
| --- | --- |
| Benchmark host (`c7i.4xlarge`) | EC2 quota **`L-1216C47A`** ("Running On-Demand Standard instances") raised to **≥16**, or 18 to run the dev runner alongside. `servicequotas:GetServiceQuota` is denied to this IAM user, so it cannot be read from here and a real launch is the first test of it. |

## Standing rules that must survive the pause

- **Never run `cargo` on the owner's laptop.** Limited disk; a local build filled it twice, once
  destroying two hours of work. All compiling goes through `deploy/aws/scripts/{sync,run}.sh`, and
  `sync.sh` must be re-run after every edit.
- `git add -A` is forbidden. Stage explicit paths and verify with `git diff --cached --name-only`.
- After stopping any agent, confirm with `pgrep -af cargo` that its builds died too.
- One Codex task at a time; implementation otherwise goes to Sonnet subagents.
- Push after each green sub-phase.
