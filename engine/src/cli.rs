//! Batch mode: `astrolab <subcommand> [flags]`.
//!
//! * The spec (or NDJSON batch) arrives on **stdin**, never on the command line, so it cannot
//!   appear in `ps` or a shell history. A positional argument is a usage error.
//! * Success: the result as JSON on stdout, exit 0.
//! * Failure: `{"ok":false,"error":{code,message,details}}` -- the same error object the daemon
//!   sends -- as JSON on **stderr**, exit 1 (exit 2 for a usage mistake). stdout stays empty.
//! * `doctor` prints human-readable text on stdout (exit 1 if any check failed).
//!
//! Configuration is found in this order: `--config <path>`, `$ASTROLAB_CONFIG`, `./astrolab.toml`,
//! `storage/astrolab/astrolab.toml`, then the built-in secure defaults. An explicit path that does
//! not exist is an error; it never falls through to the next candidate.
use crate::{
    daemon::{Options, Server},
    doctor,
    error::{EngineError, StartupIssue, UsageIssue},
    log,
    protocol::Op,
    service::{Service, version_value},
};
use astrolab_core::{
    Error as CoreError,
    clock::{Clock, FixedClock, SystemClock},
    config::Config,
    error::{IoKind, LimitName, SpecIssue},
    limits::CancellationToken,
    spec::Ident,
};
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    fs::File,
    io::{ErrorKind, Read, Write},
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

/// Largest configuration file the engine will read.
const MAX_CONFIG_BYTES: u64 = 1024 * 1024;

/// A stdin read failure, as a closed IO classification.
pub fn stdin_error(kind: ErrorKind) -> EngineError {
    match Ident::new("stdin") {
        Ok(source) => EngineError::Core(CoreError::IoError {
            source,
            kind: IoKind::from(kind),
        }),
        Err(e) => EngineError::Core(e),
    }
}

/// Which candidate supplied the configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Origin {
    /// `--config <path>`.
    Flag(PathBuf),
    /// `$ASTROLAB_CONFIG`.
    Env(PathBuf),
    /// `./astrolab.toml`.
    Cwd,
    /// `storage/astrolab/astrolab.toml`.
    Storage,
    /// No file: the built-in secure defaults.
    Defaults,
}
impl Origin {
    /// A description that never contains a directory: for an explicit path only its final
    /// component (sanitised) is shown.
    pub fn describe(&self) -> String {
        let name = |p: &Path| {
            let raw = p
                .file_name()
                .map(|n| n.as_encoded_bytes().to_vec())
                .unwrap_or_default();
            astrolab_core::error::SafeName::from_bytes(&raw)
                .as_str()
                .to_owned()
        };
        match self {
            Self::Flag(p) => format!("--config ({})", name(p)),
            Self::Env(p) => format!("$ASTROLAB_CONFIG ({})", name(p)),
            Self::Cwd => "./astrolab.toml".to_owned(),
            Self::Storage => "storage/astrolab/astrolab.toml".to_owned(),
            Self::Defaults => "built-in defaults (no configuration file found)".to_owned(),
        }
    }
}

/// A loaded configuration and where it came from.
#[derive(Debug, Clone)]
pub struct Loaded {
    /// The configuration.
    pub config: Config,
    /// Which candidate supplied it.
    pub origin: Origin,
}

/// Finds and loads the configuration. See the module docs for the search order.
pub fn load_config(
    flag: Option<&Path>,
    env: &dyn Fn(&str) -> Option<OsString>,
) -> Result<Loaded, EngineError> {
    if let Some(path) = flag {
        return read_config(path).map(|config| Loaded {
            config,
            origin: Origin::Flag(path.to_path_buf()),
        });
    }
    if let Some(value) = env("ASTROLAB_CONFIG").filter(|v| !v.is_empty()) {
        let path = PathBuf::from(value);
        return read_config(&path).map(|config| Loaded {
            config,
            origin: Origin::Env(path),
        });
    }
    for (candidate, origin) in [
        ("astrolab.toml", Origin::Cwd),
        ("storage/astrolab/astrolab.toml", Origin::Storage),
    ] {
        if Path::new(candidate).is_file() {
            return read_config(Path::new(candidate)).map(|config| Loaded { config, origin });
        }
    }
    Ok(Loaded {
        config: Config::default(),
        origin: Origin::Defaults,
    })
}

