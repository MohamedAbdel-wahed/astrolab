# Baseline: pure PHP and MySQL (SC-006), and the cost of `track()` (SC-002)

Measured 2026-12-24 on one AWS build machine: 2 vCPU Intel Xeon Platinum 8488C, 8 GB, Ubuntu 24.04.5,
an EBS volume. Scripts: `scripts/baseline.sh` (SC-006) and `scripts/baseline/track.sh` (SC-002).

# Daily revenue: PHP + MySQL (SC-006)

## Data and limits

- The 10,000,000 events of the engine's own benchmark: `generate events --count 10000000 --days 30
  --seed 7 --end 2026-12-20T00:00:00Z` (1,527 MB of NDJSON).
- The query: revenue (`order_paid.amount`, integer minor units) by day (UTC) and city; 240 rows.
- **MySQL and PHP share one cgroup**: 2 CPUs and 2 GB in total, no swap (`CPUQuota=200%`,
  `MemoryMax=2G`, `MemorySwapMax=0` on a systemd slice that is the parent of both containers; the
  script checks that it is in force).
- MySQL 8.4.13, image `mysql:8.4@sha256:40cbe63f35f4ebcf8261d4bf3eceabce8a7d0043fef38b36315206a0c91a60ea`.
  Settings that differ from the default: `innodb_buffer_pool_size=1G`, `innodb_redo_log_capacity=1G`,
  no binary log, `performance_schema=OFF`, buffer pool dump and load off (so a restart is cold),
  `secure_file_priv=''`.
- PHP 8.5 CLI, image `php:8.5-cli@sha256:50449b46baf90d8009a86cfd34d166d89c9a1b04cb44450f9e736dd9bde541bb`
  plus `pdo_mysql`, over the unix socket. PDO with native prepared statements.
- Table: InnoDB, `utf8mb4`: `id BIGINT UNSIGNED AUTO_INCREMENT PRIMARY KEY`, `ts DATETIME(3)`,
  `event VARCHAR(32)`, `user_id VARCHAR(16)`, `product_id VARCHAR(16) NULL`, `city VARCHAR(32)`,
  `amount BIGINT NULL`.

Two methods: **GROUP BY** in SQL, and **rows to PHP**: the matching rows (`event` and `ts` in the
`WHERE`) streamed unbuffered and summed in a PHP array. Time is measured inside PHP, from before the
connection to the last row. Cold: MySQL restarted and the host page cache dropped before the run.

**Every run of every method gave the engine's answer, to the minor unit** (the script fails otherwise;
total 102,034,462,552 minor units).

## Results

Median seconds (3 cold and 5 warm runs; the worst run was within 0.03 s of the median in every row).

| table | method | cold | warm | PHP peak |
|---|---|---|---|---|
| primary key only | GROUP BY | 14.23 | 1.78 | 2 MB |
| primary key only | rows to PHP | 14.23 | 1.70 | 2 MB |
| index `(event, ts, amount)` | GROUP BY | 14.60 | **0.75** | 2 MB |
| index `(event, ts, amount)` | rows to PHP | 14.59 | 0.81 | 2 MB |
| covering index `(event, ts, city, amount)` | GROUP BY | **1.11** | **0.28** | 2 MB |
| covering index `(event, ts, city, amount)` | rows to PHP | 0.96 | 0.36 | 2 MB |

The index `(event, ts, amount)` does not cover this query, which also groups by `city`; MySQL uses it
and then looks up each row (`EXPLAIN`: index range scan with index condition). The third index does
cover it (`EXPLAIN`: covering index range scan). Without an index it scans the table.

| load | |
|---|---|
| NDJSON to TSV (in PHP) | 18 s |
| `LOAD DATA INFILE` | 34 s |
| build `(event, ts, amount)` / the covering index | 47 s / 55 s |

| size on disk | data | index | `events.ibd` |
|---|---|---|---|
| primary key only | 743 MB | 0 | 759 MB |
| + `(event, ts, amount)` | 743 MB | 424 MB | 1,187 MB |
| + covering index | 743 MB | 503 MB | 1,267 MB |

## Where MySQL is as fast or faster

The engine was **not** timed by this script. The figures to compare with are its own benchmark
(check 10, `scripts/perf.sh`: the same events and the same 2 CPU / 2 GB, another run on the same
kind of machine, on the branch with the column reader): daily revenue on compacted data **1.78-1.89 s
warm, 2.04-2.06 s cold**; compaction of the 10 M events about 36-40 s; compacted parts 99 MB. Re-check
them against the latest run of check 10.

- **Warm, MySQL is as fast without any extra index** (1.78 s), **2.4 times faster** with
  `(event, ts, amount)` and **over 6 times faster** with a covering index (0.28 s).
- **Cold, MySQL with the covering index is faster too** (1.11 s against about 2.05 s).
- Astrolab is faster **cold without an index made for the query** (about 2 s against 14 s), and needs
  no index chosen in advance. Its parts are far smaller than the table (99 MB against 759-1,267 MB),
  although the raw files (1.5 GB) stay on disk until pruned.
- A covering index answers the queries it was built for. That is the honest case for MySQL: one known
  report on one table.

## nginx in plain PHP: a sample, not scaled up

The slowest endpoints (p95 and count per endpoint) of **1,000,000 lines**, read with `fgets`, matched
with `preg_match`, sorted in PHP arrays, under the same shared limit, one thread. Warm, median of 5.
Counts and p95 equal the engine's on the same lines.

| reader | time | per line | PHP peak |
|---|---|---|---|
| plain PHP | 0.77 s | 774 ns | 71 MB |
| Astrolab engine of this branch, process start included | 3.96 s | 3,964 ns | |

**Plain PHP was 5 times faster than the engine as built here**, which did not yet have the nginx speed
work; check 10 of the branch that has it reports about 660 ns per line on 36 M lines. PHP's arrays hold
every value in memory, so its memory grows with the log: nothing here says how it behaves on 5 GiB.

# `track()` (SC-002: p99 under 1 ms, no disk I/O in the call)

100,000 calls per scenario with six properties (`amount`, `city`, `user_id`, `product_id`, `coupon`,
`path`), through the public API, in an application: the Laravel PHP facade in a Testbench application
(PHP 8.5 CLI, `--cpus=2 --memory=2g`), `Astrolab::track` in a Laravel Rust test application (release
build), `astrolab.Track` from a Laravel Go HTTP handler. The buffer (5,000 events) is flushed outside
the timed call every 2,000 calls, so every call takes the full path.

| adapter, scenario | p50 µs | p99 µs | p99.9 µs | max µs |
|---|---|---|---|---|
| PHP, one caller | 1.58 | 2.85 | 19 | 4,531 |
| PHP, 4 processes at once (the worst of the four) | 3.17 | 4.89 | 1,127 | 13,922 |
| Rust, one caller | 1.00 | 2.14 | 12 | 444 |
| Rust, 8 threads at once (`record`, see below) | 1.83 | 44.9 | 1,045 | 2,888 |
| Go, one caller | 3.23 | 17.4 | 75 | 427 |
| Go, 8 goroutines at once | 6.34 | 35.0 | 3,072 | 8,525 |
| Go, one caller, nothing flushing from outside (before the fix below) | 3.23 | 16.8 | 72 | **43,969** |

**p99 is under 1 ms everywhere, by a factor of 20 or more.** The long tail of the concurrent rows is
more runnable threads or processes than the 2 CPUs.

Rust: the application context does not follow a spawned thread, so the concurrent threads call
`Astrolab::record` on the resolved service, which is what `track` calls after resolving it.

## The call that flushes

- **Go: a miss when this was measured, fixed since.** `astrolab.Track` sent the batch itself when the
  buffer was half full (2,500 events), in a server too: 40 of 100,000 calls each took **41.6 ms**
  (median; max 44 ms) with the engine run as a child process (`cli` mode; the daemon was not
  measured). In a server or worker the batch is now sent beside the call, which does not wait; a test
  holds the engine still and requires every call to return. The table's last row was not measured
  again. A one-off command still sends inside the call that fills the buffer, so that it loses nothing.
- **PHP** and **Rust** never flush inside `track()`. PHP flushes after the response or job, Rust on a
  tick. In both, events beyond 5,000 between flushes are **dropped** and counted, so a long command
  that tracks more without flushing loses them.
- A flush of 2,000 events: PHP 20.6 ms (`cli`), Go 34.3 ms (`cli`), Rust 8.9 ms (in process), medians.

## No disk I/O in the call

Shown with `strace -f` (all threads) between two marker calls, over 3,000 calls (2,000 for Go, below
the half-full mark): **no file, socket or program call** in any of the three. The check can fail: with
one file write planted in the same region it failed for all three, and on 2,600 Go calls it shows the
flush (`execve` of the engine, `fdatasync`).

One exception, outside those regions: **the first `track()` of a PHP process reads files** (27 opened)
because it autoloads the classes and builds the client. It writes nothing. Under PHP-FPM with opcache
these come from memory; that was not measured.
