# Public API of the three adapters, side by side

Same concepts, same order of operations, same resulting spec document. Names are idiomatic
per language: `camelCase` fluent methods in PHP, `snake_case` async in Rust, `PascalCase` with
an explicit `ctx` in Laravel Go.

Every builder below is a **spec builder**, not a query executor. Nothing touches a source until
the terminal call (`get` / `export` / `stream`). The builder's only output is a spec document
that the core validates — which is why all three adapters can be thin.

## Concept map

| Concept | Laravel PHP | Laravel Rust | Go (Laravel Go) |
| --- | --- | --- | --- |
| Record an event | `Astrolab::track($name, $props)` | `Astrolab::track(name, props)` | `astrolab.Track(ctx, name, props)` |
| Named report | `Astrolab::report('daily-revenue')` | `Astrolab::report("daily-revenue")` | `astrolab.From(ctx).Report("daily-revenue")` |
| Ad-hoc events | `Astrolab::events()`, or `Astrolab::events('order_paid')` for named events | `Astrolab::events()` | `astrolab.New()` |
| Log source | `Astrolab::logs('nginx')` | `Astrolab::logs("nginx")` | `astrolab.OnLogs("nginx")` |
| Funnel | `Astrolab::funnel([...])` | `Astrolab::funnel([...])` | `astrolab.Funnel(...)` |
| Retention | `Astrolab::retention('e')` | `Astrolab::retention("e")` | `astrolab.Retention("e")` |
| Security presets | `Astrolab::security()` | `Astrolab::security()` | `astrolab.From(ctx).Security()` |
| Absolute window | `->between($from, $to)` | `.between(from, to)` | `.Between(from, to)`, `.BetweenTime(from, to)` |
| Relative window | `->lastDays(30)`, `->lastHours(24)` | `.last_days(30)`, `.last_hours(24)` | `.LastDays(30)`, `.LastHours(24)` |
| Filter | `->where('city', 'Cairo')` | `.where("city", "Cairo")` | `.WhereEq("city", "Cairo")` |
| Measures | `->sum('amount')`, `->countDistinct('user_id')` | `.sum("amount")`, `.count_distinct("user_id")` | `.Sum("amount", "revenue")`, `.CountDistinct("user_id", "users")` |
| Grouping | `->groupBy('city')` | `.group_by("city")` | `.GroupBy("city")` |
| Bucketing | `->daily()`, `->monthly()` | `.daily()`, `.monthly()` | `.Daily()`, `.Monthly()` |
| Cache | `->cached(600)` | `.cached(600)` | `.Cached(600)` |
| Run | `->get()` | `.get().await?` | `client.Get(ctx, query)` |
| Export | `->export('revenue.csv')` | `.export("revenue.csv").await?` | `client.Export(ctx, query, "revenue.csv")` |
| Test double | `Astrolab::fake()` | `app.swap(Astrolab::fake())` | `astrolabtest.New(t, client)` |

### Every query needs a time window

`time` is **required** by the schema and the core never guesses one — an unbounded scan is not a
sensible default for an analytics engine pointed at years of data. So every chain ends with
`between()`, `lastDays()`, `lastHours()` or another window call. A builder that reaches a terminal
`get()` without one fails locally with a clear error rather than sending an invalid spec.

### One deliberate divergence: durations

`within('1 day')` in PHP is a string because that is the Laravel idiom. In Rust it is a span —
`within(1.days())` — because Laravel Rust's own prelude provides `5.minutes()` and a string
would be the un-idiomatic choice there. In Go it is the same closed string grammar as PHP's,
`Within("1 day")`. All three normalise to
`within_seconds: 86400` in the spec, so conformance is unaffected.

The PHP string grammar is closed and strict: `^\d{1,6} (second|minute|hour|day|week)s?$`.
Anything else throws `InvalidDuration` at build time. It is not a general date-expression parser.

### Relative windows are resolved in the CORE, never in an adapter

`lastDays(30)` leaves the adapter **unresolved**, as `{"last":{"days":30}}`. The core resolves it
in `time.timezone` and reports the result in `meta.effective_window`.

**An adapter performs no calendar or timezone arithmetic at all.** That is what makes decision D16
real rather than aspirational: one pinned tzdata, one implementation, one answer. Three adapters
each doing their own date maths across PHP's `DateTime`, Rust's date crates and Go's `time` — over
differing system tzdata — is precisely the drift the core exists to prevent.

