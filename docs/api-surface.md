# Public API of the three adapters, side by side

Same concepts, same order of operations, same resulting spec document. Names are idiomatic
per language: `camelCase` fluent methods in PHP, `snake_case` async in Rust, `PascalCase` with
an explicit `ctx` in Go.

Every builder below is a **spec builder**, not a query executor. Nothing touches a source until
the terminal call (`get` / `export` / `stream`). The builder's only output is a spec document
that the core validates — which is why all three adapters can be thin.

## Concept map

| Concept | Laravel PHP | Laravel Rust | Go / Goravel |
| --- | --- | --- | --- |
| Record an event | `Astrolab::track($name, $props)` | `astrolab::track(name, props)` | `astrolab.Track(ctx, name, props)` |
| Named report | `Astrolab::report('daily-revenue')` | `Astrolab::report("daily-revenue")` | `astrolab.Report("daily-revenue")` |
| Ad-hoc events | `Astrolab::events()` | `Astrolab::events()` | `astrolab.Events()` |
| Log source | `Astrolab::logs('nginx')` | `Astrolab::logs("nginx")` | `astrolab.Logs("nginx")` |
| Funnel | `Astrolab::funnel([...])` | `Astrolab::funnel([...])` | `astrolab.Funnel(...)` |
| Retention | `Astrolab::retention('e')` | `Astrolab::retention("e")` | `astrolab.Retention("e")` |
| Security presets | `Astrolab::security()` | `Astrolab::security()` | `astrolab.Security()` |
| Absolute window | `->between($from, $to)` | `.between(from, to)` | `.Between(from, to)` |
| Relative window | `->lastDays(30)`, `->lastHours(24)` | `.last_days(30)`, `.last_hours(24)` | `.LastDays(30)`, `.LastHours(24)` |
| Filter | `->where('city', 'Cairo')` | `.where("city", "Cairo")` | `.Where("city", "Cairo")` |
| Measures | `->sum('amount')`, `->countDistinct('user_id')` | `.sum("amount")`, `.count_distinct("user_id")` | `.Sum("amount")`, `.CountDistinct("user_id")` |
| Grouping | `->groupBy('city')` | `.group_by("city")` | `.GroupBy("city")` |
| Bucketing | `->daily()`, `->monthly()` | `.daily()`, `.monthly()` | `.Daily()`, `.Monthly()` |
| Cache | `->cached(600)` | `.cached(600)` | `.Cached(600)` |
| Run | `->get()` | `.get().await?` | `.Get(ctx)` |
| Export | `->export('revenue.csv')` | `.export("revenue.csv").await?` | `.Export(ctx, "revenue.csv")` |
| Test double | `Astrolab::fake()` | `app.swap(Astrolab::fake())` | `astrolab.Fake()` |

### Every query needs a time window

`time` is **required** by the schema and the core never guesses one — an unbounded scan is not a
sensible default for an analytics engine pointed at years of data. So every chain ends with
`between()`, `lastDays()`, `lastHours()` or another window call. A builder that reaches a terminal
`get()` without one fails locally with a clear error rather than sending an invalid spec.

### One deliberate divergence: durations

`within('1 day')` in PHP is a string because that is the Laravel idiom. In Rust it is a span —
`within(1.days())` — because Laravel Rust's own prelude provides `5.minutes()` and a string
would be the un-idiomatic choice there. In Go it is a `time.Duration`. All three normalise to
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

Package crate `astrolab-laravel`, which uses `astrolab` **in-process**.

```rust
use astrolab_laravel::{Astrolab, Query, Report, report};
use laravel::prelude::*;

/// Revenue per city per day.
#[report("daily-revenue")]
pub struct DailyRevenue;

impl Report for DailyRevenue {
    fn query(&self, q: Query) -> Query {
        q.events("order_paid").sum("amount").group_by("city").daily()
    }
}
```