fn read_config(path: &Path) -> Result<Config, EngineError> {
    let file = File::open(path).map_err(|e| {
        EngineError::Startup(if e.kind() == ErrorKind::NotFound {
            StartupIssue::ConfigNotFound
        } else {
            StartupIssue::ConfigUnreadable
        })
    })?;
    let mut bytes = Vec::new();
    file.take(MAX_CONFIG_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| EngineError::Startup(StartupIssue::ConfigUnreadable))?;
    if bytes.len() as u64 > MAX_CONFIG_BYTES {
        return Err(EngineError::Startup(StartupIssue::ConfigTooLarge));
    }
    let text = String::from_utf8(bytes).map_err(|_| {
        EngineError::Core(CoreError::SpecInvalid {
            issue: SpecIssue::Configuration,
        })
    })?;
    Ok(Config::from_toml(&text)?)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sub {
    Query,
    Entries,
    Export,
    Ingest,
    Compact,
    Aggregate,
    Prune,
    Doctor,
    Version,
    Daemon,
}
impl Sub {
    fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "query" => Self::Query,
            "entries" => Self::Entries,
            "export" => Self::Export,
            "ingest" => Self::Ingest,
            "compact" => Self::Compact,
            "aggregate" => Self::Aggregate,
            "prune" => Self::Prune,
            "doctor" => Self::Doctor,
            "version" => Self::Version,
            "daemon" => Self::Daemon,
            _ => return None,
        })
    }
    fn takes_now(self) -> bool {
        matches!(self, Self::Query | Self::Export | Self::Ingest)
    }
}

#[derive(Debug, Default)]
struct Flags {
    config: Option<PathBuf>,
    format: Option<String>,
    now: Option<String>,
    acquire_timeout_ms: Option<u64>,
    dry_run: bool,
    retention_days_raw: Option<u64>,
    retention_days_parquet: Option<u64>,
}

fn parse_args(args: &[OsString]) -> Result<(Sub, Flags), EngineError> {
    let usage = EngineError::Usage;
    let mut iter = args.iter();
    let name = iter
        .next()
        .ok_or_else(|| usage(UsageIssue::NoSubcommand))?
        .to_str()
        .ok_or_else(|| usage(UsageIssue::UnknownSubcommand))?;
    let sub = Sub::parse(name).ok_or_else(|| usage(UsageIssue::UnknownSubcommand))?;
    let mut flags = Flags::default();
    while let Some(arg) = iter.next() {
        let text = arg
            .to_str()
            .ok_or_else(|| usage(UsageIssue::UnexpectedArgument))?;
        let Some(flag) = text.strip_prefix("--") else {
            return Err(usage(UsageIssue::UnexpectedArgument));
        };
        let (key, inline) = match flag.split_once('=') {
            Some((k, v)) => (k, Some(OsString::from(v))),
            None => (flag, None),
        };
        // The only flag without a value.
        if key == "dry-run" && sub == Sub::Prune && inline.is_none() {
            flags.dry_run = true;
            continue;
        }
        let allowed = match key {
            "config" | "format" => true,
            "now" => sub.takes_now(),
            "acquire-timeout-ms" => sub == Sub::Daemon,
            "retention-days-raw" | "retention-days-parquet" => sub == Sub::Prune,
            _ => false,
        };
        if !allowed {
            return Err(usage(UsageIssue::UnknownFlag));
        }
        let value = match inline {
            Some(v) => v,
            None => iter
                .next()
                .cloned()
                .ok_or_else(|| usage(UsageIssue::MissingFlagValue))?,
        };
        match key {
            "config" => flags.config = Some(PathBuf::from(value)),
            "format" => {
                flags.format = Some(
                    value
                        .into_string()
                        .map_err(|_| usage(UsageIssue::BadFormat))?,
                );
            }
            "now" => {
                flags.now = Some(value.into_string().map_err(|_| usage(UsageIssue::BadNow))?);
            }
            _ => {
                let number = value
                    .to_str()
                    .and_then(|v| v.parse().ok())
                    .ok_or_else(|| usage(UsageIssue::BadNumber))?;
                match key {
                    "retention-days-raw" => flags.retention_days_raw = Some(number),
                    "retention-days-parquet" => flags.retention_days_parquet = Some(number),
                    _ => flags.acquire_timeout_ms = Some(number),
                }
            }
        }
    }
    Ok((sub, flags))
}

