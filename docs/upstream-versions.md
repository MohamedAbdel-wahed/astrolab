# Pinned upstream versions

Constitution Principle VIII requires that any upstream API newer than the implementer's
knowledge be read from official documentation before code is written, never recalled, and that
the version read be pinned here with the date and URL.

Everything below was read from the live documentation on **2026-12-04**. Nothing in this table
is from model memory.

## Laravel Rust

| Item | Value | Source |
| --- | --- | --- |
| Documentation version | `0.x` (beta) | <https://laravel.com/rust/docs> |
| Stability warning (verbatim) | "Laravel for Rust is currently in beta. Releases before 1.0 may include breaking changes to APIs and configuration." | `/rust/docs/0.x/installation.md` |
| Cargo dependency | `laravel-rust = { version = "0.5.0", default-features = false }` (a caret range, so an application may be on a later 0.5.x; the lock files hold 0.5.0, the tested one) (the docs' dev-dependency example still shows `"0.1"`) | `/rust/docs/0.x/packages/full.md`, crates.io |
| Pinned version | **0.5.0**, published 2026-12-22; 0.1.0 was published 2026-11-29 | crates.io API |
| Rust import root | `laravel::` (the crate is `laravel-rust`, imported as `laravel`) | `/rust/docs/0.x/packages.md` |
| Minimum Rust | **1.99** ("Laravel needs Rust 1.99 or later.") | `/rust/docs/0.x/installation.md` |
| Cargo features used | `database` only if the package ships migrations; `inertia` / `minijinja` deliberately NOT enabled | `/rust/docs/0.x/packages.md` |
| Built on | Axum + Tokio | `/rust/docs/0.x/installation.md` |

**Release dates** come from crates.io, not the docs, which give only the `0.x` series and a beta
warning. Version, trait and testing facts were confirmed on **2026-12-22** against crates.io, the
published 0.5.0 sources of `laravel-rust`, `laravel-rust-core` and `laravel-rust-macros`, and
`packages/full.md`.

### Conventions this project must follow (all verbatim from the docs)

Service provider — four methods, all optional: `providers()`, `config`, `register`, `boot`. Three
of them as the docs show them:

```rust
impl ServiceProvider for InspireServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) { }
    fn register(&self, app: &mut Registrar) { }
    async fn boot(&self, app: &Container) -> laravel::Result<()> { Ok(()) }
}
```

- Trait path `laravel::foundation::ServiceProvider`, bounds `Send + Sync + 'static`. `boot`
  returns `impl Future + Send` and can be a plain `async fn` in the impl; no `async_trait` is used
  for it.
- `providers()` is the fourth method. Its signature is not recorded here; read it in the 0.5.0
  source before using it.
- Order: `config` on every provider, then application config (so the app overrides package
  defaults), then `register`, then `boot` once at startup.
- `register` **cannot** resolve services — factories run lazily. Resolve inside the factory.
- Providers are registered **explicitly**, with no auto-discovery:
  `Application::configure().with_providers(|providers| providers.add(AstrolabServiceProvider))`.
- Inside a provider, `laravel::config()` is unavailable; read config from the `app` argument.

Config is typed Rust structs plus env, **not** a published file:

```rust
#[derive(Debug, Clone, Section)]
pub struct AstrolabConfig {
    #[env("ASTROLAB_ENABLED", default = true)]
    pub enabled: bool,
}
```

A package opts into discovery from its provider's `config`:
`config.discover(env!("CARGO_CRATE_NAME"), env)`. `#[env(..)]` options are exactly
`required`, `default = ..`, `seconds`, `minutes`, `separator = ".."`.

Container: `app.singleton(async |app| ...)`, `app.instance(..)`, `app.bind(..)`, and the
`_as` variants for `Arc<dyn Trait>`. Resolution is async and fallible:
`app.resolve::<T>().await?` returns `Arc<T>`; `laravel::resolve::<T>().await?` works anywhere.
Injection into handlers, commands and jobs is `Inject<T>`; config is `Section<T>`.
**There is no scoped lifetime** — only singleton, instance and bind.

Console commands in a package use the **struct** form and are registered explicitly:

```rust
#[derive(clap::Parser)]
#[command(name = "astrolab:compact")]
pub struct Compact { }

#[laravel::console::command]
impl Compact {
    async fn handle(self, console: &mut Console) -> laravel::Result<()> { Ok(()) }
}
```

Registered with `app.commands().add::<Compact>()` in `register`. `clap` is imported from
`laravel::console::clap`, never added as a separate dependency. Output methods are
`line`, `info`, `warn`, `error`, `step`, `success`, `note`, `table`, `progress`, `spinner`.
Status output goes to **stderr**; `line` and tables go to stdout — which is why tests assert
them with `assert_error_output_contains` and `assert_output_contains` respectively.

Queued jobs are `#[derive(Queueable)]` plus a `#[job] impl` with
`async fn handle(self) -> laravel::Result<()>`, dispatched with `.dispatch().await?`.

Scheduling from a package happens in `register`:
`app.schedule().command("astrolab:compact").daily_at("03:00")`.

Cache is free functions: `cache::remember(key, ttl, async || ...).await?`, `cache::get`,
`cache::put(key, value, ttl)`. Every cached item requires a TTL.

Errors: `laravel::Result` / `laravel::Error`, used fully qualified (the prelude deliberately
omits them). HTTP status mapping via `#[derive(thiserror::Error, Status)]` + `#[status(..)]`.

Tests: `#[laravel::test(app = create)] async fn ...(app: Application)`, with the builder
`Application::configure().for_testing(env!("CARGO_MANIFEST_DIR"))`, `.with_envs([..])`,
`.refresh_database()`. Service doubles use `app.swap(..)` / `app.swap_as(..)`.

Also confirmed in 0.5.0: `config.discover(env!("CARGO_CRATE_NAME"), env)` with
`#[derive(Section)]` works from our crate under `forbid(unsafe_code)`;
`Registrar::singleton(Fn(Container) -> Future<Result<T>>)`; `Application::swap(T) -> Arc<T>`;
`laravel::resolve::<T>()` panics outside an application; `laravel::task::spawn_blocking`;
`laravel::time` re-exports jiff; `.with_providers(..)` on the test builder.

### Open questions on Laravel Rust — must be resolved in Phase 4, not guessed

1. **Job discovery does not document cross-crate behaviour.** The docs say Laravel "discovers
   jobs automatically" in "any module", but only ever describe discovery within the
   application's `app` crate. Whether a job defined in a *dependency* crate is discovered is
   **not stated**. The heavy-export queue job for the Rust adapter depends on this. Fallback if
   it is not supported: the package exposes the job type and the host app re-exports it, or the
   export runs via `app.schedule()`/a command instead of the queue.
2. **No `vendor:publish` equivalent exists.** Package config is embedded and env-driven, and
   assets/views are overridden by path, not copied into the app. So `astrolab:install` cannot
   mean the same thing in the Rust adapter as in the PHP adapter. See `docs/api-surface.md`.
3. **Answered 2026-12-22** from the published 0.5.0 source: the `ServiceProvider` bounds are
   `Send + Sync + 'static` and all four methods have defaults.
4. `app.routing().api(..)` is named in prose but never shown; only `.web(..)` appears. Not
   needed unless the optional dashboard routes are enabled.

## Laravel Go

Owner decision, 2026-12-22: Astrolab serves the three official Laravels (PHP, Rust, Go). Goravel
and plain Go are no longer targets; this section replaces the Goravel one.

Read on **2026-12-22** from the live documentation, then confirmed symbol by symbol in the
downloaded module source.

| Item | Value | Source |
| --- | --- | --- |
| Module | `go.laravel.com` (repository `github.com/laravel/go-framework`) | `go list -m -json go.laravel.com` |
| Pinned version | **v0.5.0**, published 2026-12-22T15:41:27Z, the newest of v0.1.0 to v0.5.0 | `go list -m -versions` |
| Minimum Go | **1.27** (the module's `go` directive); our `go.mod` is `go 1.27`, no `toolchain` line (our checks use the release in `scripts/go-toolchain.sh`) | module `go.mod` |
| Checksum | `h1:8pAtge+R/mC6fsnNLICR2lWinGjIU8M8cO/s+qmJHE8=` | `adapters/go/go.sum` |
| Documentation | <https://laravel.com/go/docs/packages/full.md>, `services.md`, `console/full.md`, `scheduling.md`, `configuration.md`, `lifecycle.md`, `queues.md`, `testing/full.md`, `cache.md`, `context.md`, `logging.md` under <https://laravel.com/go/docs/> | |

Contracts the adapter relies on, as confirmed in the source:

- `laravel.Package` is `Register(app *laravel.Registrar) error`. Laravel may call it more than
  once on one value (`laravel.Migrations`, then `New`). An error stops the application.
- The registrar has `Env()`, `Config()`, `Services(any)` (one value per type), `Commands`,
  `Ticks` and `Schedule(func(context.Context, *schedule.Schedule))`, among others.
- `laravel.ServicesOf[T](ctx)` finds a service; it panics without an application or the service.
- `laravel.Command` is `Name`, `Description`, `Run(ctx, *console.Console) error`, with optional
  `Flags(*flag.FlagSet)`, `Arguments() []laravel.Argument`, `LongRunning()` and `WithTicks()`.
  A command that is a pointer to a struct is shallow-copied for each run.
- `laravel.Tick{Name, Every, Run, RunOnShutdown}` runs in `serve`, `queue:work` and long-running
  commands with ticks, never in one-off commands or tests (`laraveltest.Client.Tick` runs one).
  `laravel.CurrentHost(ctx)` says whether ctx is in such a process.
- `laravel.OnFinishFor(ctx, key, fn)` runs when a request, command, job, scheduled task, tick or
  test context finishes; for a request, **before the response is sent**. It panics on a context
  from `App.Context`.
- **There is no package shutdown hook.** `App.Close` closes the framework's own connections
  only. The final flush is therefore the `RunOnShutdown` tick, which Laravel skips if background
  work is still running at the shutdown deadline.
- A package publishes no configuration file: it reads `app.Env()` and takes changes in its
  constructor.
- Testing: `laraveltest.New`, `Env`, `Config`, `Client.Context`, `Command`, `Tick`. The fakes'
  installation helper is internal, so `astrolabtest` swaps the transport itself.
- The `daily` log channel writes `storage/logs/laravel-YYYY-MM-DD.log`; in `json` format each
  line has `time`, `level` and `message`, which is what the default `app_log` source reads.

## Local toolchain gaps as of 2026-12-04

| Requirement | Installed | Action |
| --- | --- | --- |
| Rust ≥ 1.99 (Laravel Rust) | **1.92.0** | `rustup update` — `rustup check` reports 1.100.1 available. Satisfiable. |
| Go ≥ 1.27 (Laravel Go v0.5.0) | 1.27.4 on 2026-12-22 | Satisfied. |
| `minisign` or `cosign` (release signing) | neither installed | Needed only in CI for Phase 6 release signing, and locally only to *verify* a downloaded binary. Decide which before Phase 6: cosign (keyless OIDC, GitHub-native) vs minisign (small, offline key). |
| PHP 8.5.13, Composer 2.10.3 | present | OK |
| `cargo-fuzz`, `cargo-audit`, `cargo-deny` | not checked yet | Install during Phase 2 setup. |
