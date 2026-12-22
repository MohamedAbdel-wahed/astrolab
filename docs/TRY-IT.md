# Try Astrolab by hand

Two walkthroughs: run the demo app, or add Astrolab to a Laravel app you already have.

**What "NOT YET VERIFIED" means.** These steps were written on a machine without the engine
binary. Anything that needs PHP talking to the real engine is marked **NOT YET VERIFIED**.
Unmarked steps were run.

The engine's side was checked separately on a Linux server: a release build accepted the demo's
generated events with none rejected, answered the dashboard's revenue, funnel and endpoint
queries, returned `first_seen_unavailable` for retention, and its totals matched what
`demo:seed` printed. The commands were not run there through PHP.

## Run the demo

You need PHP 8.3 or newer (run on 8.5), Composer 2, Node 22.12 or newer and, to build the
engine, Rust through `rustup` (the repository pins the version it needs; your global default is
not changed).

All commands start from the repository root.

### 1. Build the engine (built on a Linux server, NOT YET VERIFIED on a desktop)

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

### 3. Connect the engine (NOT YET VERIFIED)

```bash
mkdir -p storage/astrolab/bin
cp ../../target/release/astrolab storage/astrolab/bin/astrolab
php artisan astrolab:install --no-publish --force
php artisan astrolab:doctor
```

`astrolab:install` writes `storage/astrolab/astrolab.toml` from `config/astrolab.php`. Expect a
warning that `engine.sha256` is not set; `doctor` should end with no failures.

### 4. Make the data

```bash
php artisan demo:seed     # 90 days of shop events, up to yesterday (NOT YET VERIFIED)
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

Open <http://127.0.0.1:8000/astrolab>. Press Ctrl+C to stop the server.

The demo has no login. The `viewAstrolab` gate (in `app/Providers/AppServiceProvider.php`) lets
guests in only when `APP_ENV=local`; anywhere else the page answers 403.

### What to check (NOT YET VERIFIED)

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
4. **Retention.** Must show **"Retention is not available yet"** with the code
   `first_seen_unavailable`. This is correct: the engine has no `first_seen` index yet. A table of
   zeros, or an empty panel, would be a bug.
5. **Slowest endpoints.** `/api/payments/callback` first, then `/checkout` and `/search`. Product
   pages appear once as `/products/:id`, not once per product. `/build/app.js` is inside
   `(other)`.
6. **No double counting.** Reload several times; the numbers do not change.
7. **Narrow window.** At phone width nothing scrolls sideways.
8. **Engine gone.** Move `storage/astrolab/bin/astrolab` away and reload: each panel shows
   `engine_unavailable`. Put it back and press "Try again". (Seeing the error with no binary was
   run; recovering with the real engine was not.)

### Optional: the daemon (NOT YET VERIFIED)

Set `ASTROLAB_MODE=auto` in `.env`, run `php artisan astrolab:daemon` in a second terminal, and
reload. The socket path must stay under about 100 characters; if the daemon cannot start, set
`ASTROLAB_SOCKET` to a short path and run `php artisan astrolab:install --no-publish --force`.

### Tests

```bash
php artisan test
```

They use the package's fake and a stand-in transport, so they need no engine.

## Add Astrolab to an existing Laravel 12 app

The package is not published, so Composer takes it from your clone of this repository.

```bash
# in your app; adjust the path to your clone
composer config repositories.astrolab path ../astrolab/adapters/laravel-php
composer require "mohamedabdel-wahed/astrolab:@dev"
php artisan astrolab:install
```

Without the engine binary the last command publishes `config/astrolab.php`, creates
`storage/astrolab/` and then exits with "Engine binary not found". Copy the binary to
`storage/astrolab/bin/astrolab` (or set `ASTROLAB_BINARY`) and run it again with
`--no-publish --force` (NOT YET VERIFIED).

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

4. The package ships no dashboard page or route. If you build one, protect it with a
   `viewAstrolab` gate, as the demo does.

Things that will surprise you (the first two come from reading the code and were not run):

- With no `ingest.allowlist` in your config, the engine's built-in one applies to `order_paid` and
  keeps only `amount`, `city` and `user_id`. Other properties on that event are dropped.
- An event with **no properties** (identity fields such as `user_id` do not count) is rejected by
  the engine, and the app is not told. Always send at least one property.
- Ingest never throws into your request. Failures are in your log as `Astrolab ingest: ...`.
- `compact`, `aggregate` and `prune` are not implemented yet, so set
  `astrolab.schedule.enabled` to `false`.

## Troubleshooting

| You see | Do this |
| --- | --- |
| `engine_unavailable` | Check the binary is at `storage/astrolab/bin/astrolab` and executable; run `php artisan astrolab:doctor`. |
| `demo:seed` says events "were not stored" | Same cause. The reason is in `storage/logs/laravel.log`. |
| `demo:seed` says events are already stored | `rm -rf storage/astrolab/events`, or pass `--force` to add to them. |
| `io_error` or `path_refused` on a panel | Run `php artisan demo:seed` and `php artisan demo:nginx`. |
| Panels are empty | The data is older than the panel's window: delete `storage/astrolab/events` and run both `demo:` commands again. |
| 403 Forbidden | `APP_ENV` must be `local`. |
| A config change has no effect | `php artisan astrolab:install --no-publish --force` rewrites `astrolab.toml`. |
| "Vite manifest not found" | `npm run build`. |
