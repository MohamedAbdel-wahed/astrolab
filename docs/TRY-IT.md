# Try Astrolab by hand

Two walkthroughs: run the demo app, or add Astrolab to a Laravel app you already have.

**What was checked.** `scripts/demo_e2e.sh path/to/astrolab` walks the demo with PHP and the real
engine: install, doctor, seeding, the data behind every panel, the engine disappearing and coming
back, and the daemon. It last passed on 2026-12-23 on a Linux server (it deletes and recreates the
demo's stored data). It reads the page's data, not its looks. Steps marked **NOT YET VERIFIED**
were not run.

## Run the demo

You need PHP 8.3 or newer (run on 8.5), Composer 2, Node 22.12 or newer and, to build the
engine, Rust through `rustup` (the repository pins the version it needs; your global default is
not changed).

All commands start from the repository root.

### 1. Build the engine (built on a Linux server only)

```bash
cargo build --release -p astrolab-engine
```

The first build is long and needs several GB of RAM and disk. The binary is
`target/release/astrolab`.

### 2. Install the app

```bash
cd examples/laravel-demo
composer install
cp .env.example .env
php artisan key:generate
npm ci
npm run build
```

No database is needed.

### 3. Connect the engine

```bash
mkdir -p storage/astrolab/bin
cp ../../target/release/astrolab storage/astrolab/bin/astrolab
php artisan astrolab:install --engine-config
php artisan astrolab:doctor
```

`astrolab:install` writes `storage/astrolab/astrolab.toml` from `config/astrolab.php`. Expect a
warning that `engine.sha256` is not set; `doctor` should end with no failures.

### 4. Make the data

```bash
php artisan demo:seed     # 90 days of shop events, up to yesterday
php artisan demo:nginx    # 30 days of access log in storage/app/nginx
```

`demo:seed` prints the number of orders and the total revenue. **Write them down**: you check the
dashboard against them. The same `--until` date and `--seed` always give the same data.

Seeding twice would double every total, so the command refuses. To start again:

```bash
rm -rf storage/astrolab/events
php artisan demo:seed
```

### 5. Open the dashboard

```bash
php artisan serve --host=127.0.0.1
```

Open <http://127.0.0.1:8000/demo>, a page made for this shop with the package's API, and
<http://127.0.0.1:8000/astrolab>, the dashboard every application gets. Press Ctrl+C to stop the server.

The demo has no login. The `viewAstrolab` gate (in `app/Providers/AppServiceProvider.php`) lets
guests in only when `APP_ENV=local`; anywhere else both answer 403.

### What to check

These are about the page at `/demo`.

1. **Totals.** This must print exactly the orders and revenue that `demo:seed` printed (revenue in
   piastres, so without the decimal point):

   ```bash
   php artisan tinker --execute='$r = Astrolab\Facades\Astrolab::report("daily-revenue")->lastDays(120)->get()->rows; echo $r->sum("orders"), " ", $r->sum("revenue"), PHP_EOL;'
   ```

2. **Revenue panel.** 30 columns at most, amounts in EGP with two decimals, and "Show daily
   figures" adds up to the big number. The data ends at midnight UTC, so today's column (Cairo
   time) is very small or missing.
3. **Funnel.** Four steps, each smaller than the one before: roughly two thirds add to cart and
   one third pay.
4. **Retention.** One row per week of sign-ups, and the share that paid again 7, 14, 21 and 28 days
   later. The newest weeks show a dash where not enough days have passed. It must look the same
   before and after `php artisan astrolab:compact`.
5. **Slowest endpoints.** `/api/payments/callback` first, then `/checkout` and `/search`. Product
   pages appear once as `/products/:id`, not once per product. `/build/app.js` is inside
   `(other)`.
6. **No double counting.** Reload several times; the numbers do not change.
7. **Narrow window.** At phone width nothing scrolls sideways.
8. **Engine gone.** Move `storage/astrolab/bin/astrolab` away and reload: each panel shows
   `engine_unavailable`. Put it back and press "Try again".

### Optional: the daemon

Set `ASTROLAB_MODE=auto` in `.env`, run `php artisan astrolab:daemon` in a second terminal, and
reload. The socket path must stay under about 100 characters; if the daemon cannot start, set
`ASTROLAB_SOCKET` to a short path and run `php artisan astrolab:install --engine-config`.

### Tests

```bash
php artisan test
```

They use the package's fake and a stand-in transport, so they need no engine.

## Add Astrolab to an existing Laravel 12 or 13 app

Here Composer takes the package from your clone of this repository. To use the published one, run the
[installer](../README.md#install) instead.

```bash
# in your app; adjust the path to your clone
composer config repositories.astrolab path ../laravel-astrolab/adapters/laravel-php
composer require "mohamedabdel-wahed/laravel-astrolab:@dev"
php artisan astrolab:install
```

Without the engine binary the last command publishes `config/astrolab.php`, creates
`storage/astrolab/` and then exits with "Engine binary not found". Copy the binary to
`storage/astrolab/bin/astrolab` (or set `ASTROLAB_BINARY`) and run
`php artisan astrolab:install` again (NOT YET VERIFIED).

The package keeps its list of reports in your app's default cache store. On a fresh Laravel app
that store is the database, so run `php artisan migrate` first.

Then:

1. In `config/astrolab.php`, declare each money field under `sources.events.money`. Money is
   always an integer of minor units: 450.75 EGP is `45075`.
2. Track events:

   ```php
   use Astrolab\Facades\Astrolab;

   Astrolab::track('order_paid', ['amount' => 45075, 'city' => 'Cairo', 'user_id' => $user->id]);
   ```

3. Make a report, edit it (see `examples/laravel-demo/app/Reports`), and read it:

   ```bash
   php artisan astrolab:make-report OrdersPerDay
   ```

   ```php
   $rows = Astrolab::report('orders-per-day')->lastDays(30)->get()->rows;   // NOT YET VERIFIED
   ```

4. Open `/astrolab` for the dashboard: events, every report as a chart, logs and a health page. Outside
   `APP_ENV=local` it is closed until you name who may see it in `app/Providers/AstrolabServiceProvider.php`.

Things that will surprise you:

- `lastDays(30)` and the other relative windows end at the last full minute, so an event you just
  tracked can take up to a minute to show.
- After changing `config/astrolab.php`, run `php artisan astrolab:install --engine-config`: the
  engine reads its own `astrolab.toml`. Do not use `--force`; it also overwrites your config.
- Ingest never throws into your request. Failures are in your log as `Astrolab ingest: ...`.
- `php artisan astrolab:compact` works, and so does `astrolab:prune`, which deletes data past its
  retention: try `--dry-run` first. The schedule that runs both daily is off by default.
  `aggregate` is not implemented yet.

## Troubleshooting

| You see | Do this |
| --- | --- |
| `engine_unavailable` | Check the binary is at `storage/astrolab/bin/astrolab` and executable; run `php artisan astrolab:doctor`. |
| `demo:seed` says events "were not stored" | Same cause. The reason is in `storage/logs/laravel.log`. |
| `demo:seed` says events are already stored | `rm -rf storage/astrolab/events`, or pass `--force` to add to them. |
| `io_error` or `path_refused` on a panel | Run `php artisan demo:seed` and `php artisan demo:nginx`. |
| Panels are empty | The data is older than the panel's window: delete `storage/astrolab/events` and run both `demo:` commands again. |
| 403 Forbidden | `APP_ENV` must be `local`. |
| A config change has no effect | `php artisan astrolab:install --engine-config` rewrites `astrolab.toml`. |
| "Vite manifest not found" | `npm run build`. |
