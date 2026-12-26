# Astrolab for Laravel

The Laravel adapter for the Astrolab analytics engine. It builds a strict query document, sends it
to the engine binary, and returns typed results. It contains no query engine of its own.

The package is not finished. Read [What does not work yet](#what-does-not-work-yet) first.

## Requirements

- PHP 8.2 or newer, 64-bit, with `json` and `mbstring` and `tokenizer`.
- Laravel 12 or 13.
- The `astrolab` engine binary. It has only been run on Linux.

## Install

In your application's directory:

```bash
curl -fsSL https://github.com/MohamedAbdel-wahed/laravel-astrolab/releases/latest/download/install.sh | sh
```

It shows what it will do and asks once; on a server it also asks for the password that will open
`/astrolab`. Nothing in your web server or your code has to change. By hand, the same is `composer require
mohamedabdel-wahed/laravel-astrolab`, the engine binary ([below](#configuration-and-the-engine-binary))
and `php artisan astrolab:install`.

To work on the package itself, install from a checkout of [the repository](https://github.com/MohamedAbdel-wahed/laravel-astrolab):

```bash
composer config repositories.astrolab path /path/to/laravel-astrolab/adapters/laravel-php
composer require mohamedabdel-wahed/laravel-astrolab:@dev
```

`astrolab:install` publishes `config/astrolab.php`, writes and registers
`app/Providers/AstrolabServiceProvider.php`, creates `storage/astrolab/`, writes
`storage/astrolab/astrolab.toml` and checks the engine binary. The first run fails on the last
step if the binary is missing.

The engine is a separate binary that Composer does not install. Download it
from the [releases page](https://github.com/MohamedAbdel-wahed/laravel-astrolab/releases) together with `SHA256SUMS`, check it,
and put it in place (`x86_64` or `aarch64`):

```bash
sha256sum --check --ignore-missing SHA256SUMS
install -m 0755 astrolab-0.3.0-linux-x86_64 /path/to/app/storage/astrolab/bin/astrolab
```

The checksum shows that the file arrived as listed, not who built it; see
[verifying a download](https://github.com/MohamedAbdel-wahed/laravel-astrolab/blob/main/docs/RELEASING.md#verifying-a-download).
Or build it yourself from a checkout:

```bash
cargo build --release -p astrolab-engine
cp target/release/astrolab /path/to/app/storage/astrolab/bin/astrolab
```

Then check the setup with `php artisan astrolab:doctor`.

## Updating

```bash
php artisan astrolab:update            # shows what it will do and asks once
php artisan astrolab:update --dry-run  # only look
php artisan astrolab:update --yes      # do not ask: needed without a terminal
```

It does this:

1. Asks Composer for the newest version and runs `composer require
   mohamedabdel-wahed/laravel-astrolab:<version>`. If Composer refuses, you see why and nothing changes.
2. In a new process, so that the new code does it: downloads the engine that version wants, if yours
   differs, checks it against the release's `SHA256SUMS`, and replaces the old one. It changes
   `ASTROLAB_BINARY_SHA256` in `.env` only if it holds the old binary's checksum; else it prints the line.
3. Adds settings that are new to your `config/astrolab.php`, keeping your values, comments and order.
   The old file is kept in `storage/astrolab/backups`. What it cannot place safely it
   prints. It does not add to `sources`.
4. Clears Laravel's compiled views, writes `astrolab.toml` again and runs `astrolab:doctor`.

If you update with Composer alone, run it afterwards: the dashboard may show old pages, or an error, until the
compiled views are cleared.

It leaves the engine alone if `ASTROLAB_ENGINE_VERSION` is set or `engine.binary` is not a file
under `storage/astrolab`, and says what to do. It does not stop a running daemon: restart it. If a
run is interrupted, run it again.

0.2.0 and older do not have the command. Run `composer require
mohamedabdel-wahed/laravel-astrolab` once, which gets the newest version, then `php artisan astrolab:update`.

## Uninstalling

```bash
php artisan astrolab:uninstall            # shows what it will remove and asks
php artisan astrolab:uninstall --dry-run  # only look
```

Do not start with `composer remove`: `app/Providers/AstrolabServiceProvider.php` needs the package, so every page would
fail. The command takes that file and its line in `bootstrap/providers.php` out first, then the package, then
`config/astrolab.php`, the engine in `storage/astrolab`, and the `ASTROLAB_` lines in `.env`. If Composer fails, everything is put back.

- If your own code uses Astrolab, such as `Astrolab::track()` or a report, it lists the lines and changes nothing: take them out first.
- Recorded events and done marks stay, unless you say yes to the second question (or pass `--data`). Nothing brings them back.
- Your logs are not touched. If you let the website read nginx's log with `--user`, it prints how to take that back.
- Stop a running `astrolab:daemon` yourself.

## Configuration and the engine binary

`config/astrolab.php` is the only place for paths, limits, sources and allowlists. Every key is
described in [`docs/configuration.md`](https://github.com/MohamedAbdel-wahed/laravel-astrolab/blob/main/docs/configuration.md). Relative paths start at
`base_path()`.

The engine does not read PHP. It reads `astrolab.toml`, which `astrolab:install` writes from your
config. After you change the config, write it again:

```bash
php artisan astrolab:install --engine-config
```

This rewrites only `astrolab.toml`. Do not use `--force` for this: it also overwrites your
`config/astrolab.php`.

Useful environment variables: `ASTROLAB_BINARY`, `ASTROLAB_BINARY_SHA256`, `ASTROLAB_MODE`,
`ASTROLAB_SOCKET`, `ASTROLAB_WRITER_ID`, `ASTROLAB_SECURITY_SOURCE`, `ASTROLAB_HASH_KEY`.

### On and off

| In `.env` | Default | Off means |
| --- | --- | --- |
| `ASTROLAB_ENABLED` | `true` | `track()` records nothing, there is no dashboard, nothing is scheduled. Reports still answer |
| `ASTROLAB_DASHBOARD_ENABLED` | `true` | No dashboard; the rest works |
| `ASTROLAB_LOGS_ENABLED` | `true` | No log pages and no link to them; the rest of the dashboard works |
| `ASTROLAB_SCHEDULE` | `false` | Compaction and pruning are not scheduled |

In `phpunit.xml`, `<env name="ASTROLAB_ENABLED" value="false"/>` keeps your tests from recording events.

## The dashboard

Open `/astrolab` in your browser.

- **Overview**: the problems in your logs, each once, then events and users over time, the most common events and the
  newest ones. It updates itself.
- **Reports**: every class in `app/Reports` with its result, all on one page, drawn by what its query asks for: columns or
  lines over time, bars for groups, steps for a funnel, a grid for retention. The table is under each chart.
- **Logs**: read the log sources in `config/astrolab.php`, see [Logs](#logs-pages) below.
- **Health**: what is wrong, why it matters, and the line that fixes it. It leaves out what is normal on a Laravel
  server; `astrolab:doctor` prints every check. It is not in the menu: when something needs fixing, every page says so at
  its top, with a link. You can always open it at `/astrolab/health`.

With `APP_ENV=local` anyone who reaches the application can open it. Everywhere else it asks for a password. The
installer lets you choose it; to set or change it, in your application's folder:

```bash
php artisan astrolab:password
```

It works with any login your application has, or none. Only a hash is kept, as `ASTROLAB_PASSWORD` in `.env`. A new
password signs everyone out; `--remove` takes it away. After five wrong tries it makes you wait a minute.

Or let people in by your application's own login, without another password: name them in
`app/Providers/AstrolabServiceProvider.php`. This needs them to be logged in on `/astrolab` too, which is not so when your
admin area has a guard or a session cookie of its own; use the password there.

```php
protected function gate(): void
{
    Gate::define('viewAstrolab', fn ($user) => in_array($user->email, [
        'you@example.com',
    ]));
}
```

`ASTROLAB_DASHBOARD_PATH` moves it, `ASTROLAB_DASHBOARD_DOMAIN` puts it on a domain of its own, and
`ASTROLAB_DASHBOARD_TIMEZONE` says where its days begin (default: the application's timezone).

**Coming from 0.1?** Run `php artisan astrolab:update` (see [Updating](#updating)). It replaces the
`'dashboard' => ['enabled' => false]` section of your `config/astrolab.php` if you never changed it.
If you did, replace it yourself with the one in the package's [`config/astrolab.php`](config/astrolab.php).

### Logs pages

`/astrolab/logs` reads your Laravel and JSON logs, and nginx's error log:

- The newest entries first, 50 on a page, with numbered pages. What is logged while you read does not
  move them; the first page shows what is new. Every file of the log is read as one: the
  live `laravel.log`, daily files and rotated ones such as `laravel.log.1`. Compressed files (`.gz`) are not.
- Filter by time, level and text, or open one of the last 7 days. A chart shows the whole range.
- "Repeated" puts entries that differ only in numbers, ids and quoted text into one row, with a count.
- Click an entry for its message, details, exception and stack trace, and for what every log said
  in the minutes before it.

The first page of the dashboard shows each problem once, with its count and its place in your code.

- The tick beside an entry marks it as done, with everything that is the same: it is folded away, and leaves the first
  page. If it happens again after that, it shows again, as "Came back". Everyone who opens the dashboard shares the marks.

nginx's error log says why a request failed before it reached Laravel, such as a 502. To add it:

```bash
php artisan astrolab:nginx            # finds the log and asks; or name it: astrolab:nginx /path/to/error.log
php artisan astrolab:nginx --remove   # takes it away again
```

On many Ubuntu and Debian servers PHP runs as `www-data`, which may read the file already. Where it may not, the page
"Nginx errors" under Logs gives one command, `php artisan astrolab:nginx --user=…`, that opens this log for reading, and the new ones that rotation
makes in its folder. It shows what it will run as root, and asks first. Do not add
the user to the group `adm`: it may read nearly every log of the server. nginx's access log is for reports; these pages do not list it.

The Health page (and `astrolab:doctor`, for the user that runs it) names a file that cannot be read, and a Laravel log
above 500 MB, with the lines for `.env` that start a new file each day.
If the server has several sites, give each its own `error_log`: one shared file shows the errors of all.

The Overview, log and Health pages work without JavaScript. The charts, the results on the Reports page, and the warning
that something needs fixing need it. With it, the first page also updates itself every 10 seconds.

> **Logs hold private data.** Whoever has the password or passes the `viewAstrolab` gate can read them. Values that look
> like passwords, tokens and keys are replaced with `[hidden]`, but this is pattern matching and some
> secrets may remain, and names, addresses and e-mails stay. Set `ASTROLAB_LOGS_ENABLED=false` to remove
> the pages. A source's `queryable` list limits which fields are shown.

Reading entries needs engine 0.3.0 or newer. With an older one the page says so. From code:

```php
$answer = Astrolab::entries('app_log')->levels('error')->search('payment')->since(now()->subDay())->get();

$answer->entries;                             // newest first, as arrays
$answer->next;                                // pass to after() for older ones, or null
$answer->complete;                            // false: it stopped after reading its share, ask again with next
Astrolab::entries('app_log')->find($id);      // one entry in full, or null
Astrolab::entries('app_log')->groups();       // what repeats
```

In tests, `Astrolab::fake()->fakeEntries(['entries' => [...]])` answers these without an engine.

## Tracking events

```php
use Astrolab\Facades\Astrolab;

Astrolab::track('user_registered', [
    'plan'    => 'free',
    'user_id' => 42,
]);
```

The name and the properties are yours to choose.

- `track()` only adds to an in-memory buffer. The batch is sent after the response, after a queue
  job, or when a console command ends. You can also call `Astrolab::flush()`.
- `user_id`, `session_id` and `anon_id` are identity columns. `ts` (an RFC 3339 string or a
  `DateTimeInterface`) sets the event time; the default is now.
- `event`, `ingest_seq` and `writer_id` are reserved and refused.
- Names must match `^[a-zA-Z_][a-zA-Z0-9_.]{0,63}$`.
- The engine does the redaction, truncation and allowlisting, not PHP.
- `flush()` never throws. A batch that cannot be sent is dropped and logged as a warning. The
  adapter does not read the engine's ingest reply, so an event the engine rejects is not reported.
- The buffer holds at most 5000 events. Events over that are dropped and logged.

## Reports

A report is a named query in `app/Reports`. The caller chooses the time window.

```bash
php artisan astrolab:make-report NewUsers
```

```php
namespace App\Reports;

use Astrolab\Query;
use Astrolab\Report;

class NewUsers extends Report
{
    public function query(Query $q): Query
    {
        return $q->events('user_registered')->count()->groupBy('plan')->daily();
    }
}
```

```php
$result = Astrolab::report('new-users')->lastDays(30)->get();
```

The name is the class name in kebab case. Two classes with one name throw
`ReportNameCollision`. With `reports.auto_discover` off, register classes yourself:

```php
app(\Astrolab\Reports\ReportRegistry::class)->register(\App\Reports\NewUsers::class);
```

## Queries

Queries are immutable: every method returns a new one. Every query needs a time window:
`lastMinutes()`, `lastHours()`, `lastDays()`, `lastWeeks()`, `lastMonths()`, or
`between($from, $to)` (`$from` included, `$to` excluded; strings need an explicit offset).

### Aggregate

```php
Astrolab::events('order_paid')
    ->where('city', 'in', ['Cairo', 'Giza'])
    ->count('orders')
    ->sum('amount', 'revenue')
    ->countDistinct('user_id', 'buyers')
    ->groupBy('city')
    ->orderBy('revenue', 'desc')
    ->limit(10)
    ->daily()
    ->timezone('Africa/Cairo')
    ->lastDays(30)
    ->get();
```

- Measures: `count`, `sum`, `avg`, `min`, `max`, `countDistinct`, `quantile($field, 0.95)`.
  Each takes an optional output name and a `Filter` for that measure only.
- Filters: `where($field, $value)`, `where($field, $op, $value)`, `whereIn`, `whereNotIn`,
  `whereBetween`, `whereNull`, `whereNotNull`, `whereAny(Filter ...)`. Combine with
  `Filter::all()`, `Filter::any()`, `Filter::not()`.
- Buckets: `minutely`, `hourly`, `daily`, `weekly`, `monthly`, `quarterly`, `yearly`, or
  `bucket('five_minutes')`. Also `timezone()`, `weekStart()`, `timeField()`, `offset()`.

### Logs

The `nginx` source is commented out in `config/astrolab.php`: turn it on where the application can read
nginx's access log.

```php
Astrolab::logs('nginx')->slowestEndpoints(10)->lastHours(24)->get();

$result = Astrolab::logs('nginx')->errorRate()->byEndpoint()->lastHours(24)->get();
$rows = $result->withErrorRate();   // errors / requests, as error_rate
```

`errorRate()` returns the two counts, `requests` and `errors` (status 400 and above).
`withErrorRate()` divides them in PHP. A log source has no event names, so `events()` is refused
there. A report can switch to a log source with `$q->logs('nginx')`.

### Funnel

```php
use Astrolab\Filter;

Astrolab::funnel([
        'product_viewed',
        ['event' => 'added_to_cart', 'where' => Filter::where('city', 'Cairo')],
        'order_paid',
    ])
    ->identity('user_id')
    ->within('1 day')
    ->lastDays(30)
    ->get();
```

2 to 10 steps. `identity()` and `within()` are required. `within()` takes
`"<n> second|minute|hour|day|week(s)"`, up to 30 days. Only ordered funnels work: the engine
refuses `anyOrder()`.

### Retention

```php
Astrolab::retention('user_signed_up')
    ->returnEvent('order_paid')
    ->identity('user_id')
    ->weekly()
    ->days([1, 7, 30])
    ->between('2026-11-01T00:00:00Z', '2026-12-01T00:00:00Z')
    ->get();
```

An identity joins the cohort of its first-ever `user_signed_up`, even when that was before
`between()`: then it is not a new member. `cohort_size` leaves out identities whose day has not
fully passed yet (`censored`). It works with or without compaction. `weeks()` and `months()` offsets
are not supported.

### Threshold

```php
Astrolab::events('login_failed')
    ->count('attempts')
    ->groupBy('user_id')
    ->threshold(20)
    ->perMinutes(10)
    ->sliding()
    ->lastHours(24)
    ->get();
```

A threshold has exactly one measure and a window (`perSeconds`, `perMinutes`, `perHours`, at most
24 hours). Windows are `tumbling()` by default. `sliding()` works with `count` and `sum` only.

### Failed logins

```php
Astrolab::security()->failedLogins()->threshold(20)->perMinutes(10)->lastHours(24)->get();
```

Set `security.source` (or `ASTROLAB_SECURITY_SOURCE`) to a declared event or log source. The field
names come from `security.failed_logins`. Without a source you get `SecurityNotConfigured`.

## Money

A money value is an integer count of minor units: `45075` is 450.75 at scale 2. Declare money
fields under `sources.events.money`, with your currency; none is declared at first:

```php
'money' => ['amount' => ['currency' => 'USD', 'scale' => 2]],
```

Then run `php artisan astrolab:install --engine-config`. For a declared field `track()` throws `InvalidMoney` for a float or a string.

In results, a `money` column is an `int`. `rawRows` keeps the wire string. To print it:

```php
$column = $result->meta->column('amount_sum');
$text = $column->formatMinor($result->rows[0]['amount_sum']);   // "450.75"
```

`avg` and `quantile` of money are floats in minor units.

## Results and meta

`get()` returns an `Astrolab\Result`:

- `rows`: a `Collection` of associative arrays.
- `rawRows`: the same rows as received.
- `meta`: an `Astrolab\Meta`.
- `withRatio($numerator, $denominator, $as)`: rows with one column divided by another, `null`
  when the denominator is zero or null.

`Meta` has `columns` (name, type, currency, scale), `rowsScanned`, `skippedLines`,
`skippedNullIdentity`, `durationMs`, `effectiveWindow` (`from`, `to`), `effectiveLimits`,
`warnings`, `partitionsScanned`, `engineVersion`, `specVersion`, `tzdataVersion`, `transport`
(`socket`, `cli` or `fake`), `fallbackReason`, `cacheHit`, `rollupUsed` and `truncated`.

Read `warnings`, `skippedLines` and `effectiveWindow` before you trust a number.

**Caching does not work yet.** `cached($seconds)` and `cache.default_ttl` are sent to the engine,
which ignores them. `cacheHit` is always `false`.

## Exports

The engine writes the file into `storage.export_dir`. PHP never gets its path.

```php
$export = Astrolab::events()->count('orders')->daily()->lastDays(30)->export('orders.csv');
$export->filename;   // "orders.csv"

// Queued:
Astrolab::report('daily-revenue')->lastDays(30)->exportLater('revenue.ndjson');
```

- Formats: `csv` and `ndjson`. The engine refuses `parquet` and `gzip`/`zstd` compression.
- An existing file is not replaced unless you pass `overwrite: true`.
- The file name is one path component, not a path.
- `exportLater()` dispatches `Astrolab\Jobs\ExportReport` on `queue.connection` / `queue.queue`
  and does not retry. Listen for `Astrolab\Events\ExportFinished`; its `result` is an
  `ExportResult`.

## Transports

`engine.mode` picks how PHP reaches the engine:

- `daemon`: the Unix socket only. Start it with `php artisan astrolab:daemon` under a supervisor. Send its
  stderr to a file or a log that is read: once a pipe that nobody reads is full, the daemon blocks.
- `cli`: one child process per call. The payload goes over stdin, never the command line.
- `auto` (default): the socket, else the CLI.

A fallback is reported, not hidden: `meta.fallbackReason` is set, `meta.warnings` gets a
`transport_fallback:` entry, and a warning is logged. Ingest and export are not retried over the
CLI once any byte reached the daemon, so events are not written twice.

The mode must be spelled exactly. A typo is treated as `auto`.

## Commands

The engine is in `storage/astrolab`, which the user who installs owns and the website only reads. Events are in
`storage/app/astrolab`, which the website makes with the first one and nobody else can read. So run commands that work on
them, such as `astrolab:compact`, as the website's user, often `www-data`. Installations from before 0.3.1 keep both in
`storage/astrolab`.

`astrolab:install` puts a `.gitignore` in `storage/astrolab` if there is none, so that the engine
binary and the data there are not committed. It never changes one that exists. If you configure data
paths elsewhere, keep them out of git yourself.

| Command | What it does |
| --- | --- |
| `astrolab:install` `[--force] [--no-publish] [--engine-config]` | Publish config and the dashboard's provider, create storage, write `astrolab.toml`, check the binary |
| `astrolab:update` `[--yes] [--dry-run]` | Update the package, the engine and the configuration ([above](#updating)) |
| `astrolab:uninstall` `[--yes] [--data] [--dry-run]` | Take Astrolab out of the application ([above](#uninstalling)) |
| `astrolab:password` `[--remove]` | Choose the password that opens the dashboard |
| `astrolab:make-report Name` `[--force]` | Create a report class |
| `astrolab:daemon` | Run the engine daemon in the foreground |
| `astrolab:compact` | Compact raw event files into Parquet |
| `astrolab:prune` `[--dry-run]` | Delete data past retention |
| `astrolab:doctor` | Check binary, config file, storage, socket, sources, limits, reports and schedule |

`astrolab:compact` compacts the raw event files into Parquet parts and prints what it did: raw
files, parts, rows, skipped lines and leftover files removed. It exits `0` when there was nothing to
do and non-zero if another compaction is running. It may take minutes, so the adapter waits
`engine.maintenance_timeout_ms` (default one hour) instead of the query timeout. Compaction keeps
the raw files.

`astrolab:prune` **deletes data**: raw event files older than `storage.retention_days_raw` and
Parquet parts older than `storage.retention_days_parquet`. `--dry-run` reports the same counts and
changes nothing, over the daemon and the CLI alike. A raw file that is not fully compacted, has
changed, or is busy is kept and counted in the output, so run `astrolab:compact` first. It waits
`engine.maintenance_timeout_ms` too, and fails with `compaction_locked` while a compaction runs.

The engine takes the retention from `astrolab.toml`, so `astrolab:prune` also sends the values
from `config/astrolab.php`, dry run included. If the two differ (the file was not regenerated, or a
daemon started before the change), the engine refuses and nothing is deleted. Run
`php artisan astrolab:install --engine-config`, restart the daemon if one runs, and try again. Both
`storage.retention_days_*` values must be positive integers.

`astrolab:aggregate` is registered but **does not work** yet: the engine answers
`not_implemented`.

`schedule.enabled` (`ASTROLAB_SCHEDULE`) is off by default. When it is on, the package schedules `astrolab:compact` daily
at `schedule.compact_at` (`03:00`) and `astrolab:prune` daily at `schedule.prune_at` (`04:00`),
neither overlapping itself. To schedule them yourself instead, add this to `routes/console.php`:

```php
Schedule::command('astrolab:compact')->dailyAt('03:00')->withoutOverlapping();
Schedule::command('astrolab:prune')->dailyAt('04:00')->withoutOverlapping();
```

## Errors

Every exception extends `Astrolab\Exceptions\AstrolabException`. `errorCode()` is the engine's
stable code, or `null` for most local failures. `details()` holds safe extra data. Catch by class,
never by message.

| Exception | When |
| --- | --- |
| `InvalidSpec`, `InvalidQuery`, `InvalidFieldName`, `InvalidDuration` | The query or event is invalid (all extend `InvalidSpec`) |
| `InvalidMoney` (`field()`) | Money not given as integer minor units |
| `SecurityNotConfigured` | `security()` without a source |
| `UnknownReport`, `ReportNameCollision` | Report lookup |
| `EngineUnavailable` | No socket, no binary, or a failed CLI run |
| `QueryTimeout` | The query or the engine process took too long |
| `LimitExceeded` (`limit()`, `value()`) | An engine limit was hit |
| `ResultTooLarge`, `RequestTooLarge` | Response or request over the size cap |
| `UnknownSource`, `FieldNotAllowed`, `PathRefused`, `NumericFieldRequired` | Source and field problems |
| `AnalysisUnsupported`, `FirstSeenUnavailable` | The engine cannot run this analysis |
| `ArithmeticOverflow`, `TooBusy`, `IoError`, `ProtocolVersionUnsupported` | Other engine errors |
| `ResultDecodeError`, `ProtocolError`, `ConfigurationError` | Bad reply or bad config |
| `EngineError` | Any other engine code, including `not_implemented` |

## Testing

`Astrolab::fake()` swaps in an in-memory client. It touches no disk and no engine, and it applies
the same checks to `track()` as the real one.

```php
$fake = Astrolab::fake();

Astrolab::track('order_paid', ['amount' => 45075, 'city' => 'Cairo']);

Astrolab::assertTracked('order_paid', fn (array $p) => $p['amount'] === 45075);
Astrolab::assertNotTracked('refund');
Astrolab::assertTrackedCount(1, 'order_paid');

Astrolab::fakeReport('daily-revenue', [['city' => 'Cairo', 'amount_sum' => 45075]]);
$rows = Astrolab::report('daily-revenue')->lastDays(30)->get()->rows;

Astrolab::fakeResult([['orders' => 3]]);          // any other query
Astrolab::events()->count('orders')->lastDays(1)->get();

$fake->executedSpecs();   // the query documents that were run
$fake->tracked();         // the recorded events
```

A query with no stubbed result throws. There is also `assertNothingTracked()`. A faked export
records the query and writes nothing.

## Limits

The engine enforces `limits.*`. A query can only lower them:

```php
Astrolab::events()->count()->lastDays(1)->withLimits(['max_result_rows' => 100])->get();
```

| Limit | Default | Per query |
| --- | --- | --- |
| `timeout_ms` | 5000 | yes |
| `max_memory_mb` | 1024 | yes |
| `max_rows_scanned` | 50000000 | yes |
| `max_result_rows` | 10000 | yes |
| `max_group_cardinality` | 100000 | yes |
| `max_distinct_states` | 10000000 | yes |
| `max_partitions_scanned` | 5000 | yes |
| `max_concurrent_queries` | 4 | no |
| `max_spec_bytes` | 262144 | no |
| `max_record_bytes` | 1048576 | no |
| `max_response_bytes` | 8388608 | no |

A request to the daemon is also capped at 256 KiB. The builder has its own bounds: 16 measures,
8 group columns, 4 order keys, 64 event names, 100 values in `in`, 3 nested filter combinators
with 8 children each.

## What does not work yet

- `astrolab:aggregate`.
- Result caching.
- `anyOrder()` funnels.
- Parquet export and export compression.
- Database sources.

No performance numbers are given here: nothing has been measured.
