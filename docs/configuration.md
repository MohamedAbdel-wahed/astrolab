# Configuration reference

Config is the **only** place a path, a credential, a limit, or an allowlist is named. A caller
can influence nothing here. Every default below is the secure default; nothing becomes less safe
if an operator never opens this file.

The three adapters express the same configuration in their framework's idiom:
`config/astrolab.php`, an `#[derive(Section)]` struct plus `.env` (Laravel Rust has no publishable
config file — see `docs/upstream-versions.md`), and for Laravel Go the environment plus the
`astrolab.NewPackage` settings function (no config file either; the dashboard's variables are in
`docs/api-surface.md`, "Laravel Go"). The engine itself reads
`astrolab.toml`. All of them map onto the same keys, shown here as TOML.

```toml
# ─── Engine binary ──────────────────────────────────────────────────────────────
[engine]
binary          = "storage/astrolab/bin/astrolab"
version         = "0.3.0"          # pinned; never "latest"
sha256          = "…"              # checked by install and doctor; unset = unverified
signature       = "…"              # cosign or minisign. NOT verified by the engine or the PHP
                                   # adapter; doctor only reports whether it is set
mode            = "auto"           # auto = daemon if reachable, else CLI. never silently neither
socket          = "storage/astrolab/astrolab.sock"   # created 0600, mode set before bind()
connect_timeout_ms = 250
# Laravel PHP also has `engine.config` and `engine.maintenance_timeout_ms`, which are NOT engine
# keys: see "Laravel PHP" below.

# ─── Storage ────────────────────────────────────────────────────────────────────
[storage]
root        = "storage/astrolab"   # doctor FAILS if this resolves under a web-served root
dir_mode    = "0750"
file_mode   = "0640"
export_dir  = "storage/astrolab/exports"
retention_days_raw      = 14       # `prune` deletes a raw file once its day is older than this AND
                                   # it is wholly compacted; data never compacted is never deleted.
                                   # Nothing is deleted unless `prune` is run
retention_days_parquet  = 400      # compacted data of older days is deleted; must be >= raw, and
                                   # neither may be 0 (a configuration error)
retention_days_rollup   = 1100     # no rollups exist yet; must not be 0

# ─── Resource limits (the authority; a caller may only lower these) ─────────────
[limits]
timeout_ms              = 5000
max_memory_mb           = 1024     # a query on compacted data can reserve about 170 MiB more than on
                                   # raw files, so a much lower value can refuse queries after compaction
max_rows_scanned        = 50_000_000
max_result_rows         = 10_000
max_group_cardinality   = 100_000
max_concurrent_queries  = 4
max_spec_bytes          = 262_144   # checked on raw bytes BEFORE parsing
max_record_bytes        = 1_048_576 # a single log line / event record. A row-count batch bound
                                    # does NOT bound bytes: one unterminated multi-GB line would
                                    # OOM before any batch check ran. Over-long records are
                                    # skipped and counted in skipped_lines.
                                    # Compaction applies the value configured when it runs:
                                    # raising it later does not bring back lines already
                                    # compacted as too long.
max_distinct_states     = 10_000_000 # accumulated aggregation state (count_distinct sets, funnel
                                     # identities, cohort members, live sliding windows).
                                     # A quantile's samples are not states: each is 8 bytes,
                                     # charged to max_memory_mb as held.
max_partitions_scanned  = 5_000      # bounds PLANNING work: an all-time window with
                                     # bucket=minute could otherwise plan ~3.65M partitions
max_response_bytes      = 8_388_608 # a larger result errors; it is never truncated silently

# ─── Ingest ─────────────────────────────────────────────────────────────────────
[ingest]
flush                  = "request_end"   # terminable middleware / buffered channel / goroutine
max_properties         = 64
max_value_bytes        = 1024
max_event_bytes        = 8192
on_oversize            = "truncate_and_warn"   # never "throw": analytics must not break checkout
writer_id              = "web-1"   # identifies this writer in `ingest_seq` ordering (D9) and
                                   # names its raw file. NOT host+pid: pid reuse in containers
                                   # would break monotonicity across a restart.

[ingest.allowlist]                 # optional per-event property allowlist, EMPTY by default.
                                   # Omit an event name to allow any property for it. For a named
                                   # event, other properties are dropped and COUNTED in
                                   # meta.warnings. The next line is an example, not a default:
# order_paid = ["amount", "city", "user_id"]

[ingest.privacy]
ip_strategy    = "truncate"   # redact | truncate | hash
hash_key_env   = "ASTROLAB_HASH_KEY"   # HMAC key; a bare hash of an IPv4 is trivially reversible
redact_emails  = true
redact_phones  = true

# ─── Sources: named, path-resolved here and nowhere else ────────────────────────
[sources.events]
kind      = "events"
queryable = []          # empty = allow any property; a non-empty list is a strict allowlist
                        # and must then also name "event" and "ts", or queries that filter
                        # by event name fail with field_not_allowed
on_invalid_money = "error"   # error | skip_record | null. default error: a silently nulled
                             # money value understates revenue, the worst available outcome

# Money fields are declared here and NOWHERE else. A spec cannot make a field money, and
# cannot make a money field inexact. Values are ALWAYS integer minor units: 45075 = 450.75 EGP.
[sources.events.money.amount]
currency = "EGP"
scale    = 2            # minor unit is 1/10^scale of the currency unit

[sources.nginx]
kind       = "logs"
parser     = "nginx_combined_request_time"
log_format = '$remote_addr - $remote_user [$time_local] "$request" $status $body_bytes_sent "$http_referer" "$http_user_agent" $request_time'
                                   # the nginx log_format directive, parsed into the canonical
                                   # field set in semantics.md §8
base_dir   = "/var/log/nginx"      # canonicalised; traversal and symlink escape rejected
glob       = "access.log*"
timezone   = "UTC"
unmatched_endpoint = "(other)"     # or "path" to keep the raw path

[[sources.nginx.endpoint_rules]]   # path templates, NOT regexes. compiled once at load.
match = "/users/:id"
[[sources.nginx.endpoint_rules]]
match = "/orders/:id/items/:item_id"

[sources.app_log]                  # Laravel PHP's own log format
kind     = "logs"
parser   = "laravel"
base_dir = "storage/logs"
glob     = "laravel*.log*"         # daily and rotated files too; compressed ones are not read.
                                   # single-component glob: only * and ?, and a leading * does
                                   # not match a dotfile
timezone = "UTC"                   # Laravel writes its log's times without a zone. In
                                   # config/astrolab.php the default is the application's app.timezone

[sources.app_log_json]             # a Laravel Rust (tracing) or Go (slog) app's JSON lines
kind     = "logs"
parser   = "jsonl"
base_dir = "storage/logs"
glob     = "app*.ndjson"

[sources.app_log_json.field_map]   # consulted by the "jsonl" parser ONLY; the "laravel" parser
ts      = "time"                   # has a fixed format and ignores it. Maps this app's field
level   = "severity"               # names onto the canonical four, so one report works across
channel = "logger"                 # all three ecosystems (tracing / slog / Monolog all differ).
message = "msg"

[sources.reporting]                # optional, requires the sqlx cargo feature
kind    = "database"
dsn_env = "ASTROLAB_REPORTING_DSN" # read-only credentials; doctor verifies by INSPECTING GRANTS
                                   # (information_schema / has_table_privilege), never by
                                   # attempting a write — see security-and-limits.md §4
tables  = { orders = ["id", "created_at", "amount", "city"] }   # table AND column allowlist

# ─── security() presets: without these, security() has no defined meaning ───────
[security]
source = "app_log"                 # unset => security() fails with security_not_configured

[security.failed_logins]
outcome_field = "outcome"
failed_value  = "failed"
actor_field   = "remote_addr"
window_mode   = "sliding"          # sliding, so 19-per-window pacing cannot evade a threshold

# ─── Reports and cache ──────────────────────────────────────────────────────────
[reports]
path        = "app/Reports"        # PHP; Rust and Go register explicitly
auto_discover = true

[cache]
store       = "default"            # the host framework's cache
default_ttl = 0                    # 0 = no caching unless a call asks with cached(n). The engine
                                   # does not cache results yet: these settings and cached(n) are
                                   # accepted and have no effect (resolution below does apply)
key_prefix  = "astrolab"
resolution  = 60                   # seconds. A relative window's `to` is floored to this, so
                                   # repeated lastDays(30) calls share a key (decision A8).
                                   # 0 disables flooring: always fresh, never a cache hit.

# ─── Dashboard: Laravel PHP, Rust and Go; the engine serves no pages and ignores this ───────
[dashboard]
enabled    = false                 # the engine's own default. Laravel PHP: true, see below
path       = "/astrolab"
gate       = "viewAstrolab"        # no token-in-query-string mode exists
```