An earlier draft of this section said the opposite, and said the cache key floored the window. Both
were wrong and are withdrawn: the flooring version returned a **wrong answer** for a different
window (two `lastDays(1)` calls thirty minutes apart hashed identically while covering different
data), and adapter-side resolution put timezone arithmetic in three places. See decisions A3, A4
and A8, and `spec/v1/semantics.md` §16, which are authoritative.

---

## Laravel PHP

```php
use Astrolab\Facades\Astrolab;
use Astrolab\Report;
use Astrolab\Query;

// php artisan astrolab:make-report DailyRevenue  ->  app/Reports/DailyRevenue.php
class DailyRevenue extends Report
{
    public function query(Query $q): Query
    {
        return $q->events('order_paid')->sum('amount')->groupBy('city')->daily();
    }
}
```

```php
Astrolab::track('order_paid', ['amount' => 450, 'city' => 'Cairo']);

$result = Astrolab::report('daily-revenue')->between($from, $to)->get();
$result->rows;              // Illuminate\Support\Collection<array>
$result->meta->rowsScanned; // int
$result->meta->cacheHit;    // bool

Astrolab::report('daily-revenue')->lastDays(30)->cached(600)->get();
Astrolab::report('daily-revenue')->export('revenue.csv');     // csv | parquet | ndjson

Astrolab::funnel(['product_viewed', 'added_to_cart', 'order_paid'])
    ->identity('user_id')->within('1 day')->lastDays(30)->get();

Astrolab::retention('user_signed_up')->identity('user_id')->weekly()->days([1, 7, 30])
    ->between($from, $to)->get();

Astrolab::logs('nginx')->slowestEndpoints(10)->lastHours(24)->get();
Astrolab::logs('nginx')->errorRate()->byEndpoint()->lastHours(24)->get();

Astrolab::security()->failedLogins()->threshold(20)->perMinutes(10)->lastHours(24)->get();

Astrolab::events()->where('city', 'Cairo')->countDistinct('user_id')->monthly()->get();
```

`get()` returns `Astrolab\Result` — `rows` as a `Collection`, `meta` as a typed `Meta` object.
Not an array, so a caller cannot mistake meta for data.

Reports are resolved by **kebab-case name** from the class basename: `DailyRevenue` →
`daily-revenue`. Discovery scans the configured reports directory (default `app/Reports`) and
the map is cached in the framework cache, like Laravel's own event discovery. A name collision
is a hard error at discovery time naming both classes, never a silent last-one-wins.

## Laravel Rust

Package crate `laravel-astrolab`, which uses `astrolab` **in-process**.

```rust
use astrolab_laravel::{Query, Report, report};

/// Revenue per city per day.
#[report("daily-revenue")]   // a unit struct
pub struct DailyRevenue;

impl Report for DailyRevenue {
    fn query(&self, q: Query) -> Query {
        q.events("order_paid").sum("amount").group_by("city").daily()
    }
}
```

```rust
Astrolab::track("order_paid", props! { amount: 45_000, city: "Cairo" }).await;

let result = Astrolab::report("daily-revenue").between(from, to).get().await?;
result.rows;              // Vec<Row>, or .typed::<RevenueRow>()? for a serde struct
result.meta.rows_scanned;
result.meta.cache_hit;

Astrolab::funnel(["product_viewed", "added_to_cart", "order_paid"])
    .identity("user_id").within(1.days()).last_days(30).get().await?;

Astrolab::retention("user_signed_up").identity("user_id").weekly().days([1, 7, 30]).get().await?;

Astrolab::logs("nginx").slowest_endpoints(10).last_hours(24).get().await?;
Astrolab::security().failed_logins().threshold(20).per_minutes(10).get().await?;
```

`track` returns `()`: it only buffers, never fails and never blocks. A failed write is logged as a
count and error codes. It panics outside an application context, as `laravel::resolve` does.

Not available in Laravel Rust yet:

- `.cached(600.seconds())` builds, but `get()` returns `cache_unsupported`.
- Parquet and compressed export: `export_unsupported`.
- `astrolab:aggregate`.

