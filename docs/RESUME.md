# Resume notes — paused 2026-12-05

Work was paused pending an AWS vCPU quota increase. **All AWS resources were destroyed**; see
"Restarting" below. Nothing is lost: everything is committed and pushed.

## Where things stand

| Phase | State |
| --- | --- |
| 1 — design and contract | **done**, on `main` |
| 2a — spec types, errors, config, limits, result | **done**, on `main` |
| 2b — sources, parsers, path containment, redaction, ingest | **done**, on `main` |
| 2c — planner, four analyses, conformance runner, DuckDB oracle | **done**, on `main` |
| 3 — Laravel PHP adapter | **done**, on `main` (372 Pest tests) |
| **2d — engine CLI + daemon** | **branch `phase-2d`, 1 failing test** (see below) |
| 2e — compaction, rollups, generator, benchmarks | not started |
| 4 — Laravel Rust adapter | not started |
| 5 — Go adapter + Goravel | not started |
| 6 — docs, measured benchmarks, dashboard | not started |
| `examples/laravel-demo` + `TRY-IT.md` | not started — **the owner's manual test** |

`main` is green. `phase-2d` holds the engine and is one assertion away.

## The one failing test, and why it is probably the test

`engine/tests/attacks.rs:163`,
`attack_64_concurrent_real_queries_against_max_concurrent_queries_4`:

```
assert_eq!(ok + busy, 64)    ->  left: 60, right: 64
```

64 concurrent queries against `max_concurrent_queries = 4` with `--acquire-timeout-ms 0` produced
**60 × (`ok` or `too_busy`) and 4 × `timeout`**. Every reply was a well-formed, typed error; nothing
crashed, hung or returned partial rows, and the daemon answered `ping` afterwards.

So the engine behaved correctly and the assertion is too strict. A query that acquires a slot and
then exceeds `timeout_ms` under contention on a 2-vCPU host is *supposed* to return `timeout` — that
is a typed limit error, exactly what `docs/security-and-limits.md` §5 requires. The fix is to accept
`ok | too_busy | timeout` and keep asserting that nothing else appears, that at least one of each of
`ok` and `too_busy` occurs, and that the daemon survives.

**Do not simply widen the assertion without re-reading §5** — the valuable part of this test is that
the set of outcomes is closed.

## Open findings, in priority order

1. **Mutation testing has never completed meaningfully.** Four separate attempts were spoiled: a
   full-disk crash, an `rsync --delete` that removed `mutants.out/` mid-sweep, a `grep -c`
   counting bug that let the check report PASS on zero outcomes, and `examine_globs` scoped to
   Phase 2c files so a Phase 2d `--in-diff` run found "No mutants to filter". The counting bug and
   the globs are fixed; the sweep itself is still owed.
   The one partial result that did run reported **67 survivors against 1 caught** in
   `core/src/exec/mod.rs` — `order_and_page` comparison operators and match guards, `push_row`
   arithmetic (`+` -> `*` survives), `infer_type`. See `docs/verification.md`.
   A ready-to-use brief for killing the ordering cluster is at
   `/tmp/.../scratchpad/codex-ordering-tests.txt` — regenerate it if the scratchpad is gone.
2. **`verify.sh` check 2 is now opt-in**: `--mutants-in-diff <base>`, `--mutants-diff-file <path>`
   (needed on the runner, which has no `.git`), or `--with-mutants` for a full sweep. The owner's
   standing instruction: run `--in-diff` per sub-phase and include it in the phase summary, and run
   one full sweep on the big box during the benchmark window with `--jobs` matching the vCPUs.
3. **`cargo audit` and `cargo deny` have never run.** Checks 1f/1g skip because the tools were never
   installed on the runner. `deny.toml` does not exist yet either.
4. **Three verification checks remain blocked on Phase 2e**: 8 crash recovery, 9 concurrency,
   10 performance. Check 11 (daemon fallback) needs `deploy/aws/scripts/daemon_kill.sh`, which was
   deliberately not written — it belongs with the adapters.
5. **Check 5 (cross-adapter identity) cannot run until Phases 4 and 5 exist.** Per decision A21 the
   demo was deliberately sequenced ahead of them, so the demo proves the PHP adapter works end to
   end, not that the three adapters agree.
6. **`illuminate/support ^11.0` is effectively unsatisfiable** — every Laravel 11.x release has open
   advisories that Composer blocks by default. The constraint probably has to drop to `^12.0`.
7. **Nothing converts `config/astrolab.php` into the `astrolab.toml` the engine reads.** The engine
   accepts `--config`; wiring `astrolab:install` to emit a matching TOML is still owed.

## Restarting

### AWS
Everything was destroyed. To bring the dev runner back:

```bash
cd deploy/aws && ./scripts/up.sh      # recreates instance, key pair, security group
./scripts/sync.sh && ./scripts/run.sh verify
```

The benchmark host (`deploy/aws-bench`, `c7i.4xlarge`) was never launched. It needs the EC2
**"Running On-Demand Standard instances"** quota, code **`L-1216C47A`**, raised to at least **16**
(or 18 if the dev runner runs alongside it). `servicequotas:GetServiceQuota` is denied to this IAM
user, so the quota cannot be read from here and a real launch is the first test of it.

Both Terraform states are local and gitignored, so a destroyed stack leaves no stale state.

### The build rule that must not be forgotten
**Never run `cargo` on the owner's laptop.** It has limited disk and a local build filled it twice,
once destroying two hours of work. All compiling happens on the runner via
`deploy/aws/scripts/{sync,run}.sh`, and `sync.sh` must be re-run after every edit.