/// What a subcommand produced.
enum Output {
    Json(Value),
    Text { text: String, exit: i32 },
}

/// Runs the CLI against the given streams and returns the process exit code. A panic anywhere is
/// caught and reported as `internal_error` with **no payload**.
pub fn run(
    args: &[OsString],
    stdin: &mut dyn Read,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
    env: &dyn Fn(&str) -> Option<OsString>,
) -> i32 {
    let outcome = catch_unwind(AssertUnwindSafe(|| dispatch(args, stdin, env)));
    let result = outcome.unwrap_or(Err(EngineError::Internal));
    match result {
        Ok(Output::Json(value)) => match serde_json::to_vec(&value) {
            Ok(mut bytes) => {
                bytes.push(b'\n');
                write_or_fail(stdout, &bytes)
            }
            Err(_) => fail(stderr, &EngineError::Internal),
        },
        Ok(Output::Text { text, exit }) => {
            if write_or_fail(stdout, text.as_bytes()) == 0 {
                exit
            } else {
                1
            }
        }
        Err(error) => fail(stderr, &error),
    }
}

fn write_or_fail(out: &mut dyn Write, bytes: &[u8]) -> i32 {
    match out.write_all(bytes).and_then(|()| out.flush()) {
        Ok(()) => 0,
        Err(_) => 1,
    }
}

fn fail(stderr: &mut dyn Write, error: &EngineError) -> i32 {
    let body = json!({"protocol_version": 1, "ok": false, "error": error.to_value()});
    let mut bytes = serde_json::to_vec(&body).unwrap_or_default();
    bytes.push(b'\n');
    let _ = stderr.write_all(&bytes);
    let _ = stderr.flush();
    if matches!(error, EngineError::Usage(_)) {
        2
    } else {
        1
    }
}

