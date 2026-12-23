# astrolab-laravel

The Astrolab adapter for [Laravel for Rust](https://laravel.com/rust) (`laravel-rust` 0.5.0). The
analytics core runs inside your application; there is no separate service.

## Install

The crate is not published. Depend on it by path (Rust 1.100.1 or newer):

```toml
[dependencies]
astrolab-laravel = { path = "../astrolab/adapters/laravel-rust" }
laravel = { package = "laravel-rust", version = "=0.5.0" }
```

## Register the provider

```rust,no_run
use astrolab_laravel::{AstrolabServiceProvider, Query, Report, reports};
use laravel::foundation::Application;

struct DailyRevenue;

impl Report for DailyRevenue {
    fn name(&self) -> &'static str {
        "daily-revenue"
    }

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
- File export (`output(..)` other than rows) returns `Error::ExportUnsupported`.
- The `#[report]` attribute: implement `Report` and register it on the provider.
- Error-rate division: `error_rate()` returns `requests` and `errors` counts, not a ratio.
- Retrying or persisting tracked events that could not be written.
