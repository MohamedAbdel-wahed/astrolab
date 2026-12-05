# Tasks: Astrolab unified analytics engine

**Status: PAUSED 2026-12-05**, pending an AWS vCPU quota increase. All AWS resources destroyed.
Full narrative and restart commands: [`docs/RESUME.md`](../../docs/RESUME.md).

## Start here

`main` is green. The engine is on branch **`phase-2d`** and is **one assertion from green**.
The first task below is a ten-minute fix that closes Phase 2d.

Format: `[ID] [branch] Description` — `[P]` marks tasks that can run in parallel with each other.

---

## T001 — Close Phase 2d `[phase-2d]` ← **first task on restart**

`engine/tests/attacks.rs:163` asserts `ok + busy == 64`; it got **60**, with the other 4 returning
`timeout`.

The engine is correct: those 4 acquired a slot, ran under 2-vCPU contention, and hit the timeout
watchdog — a typed limit error, which is exactly what `docs/security-and-limits.md` §5 requires.
Nothing crashed, hung, or returned partial rows, and the daemon answered `ping` afterwards.

Widen the assertion to accept `ok | too_busy | timeout`, **and keep asserting the outcome set is
closed** plus at least one `ok` and one `too_busy`. The closed-set property is the valuable part of
this test; do not replace it with a loose check.

Then: `./scripts/verify.sh --mutants-diff-file <diff>` green -> merge `phase-2d` into `main` -> push.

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

## T008 — Phase 5: Go adapter + Goravel provider `[new branch]` `[P]`

Plain Go first, then the Goravel provider. `go.mod` declares minimum `go 1.25` with **no** newer
toolchain directive (A20); CI tests 1.25 and latest stable. Unblocks check **5**, cross-adapter
identity — which has never run and is the whole premise of the project.

## T009 — Fix the Laravel 11 constraint `[main]` `[P]`

`illuminate/support ^11.0` is effectively unsatisfiable: every Laravel 11.x release has open
advisories Composer blocks by default. Likely drop to `^12.0`.

## T010 — Wire `astrolab:install` to emit `astrolab.toml` `[main]` `[P]`

Nothing converts the adapter's `config/astrolab.php` into the TOML the engine reads. The engine now
accepts `--config`; the adapter must generate a matching file.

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