`export(filename)` writes under `storage.export_dir` by the same core rules as the engine. A file
`output` is run with `export`; `get()` refuses it (`spec_invalid`).

Registration is explicit, in `src/app.rs`:

```rust
Application::configure()
    .with_providers(|providers| {
        providers.add(AstrolabServiceProvider::default().with_reports(reports![DailyRevenue]));
    })
```

The provider implements three of the documented methods. `config` discovers the
`#[derive(Section)] AstrolabConfig`; `register` binds the client and the report list, registers the
`astrolab:flush` tick and adds `astrolab:install`, `astrolab:doctor`, `astrolab:make-report`,
`astrolab:compact` and `astrolab:prune` (`--dry-run`); `boot` resolves both bindings, so a bad report name or a duplicate stops the
application. With `ASTROLAB_SCHEDULE=true`, `register` also schedules `astrolab:compact` daily at
03:00 and `astrolab:prune`, which deletes data past retention, at 04:00, both without overlapping.

### Report discovery in Rust — two paths, and why

Laravel Rust's attribute discovery (`app.discover(env!("CARGO_CRATE_NAME"))`) is documented to
scan **one crate**: the crate named in the macro. A package cannot make Laravel scan the host
application's `app` crate for a *third-party* attribute. So `#[report(..)]` cannot be
discovered the way `#[command]` is.

Two paths, and the project ships both:

1. **Explicit registration — the guaranteed path, and the default in docs.**
   ```rust
   providers.add(AstrolabServiceProvider::default().with_reports(reports![DailyRevenue, Funnels]));
   ```
   A report without the attribute implements `ReportName` next to `Report`.
2. **Link-time self-registration — the ergonomic path, behind the `auto-discover` cargo
   feature.** `#[report(..)]` pushes into a distributed slice (`linkme`), so a report in the
   app crate registers itself with no list to maintain.

Path 2 is a feature, not the default, because distributed slices depend on linker section
behaviour and are known to be fragile under some `--gc-sections` and LTO configurations. Path 1
always works. `astrolab:doctor` prints the discovered report list from whichever path is active,
so a silently-empty registry is visible immediately instead of at the first 404.

## Laravel Go

One module, `github.com/MohamedAbdel-wahed/laravel-astrolab/adapters/go`, added with `go get` and listed
in `bootstrap/app.go`. The blocks below are compiled by `adapters/go/example_test.go` and
`adapters/go/astrolabtest/example_test.go`.

```go
// bootstrap/app.go
laravel.Options{
	Packages: []laravel.Package{astrolab.NewPackage(func(s *astrolab.Settings) {
		s.Reports = []astrolab.Report{DailyRevenue{}}
		s.Sources["nginx"] = astrolab.Source{
			Kind: "logs", Parser: "nginx_combined_request_time",
			BaseDir: "/var/log/nginx", Glob: "access.log*",
			EndpointRules: []string{"/users/:id"},
		}
		s.Limits = map[string]any{"timeout_ms": 10_000}
	})},
}
```

The constructor is `NewPackage`: `astrolab.New()` is the query builder. Settings come from the
environment first (`ASTROLAB_MODE`, `ASTROLAB_SOCKET`, `ASTROLAB_BINARY`,
`ASTROLAB_BINARY_SHA256`, `ASTROLAB_ENGINE_VERSION`, `ASTROLAB_STORAGE`, `ASTROLAB_WRITER_ID`,
`ASTROLAB_SECURITY_SOURCE`, `ASTROLAB_FLUSH_INTERVAL`, `ASTROLAB_MAINTENANCE_TIMEOUT`,
`ASTROLAB_SCHEDULE`) and then from the function. A bad setting stops the application with a `*astrolab.ConfigError` naming it. There is
no publishable config file. The only HTTP routes are those of the dashboard, below.

Reports are listed in the settings; Go has no discovery.

```go
type DailyRevenue struct{}

func (DailyRevenue) Name() string { return "daily-revenue" }

func (DailyRevenue) Query(q astrolab.Query) astrolab.Query {
	return q.Events("order_paid").Sum("amount", "revenue").GroupBy("city").Daily()
}
```

Record an event through any context Laravel hands you: a request, or a job's, listener's or
command's `ctx`.

