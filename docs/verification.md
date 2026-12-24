# Verification suite

Owner requirement (2026-12-04): **all verification is run by the project, not the owner.** The
owner tests manually only at the very end, in a real Laravel project. `scripts/verify.sh` is built
incrementally; the parts that apply run at the end of every phase and their results appear in that
phase's summary.

Failures are fixed and re-run, not reported — the owner hears about a failure only if it is a true
blocker.

## The eleven checks, and when each becomes live

| # | Check | Live from | Notes |
| --- | --- | --- | --- |
| 1 | **Gates** — `fmt`, `clippy -D warnings`, and every existing adapter's tests (`cargo test`, `pest`, `go test -race`) | 2a | Adapter tests activate as each adapter lands |
| 2 | **Mutation testing** — `cargo-mutants` on the core; report survival rate, add tests until meaningful survivors die, list accepted survivors with reasons | 2c | Needs real logic to mutate; running it against type definitions alone is noise |
| 3 | **Independent oracle** — 1 M events + 1 GB nginx log compared against **DuckDB**: counts, money sums in minor units, `count_distinct`, p95 via `quantile_cont`, daily/hourly buckets in `Africa/Cairo` and a DST zone | 2c | The strongest check in the suite: an engine agreeing with itself proves nothing |
| 4 | **Hand-calculated cases** — funnel, retention, threshold on tiny datasets with expected values derived by hand in the fixture READMEs | 2c | Already authored: 9 fixtures with hand-derived arithmetic |
| 5 | **Cross-adapter identity** — same input, byte-identical normalized output from PHP, Laravel Rust and Go | 5 | Needs all three adapters |
| 6 | **Attack suite** — traversal, symlink escape, oversize spec, unknown fields, duplicate JSON keys, huge numbers, high-cardinality `group_by`, deep nesting. Each a clean error; no crash, hang or OOM | 2a (partial) → 2d | Schema-level cases run now; runtime cases need the engine |
| 7 | **Secret leak** — `SENTINEL_SECRET_9f3a` in `.env` and DB config, trigger every error path, grep all stdout/stderr/logs/exports. **Zero matches** | 2a (partial) → 3 | The Phase 1 review proved the old "no `PathBuf`" claim was false; this is the real test |
| 8 | **Crash recovery** — kill `compact`/`aggregate` at several points, re-run, assert no duplicates and no lost events | 2e | Needs compaction |
| 9 | **Concurrency** — 50 parallel `track()` writers plus queries during compaction; no corrupted lines, exact counts | 2e | |
| 10 | **Performance** — in `docker --memory=2g --cpus=2`, 10 M events + 5 GB nginx log; report wall time and peak RSS against the brief's targets. SC-005 gates on its target. A missed SC-003 or SC-004 prints TARGET MISSED with the figure and gates on a regression ceiling (measured worst plus 15 %, `scripts/perf.py`) | 2e | Numbers published as measured, including misses (Principle VII) |
| 11 | **Daemon resilience** — kill the daemon mid-query; PHP and Go fall back to the CLI or fail cleanly | 2d/3/5 | |

## One version at a time

The three versions are tested apart (owner, 2026-12-24). A run is for Laravel PHP unless `--for` says otherwise, and
builds nothing of the other two. The engine is tested with PHP, which runs on it. Check 5 compares the three, so it runs
only with `--for all`.

## Tooling — all repo-local (decision A12)

Nothing in this suite installs into the owner's global environment:

| Tool | How it is obtained |
| --- | --- |
| `cargo-mutants` | `cargo install --root ./tools cargo-mutants` -> `./tools/bin`, gitignored |
| DuckDB | `uv run --with duckdb python ...` — an ephemeral uv environment, no system package |
| Docker | already present (29.10.1) and used only to *run* a container, nothing installed |
| Pest | a Composer dev-dependency inside `adapters/laravel-php`, so in-repo by nature |

## Usage

```bash
./scripts/verify.sh              # Laravel PHP and the engine: what is developed now
./scripts/verify.sh --for rust   # only Laravel Rust; --for go: only Laravel Go
./scripts/verify.sh --for all    # the three, and check 5, which compares them
./scripts/verify.sh --only 1,6   # selected checks
./scripts/verify.sh --list       # what is live and what is pending
```

Every check prints `PASS` / `FAIL` / `SKIP` with a reason, and the script exits non-zero if any
check fails. `SKIP` is only ever "not applicable at this phase" or "tool unavailable" — never a
silent pass.

## Mutation testing: an open quality gap (recorded 2026-12-04)

A scoped sweep over `core/src/plan`, `core/src/exec` and `core/src/limits/runtime.rs` was
interrupted after 67 outcomes — my own `rsync --delete` removed its `mutants.out/` working
directory mid-run, which is now excluded in both `sync.sh` scripts. The partial result is
nonetheless a real signal and must not be filed away as noise:

**67 survived, 1 caught.**

Survivors cluster in `core/src/exec/mod.rs`:

- `order_and_page` — comparison operators (`!=` -> `==`, `>` -> `>=`), the
  `time.bucket != None` and `window_mode == Tumbling` match guards, and whole match arms can all
  be altered or deleted with no test noticing.
- `push_row` — arithmetic mutations survive, including `+` -> `*` and `+` -> `-`.
- `infer_type` — `!=` -> `==` survives.

This matters because `spec/v1/semantics.md` §5 makes **row order part of the result**, and §7 fixes
the column layout per query kind. The 11 conformance fixtures do compare row order, so the
implication is that their orderings do not *discriminate* — every fixture happens to produce the
same order under the mutated comparator. A fixture that cannot fail is not covering the rule.

**Required before Phase 2 is called complete:** re-run the sweep against a stable tree, then add
tests until these die — specifically ordering cases where ascending and descending genuinely
differ, a tumbling-vs-sliding threshold ordering case, and direct coverage of `push_row`'s
arithmetic. Any survivor that is then deliberately accepted gets listed here with its reason.