## nginx's error log (not configured by default)

The access log says that a request failed; the error log says why. To read it, add:

```toml
[sources.nginx_errors]
kind     = "logs"
parser   = "nginx_error"           # levels get Laravel's names (warn = warning, crit = critical)
base_dir = "/var/log/nginx"
glob     = "error.log*"
timezone = "UTC"                   # nginx writes the server's local time without a zone: set it here

[[sources.nginx_errors.endpoint_rules]]   # the same rules as the access log, so that both agree
match = "/users/:id"
```

The files are usually readable only by root and the group `adm`, so the user that runs the engine must be in that
group. Compressed rotations are not read by the log viewer. See [`log-entries.md`](log-entries.md).

## Laravel PHP

`config/astrolab.php` is the one file a Laravel app edits. `astrolab:install` writes
`astrolab.toml` from it and the engine reads that file. After a change, run
`php artisan astrolab:install --engine-config`, which rewrites only that file (`--force` also
overwrites `config/astrolab.php`). The written file holds only keys the engine accepts, with `storage.root`,
`storage.export_dir`, `engine.binary`, `engine.socket`, `reports.path` and each source `base_dir`
made absolute against `base_path()`.

Keys that exist only in PHP. They are never written to `astrolab.toml`; the engine rejects a file
that contains them:

