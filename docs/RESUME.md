# Where the project stands (2026-12-24)

**Targets (decision D18):** the three official Laravels only: PHP, Rust and Go (go.laravel.com).

| Phase | State |
| --- | --- |
| 1: design and contract | done |
| 2: core library, engine (CLI and daemon), compaction, rollups, first-seen index, pruning | done |
| 3: Laravel PHP adapter | done |
| 4: Laravel Rust adapter | done |
| 5: Laravel Go adapter | done; run against the real engine |
| 6: installer, release tooling, measured benchmarks, demo app | done; 0.1 is published (PHP 0.1.1) |
| 7: dashboard | Laravel PHP: done, from 0.2.0. Laravel Rust and Laravel Go: not started |

The three adapters send the same documents and give the same answers (`scripts/cross_adapter.sh`).
The measured speeds are in the [README](../README.md#targets) and
[`benchmarks-baseline.md`](benchmarks-baseline.md).

## Open

1. Signing has never run for real ([`RELEASING.md`](RELEASING.md)).
2. **SC-004 is missed**: a 5 GiB nginx log takes 22 s from memory and 40 s from a 125 MB/s disk,
   against a target of 15 s.

3. **SC-003 is on the line**: daily revenue over 10 M events took 1.96, 1.97 and 2.03 s on three
   machines, against 2 s.

## Known limits

- `kill -9` was tested at every step of compaction; a power loss was not.
- A raw file cut short by hand and written again is counted again.
- The aarch64 engine was tested under emulation only.
- The PHP and Rust adapters drop events past 5,000 between two flushes, and count what they dropped.
- A daemon whose stderr is a pipe that nobody reads can block once the pipe is full.
- `polars-parquet-format` declares a licence but ships no licence file.

## Working on it

- Checks: [`verification.md`](verification.md). They compile Rust, which needs far more disk than a
  laptop may have to spare; the owner's laptop never runs `cargo`. A build machine:
  [`../deploy/aws`](../deploy/aws).
- GitHub Actions does not run on pushes.
- Stage explicit paths, never `git add -A`.