```rust
astrolab::track("order_paid", props! { amount: 450, city: "Cairo" }).await?;

let result = Astrolab::report("daily-revenue").between(from, to).get().await?;
result.rows;              // Vec<Row>, or .typed::<RevenueRow>()? for a serde struct
result.meta.rows_scanned;
result.meta.cache_hit;

Astrolab::report("daily-revenue").last_days(30).cached(600.seconds()).get().await?;
Astrolab::report("daily-revenue").export("revenue.csv").await?;

Astrolab::funnel(["product_viewed", "added_to_cart", "order_paid"])
    .identity("user_id").within(1.days()).last_days(30).get().await?;

Astrolab::retention("user_signed_up").identity("user_id").weekly().days([1, 7, 30]).get().await?;

Astrolab::logs("nginx").slowest_endpoints(10).last_hours(24).get().await?;
Astrolab::security().failed_logins().threshold(20).per_minutes(10).get().await?;
```

Registration follows the documented Laravel Rust convention exactly — explicit, in `src/app.rs`:

```rust
Application::configure()
    .with_providers(|providers| {
        providers.add(astrolab_laravel::AstrolabServiceProvider);
    })
```

The provider implements the three documented methods and nothing else:

```rust
impl ServiceProvider for AstrolabServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        config.discover(env!("CARGO_CRATE_NAME"), env);   // loads #[derive(Section)] AstrolabConfig
    }

    fn register(&self, app: &mut Registrar) {
        app.discover(env!("CARGO_CRATE_NAME"));
        app.commands().add::<Compact>();
        app.commands().add::<Aggregate>();
        app.commands().add::<Prune>();
        app.commands().add::<Doctor>();
        app.schedule().command("astrolab:compact").daily_at("03:00");
        app.schedule().command("astrolab:aggregate").hourly();
    }

    async fn boot(&self, app: &Container) -> laravel::Result<()> {
        app.resolve::<Astrolab>().await?.doctor().await   // fail fast on bad config/permissions
    }
}
```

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
2. **Link-time self-registration — the ergonomic path, behind the `auto-discover` cargo
   feature.** `#[report(..)]` pushes into a distributed slice (`linkme`), so a report in the
   app crate registers itself with no list to maintain.

Path 2 is a feature, not the default, because distributed slices depend on linker section
behaviour and are known to be fragile under some `--gc-sections` and LTO configurations. Path 1
always works. `astrolab:doctor` prints the discovered report list from whichever path is active,
so a silently-empty registry is visible immediately instead of at the first 404.

## Go / Goravel

```go
package reports

import "github.com/MohamedAbdel-wahed/astrolab"

type DailyRevenue struct{}

func (DailyRevenue) Name() string { return "daily-revenue" }

func (DailyRevenue) Query(q *astrolab.Query) *astrolab.Query {
    return q.Events("order_paid").Sum("amount").GroupBy("city").Daily()
}
```

```go
astrolab.Track(ctx, "order_paid", astrolab.Props{"amount": 450, "city": "Cairo"})

res, err := astrolab.Report("daily-revenue").Between(from, to).Get(ctx)
res.Rows            // []astrolab.Row
res.Meta.RowsScanned
res.Meta.CacheHit

astrolab.Report("daily-revenue").LastDays(30).Cached(600 * time.Second).Get(ctx)
astrolab.Report("daily-revenue").Export(ctx, "revenue.csv")

astrolab.Funnel("product_viewed", "added_to_cart", "order_paid").
    Identity("user_id").Within(24 * time.Hour).LastDays(30).Get(ctx)

astrolab.Retention("user_signed_up").Identity("user_id").Weekly().Days(1, 7, 30).Get(ctx)
astrolab.Logs("nginx").SlowestEndpoints(10).LastHours(24).Get(ctx)
astrolab.Security().FailedLogins().Threshold(20).PerMinutes(10).Get(ctx)
astrolab.Events().Where("city", "Cairo").CountDistinct("user_id").Monthly().Get(ctx)
```

Goravel service provider, following the documented v1.18 contract:

