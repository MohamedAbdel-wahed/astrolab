# Resume notes — updated 2026-12-22

Work was paused on 2026-12-05 pending an AWS vCPU quota increase, with all AWS resources destroyed,
and has since resumed. Not everything is pushed: compare each branch with `origin`.

**Targets (owner, 2026-12-22, decision D18):** the three official Laravels only: PHP, Rust and Go
(go.laravel.com).

## Where things stand

| Phase | State |
| --- | --- |
| 1 — design and contract | **done**, on `main` |
| 2a — spec types, errors, config, limits, result | **done**, on `main` |
| 2b — sources, parsers, path containment, redaction, ingest | **done**, on `main` |
| 2c — planner, four analyses, conformance runner, DuckDB oracle | **done**, on `main` |
| 3 — Laravel PHP adapter | **done**, on `main` |
| **2d — engine CLI + daemon** | on branch `phase-2d`, not yet on `main` |
| 2e — compaction, rollups, generator, benchmarks | in progress (`phase-2e`) |
| 4 — Laravel Rust adapter | first slice, on branch `laravel-rust` |
| 5 — Go adapter + Laravel Go package | done on `phase-2d`; not run against the real engine |
| 6 — docs, measured benchmarks, dashboard | not started |
| `examples/laravel-demo` + `TRY-IT.md` | on branch `demo` — **the owner's manual test** |

The `phase-2d` test failures listed here on 2026-12-05 were fixed (`f374db5`, `afbe7ae`).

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
3. **Supply-chain gates**: `deny.toml` now exists (`b6d45f5`) and `serde_json` was raised for three
   advisories (`ccf9333`). Checks 1f/1g are in `verify.sh`.
4. **Three verification checks remain blocked on Phase 2e**: 8 crash recovery, 9 concurrency,
   10 performance. Check 11 (daemon fallback) needs `deploy/aws/scripts/daemon_kill.sh`, which was
   deliberately not written — it belongs with the adapters.
5. **Check 5 (cross-adapter identity) cannot run until Phases 4 and 5 exist.** Per decision A21 the
   demo was deliberately sequenced ahead of them, so the demo proves the PHP adapter works end to
   end, not that the three adapters agree.
6. Fixed: the Laravel 11 constraint is dropped (`fc6f8d4`).
7. Fixed: `astrolab:install` writes `astrolab.toml` (`ad8be71`).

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