| Key | Default | Meaning |
| --- | --- | --- |
| `engine.config` | `storage/astrolab/astrolab.toml` | Where `astrolab.toml` is written. The CLI transport and `astrolab:daemon` pass it as `--config` when the file exists. Without the file the engine searches its working directory, then uses its built-in defaults. Install refuses a path under `public/` |
| `engine.maintenance_timeout_ms` | `3600000` | How long the adapter waits for `compact`, `aggregate` and `prune`, on both transports. Queries and ingest keep `limits.timeout_ms` plus one second. In `auto` mode none of these is retried over the CLI once the daemon has received it. Giving up over the socket does not stop the daemon's compaction; on the CLI it kills the engine process |
| `reports.namespace` | `App\Reports` | Namespace used by `astrolab:make-report` |
| `enabled` | `true` | `ASTROLAB_ENABLED`. Off: `track()` records nothing, there is no dashboard and nothing is scheduled. Reports the application asks for still answer. Good for tests: set it to `false` in `phpunit.xml` |
| `dashboard.enabled` | `true` | `ASTROLAB_DASHBOARD_ENABLED`. Off: no dashboard routes exist |
| `dashboard.logs` | `true` | `ASTROLAB_LOGS_ENABLED`. Off: the log pages and their link do not exist; the rest of the dashboard does. A config file without this key means on |
| `dashboard.path` | `astrolab` | `ASTROLAB_DASHBOARD_PATH`. Where the dashboard is |
| `dashboard.domain` | `null` | `ASTROLAB_DASHBOARD_DOMAIN`. Serve it on this domain only |
| `dashboard.middleware` | `['web']` | Middleware before the check of the gate, which is always there |
| `dashboard.gate` | `viewAstrolab` | The gate asked outside `APP_ENV=local`. Without a definition nobody gets in by it |
| `dashboard.password` | `null` | `ASTROLAB_PASSWORD`, a hash written by `php artisan astrolab:password`. Opens the dashboard outside `APP_ENV=local` without the application's login. Anything that is not a hash counts as none. Laravel PHP only |
| `storage.root`, `storage.export_dir` | `storage/app/astrolab`, `…/exports` | Laravel PHP keeps events apart from the engine, so that the website's user can own them |
| `dashboard.timezone` | `null` | `ASTROLAB_DASHBOARD_TIMEZONE`. Where a day begins on the dashboard's own charts; `null` = `app.timezone`. A report keeps its own |
| `schedule.enabled` | `false` | `ASTROLAB_SCHEDULE`. Schedules `astrolab:compact` daily, then `astrolab:prune` daily, neither overlapping itself. Off by default because prune deletes data past `storage.retention_days_*`: check with `astrolab:prune --dry-run` first |
| `schedule.compact_at` | `03:00` | Time of the daily compact |
| `schedule.prune_at` | `04:00` | Time of the daily prune |
| `queue.connection` | `null` | Queue connection for `exportLater()`; `null` = the default |
| `queue.queue` | `null` | Queue name for `exportLater()` |

Environment variables read by the PHP config: `ASTROLAB_BINARY`, `ASTROLAB_ENGINE_VERSION`,
`ASTROLAB_BINARY_SHA256`, `ASTROLAB_BINARY_SIGNATURE`, `ASTROLAB_MODE`, `ASTROLAB_SOCKET`,
`ASTROLAB_WRITER_ID` (`ingest.writer_id`), `ASTROLAB_SECURITY_SOURCE` (`security.source`), and
the switches in the table above. After a change run `php artisan config:clear` if the configuration is cached;
`astrolab.toml` need not be written again for the switches.

`php artisan astrolab:update` adds keys that are new in the package to a published
`config/astrolab.php`, one and two levels deep, except inside `sources`. It also moves the shipped
default of `engine.version` (`env('ASTROLAB_ENGINE_VERSION', 'x.y.z')`) to the new engine.

Where the PHP defaults differ from the TOML above:

- The shipped config declares `events` and `app_log`; `nginx` is there but commented out, because its
  directory is not the application's (0.1.0 had it on). It has no `app_log_json` or
  `reporting` source; add them yourself. The engine does not run database sources yet.