```go
func (r *ServiceProvider) Register(app foundation.Application) {
    app.Singleton(astrolab.Binding, func(app foundation.Application) (any, error) {
        return astrolab.NewFromConfig(app.MakeConfig())
    })
}

func (r *ServiceProvider) Boot(app foundation.Application) {
    app.Commands([]console.Command{
        commands.NewInstall(), commands.NewMakeReport(), commands.NewCompact(),
        commands.NewAggregate(), commands.NewPrune(), commands.NewDaemon(), commands.NewDoctor(),
    })
    app.Publishes("github.com/MohamedAbdel-wahed/astrolab", map[string]string{
        "config/astrolab.go": app.ConfigPath("astrolab.go"),
    }, "astrolab-config")
}
```

Reports are registered explicitly — Go has no attribute discovery and faking one with `init()`
side effects would be worse than a list:

```go
astrolab.RegisterReports(reports.DailyRevenue{}, reports.Checkout{})
```

Plain-Go (non-Goravel) users call `astrolab.New(cfg)` and get the same builder off that client.
The `goravel` subpackage imports the framework; the root `astrolab` package does **not**, so a
plain-Go user never pulls Goravel into their module graph.

### Error mapping

Core error codes are stable strings. Each adapter maps code → native type, and never
string-matches a message:

| Core code | PHP | Rust | Go |
| --- | --- | --- | --- |
| `spec_invalid` | `Astrolab\Exceptions\InvalidSpec` | `astrolab::Error::SpecInvalid` | `astrolab.ErrSpecInvalid` |
| `limit_exceeded` | `LimitExceeded` | `Error::LimitExceeded { limit, value }` | `*astrolab.LimitError` |
| `timeout` | `QueryTimeout` | `Error::Timeout` | `astrolab.ErrTimeout` |
| `source_unknown` | `UnknownSource` | `Error::UnknownSource` | `astrolab.ErrUnknownSource` |
| `path_refused` | `PathRefused` | `Error::PathRefused { source, reason }` | `*astrolab.PathRefusedError` |
| `money_must_be_minor_units` | `InvalidMoney` | `Error::MoneyMustBeMinorUnits` | `astrolab.ErrInvalidMoney` |
| `arithmetic_overflow` | `ArithmeticOverflow` | `Error::ArithmeticOverflow` | `astrolab.ErrArithmeticOverflow` |
| `field_not_allowed` | `FieldNotAllowed` | `Error::FieldNotAllowed` | `astrolab.ErrFieldNotAllowed` |
| `engine_unavailable` | `EngineUnavailable` | n/a (in-process) | `astrolab.ErrEngineUnavailable` |

## Console commands

| Command | PHP | Laravel Rust | Goravel |
| --- | --- | --- | --- |
| `astrolab:install` | publishes `config/astrolab.php`, creates `storage/astrolab/`, verifies the binary | **no config to publish** — creates dirs, writes a `.env` block, verifies toolchain | `vendor:publish` + dirs |
| `astrolab:make-report` | yes | yes | yes |
| `astrolab:compact` | yes | yes | yes |
| `astrolab:aggregate` | yes | yes | yes |
| `astrolab:prune` | yes | yes | yes |
| `astrolab:daemon` | yes | **not applicable** (in-process) | yes |
| `astrolab:doctor` | yes | yes | yes |

`astrolab:install` genuinely differs because the frameworks differ: Laravel Rust has **no
`vendor:publish` mechanism at all** (verified — see `docs/upstream-versions.md`); package config
is a `#[derive(Section)]` struct read from the environment and overridden in `with_config`. The
adapter will not fake a publish step. `astrolab:install` there prints the `.env` keys to set and
the `with_config` snippet to paste, then verifies directories and permissions.

## `Astrolab::fake()`

PHP: swaps the client binding for an in-memory recorder. Asserts without touching disk:
`Astrolab::assertTracked('order_paid', fn ($p) => $p['city'] === 'Cairo')`,
`assertNothingTracked()`, `assertTrackedCount(3)`, and `Astrolab::fakeReport('daily-revenue', $rows)`
to stub a result.

Rust: `app.swap(Astrolab::fake())`, per the documented Laravel Rust testing idiom, with
`fake.assert_tracked("order_paid", |p| …)`.

Go: `astrolab.Fake()` returns a client plus a recorder; table-driven tests assert on the
recorder. The fake implements the same interface as the real client, so a compile error catches
drift between them.