```go
func Pay(r *web.Request) *web.Response {
	// Amounts are integer minor units: 45075 is 450.75.
	err := astrolab.Track(r, "order_paid", astrolab.Props{"amount": 45075, "city": "Cairo"})
	if err != nil {
		return web.Fail(err)
	}
	return web.Text("Paid")
}
```

A server, a queue worker or a command with ticks buffers events and sends them from the
`astrolab:flush` tick, which also runs during a graceful shutdown. Elsewhere they are sent when
the command or job finishes. A buffer that is half full is sent early: in a server or worker beside
the call, which does not wait; in a one-off command by the call itself. A batch that cannot be sent
is logged and dropped. The framework
has no hook for a package at process exit, so a process that is killed, or whose background work
outlasts `SERVER_SHUTDOWN_TIMEOUT`, loses what is still buffered.

Read a report:

```go
func Revenue(ctx context.Context, from, to time.Time) error {
	client := astrolab.From(ctx)

	query, err := client.Report("daily-revenue")
	if err != nil {
		return err
	}
	result, err := client.Get(ctx, query.BetweenTime(from, to))
	if err != nil {
		return err
	}
	for _, row := range result.Rows {
		fmt.Println(row["city"], row["revenue"])
	}

	if _, err := client.Get(ctx, query.LastDays(30).Cached(600)); err != nil {
		return err
	}
	_, err = client.Export(ctx, query.LastDays(30), "revenue.csv")
	return err
}
```

The other analyses:

```go
func Analyses(ctx context.Context) error {
	client := astrolab.From(ctx)
	queries := []astrolab.Query{
		astrolab.Funnel("product_viewed", "added_to_cart", "order_paid").
			Identity("user_id").Within("1 day").LastDays(30),
		astrolab.Retention("user_signed_up").Identity("user_id").ReturnEvent("order_paid").
			Weekly().Days(1, 7, 30).LastDays(90),
		astrolab.OnLogs("nginx").SlowestEndpoints(10).LastHours(24),
		astrolab.OnLogs("nginx").ErrorRate().ByEndpoint().LastHours(24),
		client.Security().FailedLogins().Threshold(20, "gte").PerMinutes(10).LastHours(24),
		astrolab.New().WhereEq("city", "Cairo").CountDistinct("user_id", "users").Monthly().LastMonths(6),
	}
	for _, query := range queries {
		if _, err := client.Get(ctx, query); err != nil {
			return err
		}
	}
	return nil
}
```

In tests, `astrolabtest.New` swaps the engine for a fake, in the way of the framework's own
`mailtest` and `queuetest`:

```go
client := tests.New(t)
analytics := astrolabtest.New(t, client)
analytics.Report("daily-revenue", astrolab.Row{"city": "Cairo", "revenue": astrolabtest.Money{Minor: 45075, Currency: "EGP", Scale: 2}})

client.Get("/orders/1/pay").AssertOK()

analytics.AssertTracked("order_paid", func(e astrolabtest.Event) bool {
	return e.Props["city"] == "Cairo"
})
analytics.AssertTrackedCount("order_paid", 1)
analytics.AssertNotTracked("refund")
```

### Maintenance

`astrolab:compact` compacts raw event files into Parquet and prints what it did; with nothing to
do it says so and succeeds. If another compaction holds the engine's lock it fails with
`compaction_locked`. Queries give the same answers before and after. `astrolab:aggregate` still
fails: the engine answers it with `not_implemented`.

The engine's `prune` deletes what is past `storage.retention_days_raw` and
`storage.retention_days_parquet`. CLI:
`astrolab prune [--dry-run] [--retention-days-raw <n> --retention-days-parquet <n>]`. Daemon: op
`prune` with a payload object of the optional `dry_run`, `retention_days_raw` and
`retention_days_parquet`. The two numbers (both or neither) say what the caller expects the
retention to be: an engine configured otherwise, because its file is missing or it was started
before a change, refuses with `invalid_request` (`retention_mismatch`) and deletes nothing. The
PHP and Go adapters always send them; the Rust one runs in the application, on its settings. Both
transports answer
`{"raw_deleted": n, "raw_kept": n, "parts_deleted": n, "bytes_freed": n, "days_expired": n}`;
a dry run reports the same and changes nothing. It holds the compaction lock
(`compaction_locked`), takes no query slot, has no deadline and stops safely, like `compact`.

