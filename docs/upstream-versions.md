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
| Cargo dependency | `laravel-rust = { version = "0.1", default-features = false }` | `/rust/docs/0.x/packages.md` |
| Rust import root | `laravel::` (the crate is `laravel-rust`, imported as `laravel`) | `/rust/docs/0.x/packages.md` |
| Minimum Rust | **1.99** ("Laravel needs Rust 1.99 or later.") | `/rust/docs/0.x/installation.md` |
| Cargo features used | `database` only if the package ships migrations; `inertia` / `minijinja` deliberately NOT enabled | `/rust/docs/0.x/packages.md` |
| Built on | Axum + Tokio | `/rust/docs/0.x/installation.md` |

**Exact release date: not stated on any page read.** The docs give a version series (`0.x`) and a
beta warning, not a dated release. The product brief states "released Dec 2026"; the
documentation does not confirm a date, so the date is treated as unverified and only the `0.x`
beta series is relied upon.

### Conventions this project must follow (all verbatim from the docs)

Service provider — the three methods, all optional:

```rust
impl ServiceProvider for InspireServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) { }
    fn register(&self, app: &mut Registrar) { }
    async fn boot(&self, app: &Container) -> laravel::Result<()> { Ok(()) }
}
```

- Trait path `laravel::foundation::ServiceProvider`. `boot` is a plain `async fn` in the impl;
  no `async_trait` is used for it.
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
3. The `ServiceProvider` trait declaration itself is never printed in the docs — only an
   example impl. Exact bounds (`Send + Sync`) and default bodies must be confirmed against the
   published crate's rustdoc before the adapter is written.
4. `app.routing().api(..)` is named in prose but never shown; only `.web(..)` appears. Not
   needed unless the optional dashboard routes are enabled.

## Goravel

| Item | Value | Source |
| --- | --- | --- |
| Documentation version | **v1.18** (docs version selector on every page) | <https://www.goravel.dev> |
| Minimum Go | **1.25** ("Golang >= 1.25") | `/getting-started/installation.html` |
| Module root | `github.com/goravel/framework` | multiple pages |
| Newest entry on release timeline | `v1.19` — status (released or planned) not determinable from the page | landing page |

Service provider — methods on a user struct (the docs never print a named interface
declaration):

```go
func (r *ServiceProvider) Register(app foundation.Application) {}
func (r *ServiceProvider) Boot(app foundation.Application) {}
func (r *ServiceProvider) Relationship() binding.Relationship   // optional
func (r *ServiceProvider) Runners(app foundation.Application) []foundation.Runner // optional
```

- Bind in `Register` only: `app.Singleton("astrolab", func(app foundation.Application) (any, error) { ... })`.
- Publish config in `Boot`:
  `app.Publishes("github.com/MohamedAbdel-wahed/astrolab", map[string]string{"config/astrolab.go": app.ConfigPath("astrolab.go")})`,
  consumed by `./artisan vendor:publish --package=...` (flags `--package/-p`, `--tag/-t`,
  `--force/-f`, `--existing/-e`).
- Package install writes the provider into `bootstrap/providers.go` via
  `modify.RegisterProvider(moduleImport, serviceProvider)` from a `setup/setup.go`.
- Providers are wired in `bootstrap/providers.go::Providers()`. **The docs spell the builder
  method `WithProvders` (an upstream typo) — confirm the real spelling against the module
  source before writing the adapter; do not copy the typo blind.**

Console commands:

```go
func (r *Command) Signature() string            // e.g. "astrolab:compact"
func (r *Command) Description() string
func (r *Command) Extend() command.Extend       // Arguments, Flags, Category
func (r *Command) Handle(ctx console.Context) error
```

Registered in the provider's `Boot` with
`app.Commands([]console.Command{commands.NewCompactCommand()})`. Optional graceful shutdown is
`Shutdownable { Shutdown(ctx Context) error }`. Relevant import paths:
`contracts/console`, `contracts/console/command`, `contracts/config`, `packages`,
`packages/modify`, `support/file`, `support/path`. The `foundation` package's own import path
is not shown on the pages read and must be confirmed from the module.

Optional long-running `Runner` (useful for a daemon supervisor):

```go
type Runner interface {
	ShouldRun() bool
	Run() error
	Shutdown() error
}
```

## Local toolchain gaps as of 2026-12-04

| Requirement | Installed | Action |
| --- | --- | --- |
| Rust ≥ 1.99 (Laravel Rust) | **1.92.0** | `rustup update` — `rustup check` reports 1.100.1 available. Satisfiable. |
| Go ≥ 1.25 (Goravel v1.18) | **1.24.4** | Go toolchain upgrade required before Phase 5. Blocks the Goravel adapter only; plain-Go adapter code can target an older Go if we set `go.mod` accordingly, but Goravel itself cannot. |
| `minisign` or `cosign` (release signing) | neither installed | Needed only in CI for Phase 6 release signing, and locally only to *verify* a downloaded binary. Decide which before Phase 6: cosign (keyless OIDC, GitHub-native) vs minisign (small, offline key). |
| PHP 8.5.13, Composer 2.10.3 | present | OK |
| `cargo-fuzz`, `cargo-audit`, `cargo-deny` | not checked yet | Install during Phase 2 setup. |