fn dispatch(
    args: &[OsString],
    stdin: &mut dyn Read,
    env: &dyn Fn(&str) -> Option<OsString>,
) -> Result<Output, EngineError> {
    let (sub, flags) = parse_args(args)?;
    let json_only = |flags: &Flags| match flags.format.as_deref() {
        None | Some("json") => Ok(()),
        Some(_) => Err(EngineError::Usage(UsageIssue::BadFormat)),
    };
    if sub == Sub::Version {
        // Cheap and side-effect free: no configuration is read, nothing touches the disk.
        return match flags.format.as_deref() {
            None | Some("json") => Ok(Output::Json(version_value())),
            Some("text") => Ok(Output::Text {
                text: format!("astrolab {}\n", crate::ENGINE_VERSION),
                exit: 0,
            }),
            Some(_) => Err(EngineError::Usage(UsageIssue::BadFormat)),
        };
    }
    let clock: Arc<dyn Clock> = match &flags.now {
        Some(now) => {
            Arc::new(FixedClock::parse(now).map_err(|_| EngineError::Usage(UsageIssue::BadNow))?)
        }
        None => Arc::new(SystemClock),
    };
    let loaded = load_config(flags.config.as_deref(), env)?;
    match sub {
        Sub::Doctor => {
            let report = doctor::run(&loaded, env);
            let failed = report.failed();
            match flags.format.as_deref() {
                None | Some("text") => Ok(Output::Text {
                    text: report.to_text(),
                    exit: i32::from(failed),
                }),
                Some("json") => Ok(Output::Text {
                    text: format!("{}\n", report.to_json()),
                    exit: i32::from(failed),
                }),
                Some(_) => Err(EngineError::Usage(UsageIssue::BadFormat)),
            }
        }
        Sub::Daemon => {
            json_only(&flags)?;
            run_daemon(loaded.config, &flags).map(|()| Output::Json(json!({"stopped": true})))
        }
        Sub::Query | Sub::Export => {
            json_only(&flags)?;
            let service = Service::new(loaded.config, clock);
            let bytes = read_spec(stdin, service.config().limits.max_spec_bytes)?;
            let token = CancellationToken::default();
            let value = if sub == Sub::Query {
                service.query_or_export(&bytes, &token)?
            } else {
                service.execute(Op::Export, &bytes, &token)?
            };
            Ok(Output::Json(capped(&service, value)?))
        }
        Sub::Entries => {
            json_only(&flags)?;
            let service = Service::new(loaded.config, clock);
            let bytes = read_spec(stdin, service.config().limits.max_spec_bytes)?;
            let value = service.execute(Op::Entries, &bytes, &CancellationToken::default())?;
            Ok(Output::Json(capped(&service, value)?))
        }
        Sub::Ingest => {
            json_only(&flags)?;
            let service = Service::new(loaded.config, clock);
            Ok(Output::Json(service.ingest_ndjson(stdin)?))
        }
        Sub::Compact | Sub::Aggregate | Sub::Prune => {
            json_only(&flags)?;
            let op = match sub {
                Sub::Compact => Op::Compact,
                Sub::Aggregate => Op::Aggregate,
                _ => Op::Prune,
            };
            let service = Service::new(loaded.config, clock);
            let payload = if op == Op::Prune {
                json!({
                    "dry_run": flags.dry_run,
                    "retention_days_raw": flags.retention_days_raw,
                    "retention_days_parquet": flags.retention_days_parquet,
                })
            } else {
                json!({})
            };
            service
                .execute(
                    op,
                    payload.to_string().as_bytes(),
                    &CancellationToken::default(),
                )
                .map(Output::Json)
        }
        Sub::Version => Err(EngineError::Internal),
    }
}

/// Reads the spec from stdin, at most `max + 1` bytes: one byte over the ceiling is proof the
/// document is too large, and the rest of the stream is never read or parsed.
fn read_spec(stdin: &mut dyn Read, max: u64) -> Result<Vec<u8>, EngineError> {
    let mut bytes = Vec::new();
    stdin
        .take(max.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| stdin_error(e.kind()))?;
    if bytes.len() as u64 > max {
        return Err(EngineError::Core(CoreError::LimitExceeded {
            limit: LimitName::MaxSpecBytes,
            value: max,
        }));
    }
    Ok(bytes)
}

/// Enforces `max_response_bytes` on the serialised output, as the daemon does on its frame.
fn capped(service: &Service, value: Value) -> Result<Value, EngineError> {
    let cap = service.config().limits.max_response_bytes;
    let size = serde_json::to_vec(&value)
        .map_err(|_| EngineError::Internal)?
        .len() as u64;
    if size > cap {
        return Err(EngineError::Core(CoreError::ResultTooLarge { value: cap }));
    }
    Ok(value)
}

fn run_daemon(config: Config, flags: &Flags) -> Result<(), EngineError> {
    let socket = PathBuf::from(&config.engine.socket);
    let sink = log::stderr_sink();
    let mut opts = Options::from_config(&config, sink.clone());
    if let Some(ms) = flags.acquire_timeout_ms {
        opts.acquire_timeout = Duration::from_millis(ms);
    }
    let backend = Arc::new(Service::new(config, Arc::new(SystemClock)));
    let server = Server::bind(&socket, backend, opts)?;
    let handle = server.shutdown_handle();
    let mut signals = signal_hook::iterator::Signals::new([
        signal_hook::consts::SIGTERM,
        signal_hook::consts::SIGINT,
    ])
    .map_err(|_| EngineError::Startup(StartupIssue::ThreadSpawnFailed))?;
    std::thread::Builder::new()
        .name("astrolab-signals".into())
        .spawn(move || {
            if signals.forever().next().is_some() {
                handle.trigger();
            }
        })
        .map_err(|_| EngineError::Startup(StartupIssue::ThreadSpawnFailed))?;
    sink("listening");
    server.serve();
    Ok(())
}
