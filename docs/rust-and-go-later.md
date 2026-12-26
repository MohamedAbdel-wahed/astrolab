# Laravel Rust and Laravel Go: where they stopped, and how to go on

On 2026-12-24 the owner froze both until Laravel PHP is finished and stable. Then **Laravel Rust first, then
Laravel Go**. The PHP package is the model: same pages, same words, same behaviour. This file is all that is needed to
start again; [`log-entries.md`](log-entries.md) is the contract for the log pages.

The engine (`core`, `engine`) was not frozen, as PHP runs on it.

## Where they are

| | Laravel PHP | Laravel Rust | Laravel Go |
| --- | --- | --- | --- |
| Published | 0.3.2; 0.3.3 is ready | 0.1.0, no dashboard | 0.1.0, no dashboard |
| Events, reports, export, doctor, prune | yes | yes | yes |
| Dashboard, switches in the environment, `astrolab:update` | yes | written, not published | written, not published |
| Log pages | today's design | the design of commit `a97ebca` | the design of commit `a97ebca` |
| Builds with today's engine | yes | **no**, see step 1 | yes |

With step 1 applied in a temporary copy, all three gave the same results and errors in `scripts/cross_adapter.sh`
(2026-12-24). So the reports are level; what is missing is in the pages and the defaults.

## Version numbers until then

The engine is 0.3.0 and the PHP package 0.3.3. Rust, Go and the crate `laravel-astrolab-core` keep 0.1.0:

- `install.sh` gives Rust and Go projects `RUST_GO_VERSION`, and Go the engine of that release. Raise it when they are
  published.
- `core/Cargo.toml` stays at 0.1.0 because `adapters/laravel-rust` asks for exactly that. Its code is no longer that of the
  published 0.1.0, so the crate needs a new number before Laravel Rust is published. The engine's own number is
  `ENGINE_VERSION` in `core/src/lib.rs`.
- Go pins engine 0.1.0 in `adapters/go/update_engine.go`.

## Checks that fail until then

The versions are tested apart: `scripts/verify.sh --for rust`, `--for go`. A plain run is PHP and the engine.

| Check | Why |
| --- | --- |
| `verify.sh` 1h, Laravel Rust | It does not compile (step 1). After that, only the test `the_stylesheet_and_the_script_are_those_of_the_php_package` |
| `verify.sh` 5, cross-adapter | Its Laravel Rust helper does not compile (step 1) |
| `verify.sh` 1j, Laravel Go | `TestTheAssetsAreThePHPPackages`: `astrolab.css` and `astrolab.js` are PHP's older ones |

Any other failure is new. The two tests are right, and are not to be removed: they pass when step 3 is done.

## Step 1: make Laravel Rust compile again

The engine's answer to `entries` has two new members. In `adapters/laravel-rust/src/client.rs`, where the test fake
answers that there is nothing (`return Ok(Entries {`), add:

```rust
remaining: None,
remaining_exact: None,
```

That is the whole repair. The published crate is not affected: it asks for the 0.1 core.

## Step 2: what PHP gained since, oldest first

Read each with `git show <commit> -- adapters/laravel-php docs`. Its tests say what is expected.

| Commit | What | In Laravel Rust and Go |
| --- | --- | --- |
| `1594795` | Laravel's log has times without a zone: read them in the application's zone, not in UTC | Only for the `laravel` parser. Neither sets a zone for a log source by itself. First see what time format each framework writes |
| `7a62d45`, `abeef3f`, `997b003`, `8a3dcb9` | The new design: menu at the left, filters above the list, light, dark and system colours, problems first, what led up to an error | Missing |
| `53a0b75`, `6febec6` | nginx's error log as a source (`nginx_error`): why a request failed | Missing in the pages and the documents |
| `221dbeb` | Calm rows for nginx's errors, red at the left edge only | Missing |
| `bb9f1dd` | nginx's access log is not on the log pages (reports still read it); known nginx errors are explained | Both still list it |
| `a40f553` | No currency and no shop in the defaults; doctor and Health name a log that may not be read, with the command that allows it; one unreadable log does not hide the others | Missing. Go declares `amount` in EGP in `settings.go`; Rust takes the same from the core's `default_sources.toml` |
| `b576bba` | Numbered pages of 50 (`offset`, `count`, `remaining`); every `laravel*.log*` file, rotated ones too, newest first | Both page with "older" only. Go's `app_log` reads `laravel-*.log` as JSON lines; Rust has no log source until the application adds one |
| `c40ce63` | Everything above a log's entries stays in place while they scroll | Missing |
| 0.3.2 | A tick marks a problem as done until it happens again (`src/Dashboard/Marks.php`, `DoneController.php`) | Missing |
| 0.3.2 | `astrolab:nginx` finds nginx's error log and, with `--user=`, lets the website read it after asking; the page `/nginx` gives that one command, `install.sh` asks (`src/Support/Nginx.php`, `Access.php`, `Sudo.php`) | Missing |
| 0.3.2 | "Sign out" at the foot of the menu, for the dashboard's own password only (`SignInController::destroy`); Reports stands below Overview | Missing |
| 0.3.3 | `astrolab:uninstall`: the provider before the package, data only when asked, all put back if Composer fails (`UninstallCommand.php`, `Update/Leftovers.php`) | Missing |
| 0.3.3 | A note on a Laravel log above 500 MB; no warnings for what needs nothing done (no signature, no daemon, no reports) (`Doctor.php`) | Missing |
| 0.3.3 | Reports is in the menu only once there is a report; the update keeps old configs in `storage/astrolab/backups` | Missing |
| `53d8177`, `d641e9e`, `3296219` | The Reports page shows every report whole, in cards of any height packed together, each fetched on its own, two at a time. A report has no page of its own: its address leads to its card. This and the first page use the whole width | Missing: a list of links, and a page for each |
| `6a282ea`, `843a9d0` | Health is out of the menu; a warning at the top of every page when a check fails, asked for by the script | Health is in the menu, no warning |

