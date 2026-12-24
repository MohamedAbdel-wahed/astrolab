# laravel-astrolab

The Astrolab adapter for [Laravel for Rust](https://laravel.com/rust) (`laravel-rust` 0.5.0). The
analytics core runs inside your application; there is no separate service.

## Install

Rust 1.100.1 or newer. In your application's directory, this adds the crate from crates.io and
registers the provider, asking once:

```bash
curl -fsSL https://github.com/MohamedAbdel-wahed/laravel-astrolab/releases/latest/download/install.sh | sh
```

By hand:

```toml
[dependencies]
laravel-astrolab = "0.1"
laravel = { package = "laravel-rust", version = "0.5" }
```

The package is `laravel-astrolab`; in code it is `astrolab_laravel`.

The dashboard and its switches are in the releases after 0.1.0; 0.1.0 has neither.

### Build profile

Cargo builds this crate and the analytics core with **your application's** release profile, not with
this repository's. The released engine binary is built with the profile below; without it, queries in
your application run slower than the figures published for the engine.

```toml
[profile.release]
lto = "fat"
codegen-units = 1
strip = true
```

`lto` and `codegen-units` are what matter for speed (`strip` only shrinks the binary), and both make
release builds take much longer.

## Register the provider

```rust,no_run
use astrolab_laravel::{AstrolabServiceProvider, Query, Report, report, reports};
use laravel::foundation::Application;

#[report("daily-revenue")]
struct DailyRevenue;

impl Report for DailyRevenue {
    fn query(&self, q: Query) -> Query {
        q.events("order_paid").sum("amount").group_by("city").daily()
    }
}

let app = Application::configure()
    .with_providers(|providers| {
        providers.add(AstrolabServiceProvider::default().with_reports(reports![DailyRevenue]));
    })
    .create();
```

A report is a unit struct with a `#[report("name")]` and an `impl Report`. A name is letters,
digits, `-` and `_`, and starts with a letter; a bad name, or two reports with one name, stops the
boot. Without the attribute, implement `ReportName` yourself.

### Without a list: `auto-discover`

```toml
laravel-astrolab = { version = "0.1", features = ["auto-discover"] }
```

Every `#[report]` linked into the program then registers itself, and `with_reports` is only needed
for reports without the attribute. It is off by default: it relies on a linker section (`linkme`),
which some `--gc-sections` and LTO setups drop, and a report in a library crate that nothing else
references may not be linked at all. Run `astrolab:doctor` to see what was found.

## Updating

Run this where the application's source is:

```bash
laravel astrolab:update
```

It shows the installed and the newest version on crates.io, says what it will run, and asks once.
Then it runs `cargo update` (and first `cargo add`, when your `Cargo.toml` asks for an older
version; your features and the rest of the line stay), builds the application, and has the new build
run the checks of `astrolab:doctor` and say what is left for you: build as you deploy, restart, and
commit `Cargo.toml` and `Cargo.lock`. If cargo fails, the application does not build or the new
build does not finish, both files are put back.

`--dry-run` shows the plan and changes nothing. `--yes` does not ask; without a terminal nothing
changes unless you give it. Nothing changes either where there is no `Cargo.toml` or no cargo, such
as a server that only has the built program, or where the crate comes from a path or a git
repository. A requirement written in `[workspace.dependencies]` is yours to raise. The command
builds with cargo's default features, in the profile of the program you ran.

Version 0.1.0 has no `astrolab:update`: from it, change the version in `Cargo.toml` yourself.

## Commands

The provider registers these:

| Command | What it does |
|---|---|
| `astrolab:install` | Creates the storage and export directories with `storage.dir_mode`, prints the `.env` keys and a `with_config` snippet. Publishes nothing. Puts a `.gitignore` in `storage/astrolab`, if there is none, so its data is not committed. |
| `astrolab:doctor` | Read-only checks of storage, log sources, hash key and money fields, and the list of reports. Exits 1 on a failure. |
| `astrolab:make-report DailyRevenue` | Writes `src/reports/daily_revenue.rs`. Never overwrites. |
| `astrolab:compact` | Moves raw events into Parquet parts and says what it did. Succeeds when there is nothing to do; fails when another compaction is running. On `SIGINT` or `SIGTERM` it stops at a safe point, keeps what it committed and exits 130. |
| `astrolab:update` | Brings the crate to the newest version; see Updating. |
| `astrolab:prune` | Deletes data past `storage.retention_days_raw` (14) and `storage.retention_days_parquet` (400) and says what it did. `--dry-run` reports the same and changes nothing. A raw file that is not fully compacted and verified is kept and counted, so run `astrolab:compact` first. Fails while a compaction or another prune is running; stops on a signal like `astrolab:compact`, and what it had deleted stays deleted. |

`astrolab:install` changes the permissions only of a directory it created, of `storage.root`, and of
an export directory inside it. A `storage.root` that is a link or that the application also uses, and
an export directory elsewhere, are left as they are.

`astrolab:doctor` runs the engine doctor's checks of storage modes, ownership, hard links, path
containment, database sources and limits, and adds the public directory, the log sources, the hash
key, money fields and the reports.

## Dashboard

The provider serves four pages at `/astrolab`: **Overview** (events and users, the most common and
the newest events), **Reports** (your reports, drawn by the kind of their query), **Logs** and
**Health** (the checks of `astrolab:doctor`). The pages, the stylesheet and the script are inside
the crate: nothing to publish and nothing to build.

**Who may open it.** Where `APP_ENV` is exactly `local`, everyone. Everywhere else nobody, with a
403, until you name a policy method, as with any other ability of your application:

```rust,no_run
use astrolab_laravel::AstrolabServiceProvider;
use laravel::auth::policy;
use laravel::foundation::Application;

#[derive(Clone)]
struct User {
    id: i64,
    is_admin: bool,
}
# impl laravel::auth::Authenticatable for User {
#     type Id = i64;
#     fn auth_id(&self) -> i64 { self.id }
#     fn auth_password(&self) -> Option<&laravel::hash::PasswordHash> { None }
#     fn remember_token(&self) -> Option<&str> { None }
# }

struct DashboardPolicy;

#[policy]
impl DashboardPolicy {
    fn view_astrolab(user: &User) -> bool {
        user.is_admin
    }
}

let app = Application::configure()
    .with_providers(|providers| {
        providers.add(
            AstrolabServiceProvider::default().with_gate(DashboardPolicy::view_astrolab),
        );
    })
    .create();
```

The policy asks about the signed-in user, so your application's authentication has to be set up.
The pages only read; every route is a GET.

| Variable | Meaning |
|---|---|
| `ASTROLAB_ENABLED` | `false`: `track()` records nothing, there is no dashboard and nothing is scheduled. Queries your code runs still answer (default `true`) |
| `ASTROLAB_DASHBOARD_ENABLED` | `false`: the dashboard has no routes (default `true`) |
| `ASTROLAB_DASHBOARD_PATH` | Where it answers (default `astrolab`) |
| `ASTROLAB_DASHBOARD_DOMAIN` | The only host it answers on (default: any) |
| `ASTROLAB_DASHBOARD_TIMEZONE` | The IANA zone of the times and days on the pages (default `UTC`) |
| `ASTROLAB_LOGS_ENABLED` | `false`: no log pages and no link to them (default `true`) |

**The log pages** chart each log source you configure (below), list its entries with filters and a
search, count what repeats, and show one entry with its details and stack trace. Secrets in log
lines are hidden by pattern matching, so some may remain: treat access to these pages as access to
the logs.

## Log sources

No log source is configured by default, because where an application's logs are is not something
a package can know. `events`, the store `track()` writes to, is there. Add what you have;
`app_log` reads `storage/logs/laravel*.log` the same way. This adds
nginx, with the core's documented settings (`/var/log/nginx/access.log*` with `$request_time`):

```rust,no_run
use astrolab_laravel::{AstrolabConfig, Ident, core::config::Config};
use laravel::foundation::Application;

let app = Application::configure()
    .with_config(|config, _| {
        let nginx = Ident::new("nginx").unwrap();
        let documented = Config::default().sources[&nginx].clone();
        config.section_mut::<AstrolabConfig>().core.sources.insert(nginx, documented);
    })
    .create();
```

`Config::default().sources` also has `app_log_json`, which reads JSON lines with `time`, `severity`,
`logger` and `msg` fields from `storage/logs/app*.ndjson`; check that your logging channel writes
that shape. To read a format or place of your own, insert a `core::config::SourceConfig::Logs`. `astrolab:doctor` fails when a configured log directory is
missing.

To read entries in your own code, with the same masking:

```rust,no_run
# async fn run() -> Result<(), astrolab_laravel::Error> {
use astrolab_laravel::Astrolab;

let page = Astrolab::entries("app_log")
    .levels(["error", "critical"])
    .search("payment")
    .limit(20)
    .get()
    .await?;
for entry in &page.entries {
    println!("{} {}", entry["ts"], entry["message"]);
}
// `page.next` goes to `after(..)` for the older ones; `entry["id"]` to `find(..)`.
# Ok(())
# }
```

## Schedule

Nothing is scheduled by default. With `ASTROLAB_SCHEDULE=true` (or `astrolab.schedule = true`) the
provider adds `astrolab:compact`, daily at 03:00 UTC, and `astrolab:prune`, daily at 04:00 UTC,
neither overlapping itself. That takes a cache lock: use a cache store that every scheduler process
shares, not the in-memory one. There is no `astrolab:aggregate` yet.

**Switching the schedule on also deletes data:** `astrolab:prune` removes what is past
`storage.retention_days_raw` (14 days) and `storage.retention_days_parquet` (400 days). Before you
switch it on, look at what it would delete with `astrolab:prune --dry-run`. It deletes only what is
compacted, so on an application that was never compacted, run `astrolab:compact` first and then the
dry run.

## Export

```rust,no_run
# use astrolab_laravel::{Astrolab, Error};
# async fn export() -> Result<(), Error> {
let written = Astrolab::events()
    .events("order_paid")
    .sum("amount")
    .group_by("city")
    .last_days(30)
    .export("revenue.csv")
    .await?;
println!("{} rows in {}", written.rows_written, written.filename);
# Ok(())
# }
```

The file goes under `storage.export_dir` (`storage/astrolab/exports`), by the engine's rules: the
name is a plain file name, never a path; the extension picks `.csv` or `.ndjson`; the file appears
complete or not at all, with mode 0640; and an existing file is refused with
`Error::ExportTargetExists` unless `output(..)` set `overwrite`. Parquet and compression return
`Error::ExportUnsupported`.

## Configuration

There is no published config file. Set these environment variables, or change `AstrolabConfig` in
your application's `with_config` through `config.section_mut::<AstrolabConfig>()`:

| Variable | Meaning |
|---|---|
| `ASTROLAB_STORAGE_ROOT` | Root of the event store (default `storage/astrolab`) |
| `ASTROLAB_WRITER_ID` | Writer name in event files (default `web-1`); unique per process that writes |
| `ASTROLAB_HASH_KEY` | Secret for hashing, read by the core |
| `ASTROLAB_TIMEOUT_MS`, `ASTROLAB_MAX_MEMORY_MB` | Query time and memory ceilings |
| `ASTROLAB_MAX_ROWS_SCANNED`, `ASTROLAB_MAX_RESULT_ROWS` | Query size ceilings |
| `ASTROLAB_SCHEDULE` | Schedule `astrolab:compact` and `astrolab:prune`, which deletes data past retention (default `false`) |

Relative storage and log directories are resolved against the application's base path
(`APP_BASE_PATH`, default `.`, which is the working directory). `Astrolab::new`, used by hand,
does not do this.

`core.ingest` holds the privacy settings, size limits and the property allowlist. The allowlist is
empty by default: every property is stored, after the core's redaction. An event listed in it keeps
only the listed properties.

## Query

```rust,no_run
# async fn run() -> Result<(), astrolab_laravel::Error> {
use astrolab_laravel::Astrolab;

let result = Astrolab::events()
    .events("order_paid")
    .where_("city", "Cairo")
    .sum("amount")
    .daily()
    .last_days(30)
    .get()
    .await?;

for row in &result.rows {
    println!("{row:?}");
}
# Ok(())
# }
```

Nothing is read until `get()`. A query needs a time window. Money is an integer number of minor
units; a sum of money comes back as a decimal string.

## Reports

A registered report is looked up by name; the window and other modifiers come from the caller.

```rust,no_run
# async fn run() -> Result<(), astrolab_laravel::Error> {
use astrolab_laravel::Astrolab;

#[derive(serde::Deserialize)]
struct Revenue {
    city: String,
    amount_sum: String,
}

let result = Astrolab::report("daily-revenue").last_days(30).get().await?;
for row in result.typed::<Revenue>()? {
    println!("{} {}", row.city, row.amount_sum);
}
# Ok(())
# }
```

## Track

```rust,no_run
# async fn run() {
use astrolab_laravel::{Astrolab, props};

Astrolab::track("order_paid", props! { amount: 45_000, city: "Cairo", user_id: 7 }).await;
Astrolab::track("app_opened", props! {}).await;
# }
```

`track()` only buffers in memory and returns nothing: it never does I/O and never fails the
request. `user_id`, `session_id`, `anon_id` and `ts` are the event's own columns; an event with no
`ts` is stamped when tracked.

The buffer (5000 events) is written through the core on a blocking thread by the
`astrolab:flush` tick, every second and at shutdown, and again when the service is dropped. Ticks
run in the server and queue workers, not in other console commands: there, call
`laravel::resolve::<Astrolab>().await?.flush().await` if you track many events.

Events are **lost** when the buffer is full, when a write fails (no retry), when the core rejects
them, and when the process is killed. All but the last are logged as a warning with counts and
error codes, never names or values.

## Test with the fake

The fake validates queries, records them and records tracked events. It reads and writes nothing.

```rust,no_run
# use astrolab_laravel::{Astrolab, props};
# async fn test(app: laravel::foundation::Application) {
let fake = app.swap(Astrolab::fake());
fake.fake_report("daily-revenue", vec![]);

Astrolab::track("order_paid", props! { city: "Cairo" }).await;
Astrolab::report("daily-revenue").last_days(7).get().await.unwrap();

fake.assert_tracked("order_paid", |p| p["city"] == "Cairo");
fake.assert_queried_count(1);
# }
```

`assert_nothing_tracked`, `assert_queried` and `assert_nothing_queried` are there too.

## Not supported yet

- `cached()`: running such a query returns `Error::CacheUnsupported`.
- Parquet and compressed export.
- `astrolab:aggregate`.
- Error-rate division: `error_rate()` returns `requests` and `errors` counts, not a ratio.
- Retrying or persisting tracked events that could not be written.