- `engine.mode` set to anything other than `auto`, `daemon` or `cli` is treated, and written, as
  `auto`.

## Laravel Rust

Settings are the `AstrolabConfig` section and environment variables; the dashboard and the switches
are `AstrolabSwitches`: `ASTROLAB_ENABLED`, `ASTROLAB_DASHBOARD_ENABLED`, `ASTROLAB_DASHBOARD_PATH`,
`ASTROLAB_DASHBOARD_DOMAIN`, `ASTROLAB_DASHBOARD_TIMEZONE` (default `UTC`) and
`ASTROLAB_LOGS_ENABLED`, with the meanings they have in PHP. A blank value is the same as unset.
Who may open the dashboard outside `APP_ENV=local` is a policy method given to the provider's
`with_gate`, not a configuration key. No log source is configured by default. See
`adapters/laravel-rust/README.md`.

## The currency minor-unit convention

**A money value is always an integer count of minor units.** `450` is **4.50**, not 450.00.
`450.75` is written `45075`. There is no implicit scaling anywhere in the system.

This is stated here, enforced at ingest (`track()` rejects a float for a declared money field
with `money_must_be_minor_units`), and carried through to the wire format as a JSON **string**
so that no language's JSON parser can round it. Full rules: `spec/v1/semantics.md §11`.

The reason the convention is blunt rather than forgiving: if `450` meant major units in one
adapter and minor units in another, every revenue figure would be wrong by 100x **and all three
adapters would still agree with each other** — so the conformance suite would pass. A convention
that conformance cannot catch has to be impossible to get wrong by construction instead.

`scale` is per field, not global, so an app recording both EGP (scale 2) and a zero-decimal
currency such as JPY (scale 0) declares each separately. `astrolab:doctor` prints every declared
money field with its currency and scale.

## Cache keys

A cache key is a hash over: spec version, the fully normalised spec document, the resolved
source configuration fingerprint, and the engine version. Three consequences worth stating:

- Changing a source's `endpoint_rules` changes the fingerprint and therefore invalidates cached
  results that those rules affected. A stale cached answer after a config change would be a
  silent wrong number.
- **The key hashes the RESOLVED window, never an unfloored one.** An early draft floored only the
  key, which the Phase 1 review showed to be a correctness bug: two `lastDays(1)` calls thirty
  minutes apart cover genuinely different windows with genuinely different counts, yet floored to
  the same key — the second call would be served the first call's answer. A wrong number, not a
  stale one.

  Under decision A3 the **core** resolves a relative window, flooring `to` to `cache.resolution`
  (A8) and aligning `from` to the bucket boundary in `time.timezone`. The key hashes that resolved
  range, so key and answer always describe the same window. `meta.effective_window` reports it. A
  caller wanting maximum freshness sets `cache.resolution = 0` or passes explicit `between()`
  instants.
- The key is computed from the normalised spec, so two adapters that build the same query from
  different idioms share a cache entry. That is intentional and is itself a conformance check:
  if PHP and Go disagree on the key, they disagree on the spec.

## What `astrolab:doctor` checks

Each is a real check that fails loudly, not a printed reminder:

1. Binary present, executable, version matches `engine.version`, SHA256 matches. The signature is
   not verified.
2. `storage.root` exists, has the configured modes, and does **not** resolve under a web root.
3. Socket, when daemon mode is active: exists, is mode 0600, owned by the app user, and answers
   a `ping` with a compatible `protocol_version`.
4. Every configured source's `base_dir` exists, canonicalises inside itself, and is readable.
4b. **Base-dir ownership and permissions are safe** — owned by the running user and not
   group/other-writable — and **no file in it has a link count greater than 1**. Both are
   *warnings* naming the path, since legitimate backup tools and log rotators create hard links;
   they are the stated mitigation for the hard-link/bind-mount limitation in
   `docs/security-and-limits.md`.
4c. The path-containment mechanism actually in force is printed (`openat2` kernel containment vs
   the portable fallback), so an operator never has to assume which one is running.
5. Database connections, when configured: reachable, and **genuinely read-only** — verified by
   inspecting the server's grant tables, and **failing** (not warning) if INSERT/UPDATE/DELETE or
   DDL is held on a configured table. An earlier design probed with a rolled-back write; that was
   retracted because a role can hold `UPDATE` on `orders` while failing the probe, and MySQL DDL
   implicitly commits.
6. Limits are internally consistent, e.g. `max_result_rows` ≤ `max_rows_scanned`.
7. `ASTROLAB_HASH_KEY` is set whenever `ip_strategy = "hash"`.
8. The discovered report list, printed — so an empty registry is caught here rather than at the
   first failing dashboard.
9. Scheduler entries for compaction and rollups are registered.