Maintenance has its own timeout, `Settings.MaintenanceTimeout` (`ASTROLAB_MAINTENANCE_TIMEOUT`, a
Go duration, default `1h`), over the daemon and the binary alike. It is the adapter's setting and
is not written to `astrolab.toml`. In auto mode a maintenance operation goes to the binary only if
the daemon certainly did not receive it.

Stopping the command (its `ctx` ends) stops the waiting. **It does not stop a compaction the daemon
is running**: that goes on, and a second one meanwhile is refused with `compaction_locked`. A
compaction run by the binary is killed; what it had committed stays, and the next run takes up the
rest. The same holds when the timeout passes.

With `ASTROLAB_SCHEDULE=true`, `astrolab:compact` runs daily at 03:00 and `astrolab:prune` at 04:00,
each so that it cannot overlap itself; `astrolab:aggregate` is not scheduled.
The schedule's lock lives in the application's cache; across processes or servers that do not
share it, the engine's own lock is what refuses a second compaction.

### The dashboard

The package serves the same pages as the PHP one at `/astrolab`: Overview, Reports, Logs and Health.
They are registered in the `web` middleware group, only answer GET, and take their CSS and
JavaScript from the module itself.

With `APP_ENV=local` they are open. Everywhere else they answer 403 until the application says who
may enter, with a policy of its own:

```go
astrolab.NewPackage(func(s *astrolab.Settings) {
	s.Dashboard.Authorize = func(ctx context.Context) error {
		return auth.Authorize(ctx, policies.ViewAstrolab())
	}
})
```

| Variable | Default | Meaning |
| --- | --- | --- |
| `ASTROLAB_ENABLED` | `true` | `false`: `Track` does nothing and nothing is scheduled |
| `ASTROLAB_DASHBOARD_ENABLED` | `true` | `false`: no pages |
| `ASTROLAB_DASHBOARD_PATH` | `astrolab` | where the pages are |
| `ASTROLAB_DASHBOARD_DOMAIN` | any | the only host that serves them. In production Laravel Go answers the host of `APP_URL` and its subdomains; another host needs `middleware.TrustHosts` |
| `ASTROLAB_DASHBOARD_TIMEZONE` | `UTC` | the zone of the pages |
| `ASTROLAB_LOGS_ENABLED` | `true` | `false`: no log pages |

An empty value is the same as none. To change the look of a page, put a view of the same name in
`resources/views/vendor/astrolab/`.

### Log entries

`Client.Entries` reads single entries of a log source (`docs/log-entries.md`):

```go
answer, err := astrolab.From(ctx).Entries(ctx, astrolab.EntriesRequest{
	Source: "app_log", Levels: []string{"error"}, From: time.Now().Add(-time.Hour),
})
```

An engine without this operation gives an `*astrolab.EngineError` with
`CodeNewerEngineRequired`. In tests, `LogEntries` stubs the entries and `AskedEntries` returns the
questions.

### Updating

```bash
laravel astrolab:update            # shows what it will do and asks once
laravel astrolab:update --dry-run  # only look
laravel astrolab:update --yes      # do not ask: needed without a terminal
```

It asks `go list` for the newest version, runs `go get` for it, builds the application and lets the
new build finish: it downloads the engine that version wants, checks it against the release's
`SHA256SUMS`, replaces the old one, writes `astrolab.toml` again and runs `astrolab:doctor`. If
`go get` or the build fails, `go.mod` and `go.sum` are put back. Your `toolchain` line stays as it
was. Commit `go.mod` and `go.sum`, then build and deploy as usual.

`ASTROLAB_BINARY_SHA256` in `.env` changes only if it holds the old binary's checksum; else the
line is printed. The engine is left alone if `ASTROLAB_ENGINE_VERSION` or `Settings.Version` pins
it, or if `ASTROLAB_BINARY` is not a file under `storage/astrolab`. A running daemon is not
stopped: restart it. After an interruption, run it again.

It needs `go.mod` and the `go` command, so run it where the source is, not on a server that only
has the built binary. `v0.1.0` does not have the command: run `go get
github.com/MohamedAbdel-wahed/laravel-astrolab/adapters/go@<newer version>` once first.

### Error mapping

Core error codes are stable strings. Each adapter maps code → native type, and never
string-matches a message:

| Core code | PHP | Rust | Go |
| --- | --- | --- | --- |
| `spec_invalid` | `Astrolab\Exceptions\InvalidSpec` | `astrolab::Error::SpecInvalid` | `*astrolab.SpecError`, `*astrolab.EngineError` |
| `limit_exceeded` | `LimitExceeded` | `Error::LimitExceeded { limit, value }` | `*astrolab.EngineError` |
| `timeout` | `QueryTimeout` | `Error::Timeout` | `*astrolab.EngineError` |
| `source_unknown` | `UnknownSource` | `Error::UnknownSource` | `*astrolab.EngineError` |
| `path_refused` | `PathRefused` | `Error::PathRefused { source, reason }` | `*astrolab.EngineError` |
| `money_must_be_minor_units` | `InvalidMoney` | `Error::MoneyMustBeMinorUnits` | `*astrolab.SpecError` (at `Track`), `*astrolab.EngineError` |
| `arithmetic_overflow` | `ArithmeticOverflow` | `Error::ArithmeticOverflow` | `*astrolab.EngineError` |
| `field_not_allowed` | `FieldNotAllowed` | `Error::FieldNotAllowed` | `*astrolab.EngineError` |
| `engine_unavailable` | `EngineUnavailable` | n/a (in-process) | `*astrolab.UnavailableError` |
| `compaction_locked` | `CompactionLocked` | `Error::CompactionLocked` | `*astrolab.EngineError` |
| `manifest_corrupt` | `ManifestCorrupt` | `Error::ManifestCorrupt { reason }` | `*astrolab.EngineError` |

In Go an `*astrolab.EngineError` carries the engine's `Code` (`astrolab.CodeTooBusy` and so on).

## Console commands

| Command | PHP | Laravel Rust | Laravel Go |
| --- | --- | --- | --- |
| `astrolab:install` | publishes `config/astrolab.php`, creates `storage/astrolab/`, verifies the binary | **no config to publish** — creates dirs, prints a `.env` block | no config to publish: writes `astrolab.toml` from the settings, creates the directories, verifies the binary |
| `astrolab:make-report` | yes | yes | yes |
| `astrolab:compact` | yes | yes; scheduled only with `ASTROLAB_SCHEDULE=true` | yes |
| `astrolab:aggregate` | yes | **not yet** | yes |
| `astrolab:prune` | yes | yes; scheduled only with `ASTROLAB_SCHEDULE=true` | yes |
| `astrolab:daemon` | yes | **not applicable** (in-process) | yes |
| `astrolab:doctor` | yes | yes | yes |
| `astrolab:update` | yes | **not yet** | yes: see "Updating" under Laravel Go |

`astrolab:install` genuinely differs because the frameworks differ: Laravel Rust has **no
`vendor:publish` mechanism at all** (verified — see `docs/upstream-versions.md`); package config
is a `#[derive(Section)]` struct read from the environment and overridden in `with_config`. The
adapter will not fake a publish step. `astrolab:install` there prints the `.env` keys to set and
the `with_config` snippet to paste, after creating the directories with `storage.dir_mode`. There is
no toolchain or binary to verify: the core is compiled into the application. Its `astrolab:doctor`
runs the engine's storage, ownership, hard-link, containment, database and limit checks (they live
in the core), and checks the public directory, log sources, the hash key, money fields and reports.
It has no binary, socket or scheduler check. No log source is configured by default.

## `Astrolab::fake()`

PHP: swaps the client binding for an in-memory recorder. Asserts without touching disk:
`Astrolab::assertTracked('order_paid', fn ($p) => $p['city'] === 'Cairo')`,
`assertNothingTracked()`, `assertTrackedCount(3)`, and `Astrolab::fakeReport('daily-revenue', $rows)`
to stub a result.

Rust: `app.swap(Astrolab::fake())`, per the documented Laravel Rust testing idiom, with
`fake.assert_tracked("order_paid", |p| …)`.

Laravel Go: `astrolabtest.New(t, client)` swaps the transport of the package's client and tracker
for an in-memory recorder, so events are still encoded and money still checked by the real code.
`Report` and `Result` stub rows; `AssertTracked`, `AssertNotTracked`, `AssertTrackedCount` and
`AssertNothingTracked` assert.