Changing the EGP default in `core/src/default_sources.toml` changes the core for everyone: decide it with the Rust work.

## Step 3: the files that correspond

| Part | Laravel PHP (`adapters/laravel-php`) | Laravel Rust (`adapters/laravel-rust/src`) | Laravel Go (`adapters/go`) |
| --- | --- | --- | --- |
| Styles and script | `resources/dist/` | `../resources/dist/`, an exact copy | `resources/dist/`, an exact copy |
| Frame and menu | `resources/views/components/layout.blade.php` | `dashboard/layout.rs` | `resources/views/layout.html` |
| Log list and entry | `resources/views/logs.blade.php`, `log.blade.php` | `dashboard/logs.rs`, `log_rows.rs` | `resources/views/logs.html`, `log.html`, `dashboard_logs.go` |
| Page numbers | `resources/views/components/pages.blade.php`, `LogPresenter::pages()` | none yet | none yet |
| Filters in the address | `src/Dashboard/LogFilter.php` | `dashboard/log_filter.rs` | `dashboard_logs.go` |
| First page | `resources/views/overview.blade.php` | `dashboard/overview.rs` | `resources/views/overview.html`, `dashboard_pages.go` |
| Health and doctor | `src/Support/Doctor.php` | `dashboard/health.rs`, `commands/doctor.rs` | `dashboard_health.go`, `doctor.go` |
| Asking for entries | `src/EntryQuery.php`, `src/Entries.php` | `entries.rs`, `client.rs` | `entries.go` |
| Default settings | `config/astrolab.php` | `config.rs` | `settings.go` |
| Tests to port | `tests/Feature/LogViewerTest.php`, `LogViewerEngineTest.php` | `dashboard/tests/` | `dashboard_logs_test.go`, `dashboard_engine_test.go` |

Copy the styles and the script unchanged, then make the pages produce the HTML they expect.

## Step 4: decisions that hold for all three

- The menu at the left is for navigation; a log's filters are above its list, never at the side.
- The colours button is a sun or a moon that opens a menu: light, dark, system.
- An error row is calm: red at its left edge only.
- It has to work on a server as it is, with no edit of nginx, permissions or code (0.3.1, after the first real server):
  - The style and the script have no `.css` or `.js` in their address: many nginx sites answer those themselves.
  - The website is often another user than the one who installed. It can read and start the engine, and makes the events'
    folder itself (`Settings::rootMode`, `InstallCommand`).
  - A password of its own (`src/Dashboard/Password.php`) opens it, whatever login the application has. A refusal is an
    answer, not an exception, so the application's error pages cannot replace it.
  - A log or a cache that cannot be written never fails a page.
- No delete or clear button for logs. For a very big Laravel log, a note on the Health page with `LOG_STACK=daily` and
  `LOG_DAILY_DAYS=14` was agreed for PHP after 0.3.0. Rust and Go need their own framework's words for it.
- Examples and defaults suit any application: no shop, no currency.
- Switches are environment variables, and the code follows the framework's own provider structure.
- Health says each problem once, in plain words, with the line that fixes it (`src/Dashboard/Advice.php`). It lists
  nothing that passes and nothing that is normal. Health is not in the menu. The pages warn at the top, with a link to it, only when a check fails; notes do not count.
  The script asks after the page is shown, because the checks run the engine, and keeps the answer for a minute.
- Only the official Laravels. No native Go package, no Goravel (decision D18).

## Step 5: releasing them

1. Port, then run every check in [`verification.md`](verification.md). Nothing may fail any more, 1h, 1j and 5 included.
2. Try the pages by hand in a real application, light and dark, on a phone's width.
3. Laravel Rust needs the new core on crates.io first, then its own crate. Laravel Go downloads the engine that
   `engineVersion` in `update_engine.go` names, so that engine must be on GitHub first.
4. Follow [`RELEASING.md`](RELEASING.md). Nothing is published without the owner's yes.
