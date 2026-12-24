//! The engine's error type.
//!
//! It follows `docs/security-and-limits.md` section 11 exactly: **every payload is a closed enum, a
//! number, or a core [`astrolab_core::Error`]**. There is no `String`, no `PathBuf`, no
//! `std::io::Error` and no `#[from]` conversion from one anywhere in this file, so a message can
//! only ever be assembled from fixed text. That is a structural restriction, not a proof that
//! nothing leaks; `engine/tests/secret_leak.rs` is the test that checks the behaviour.
use astrolab_core::{
    Error as CoreError,
    export::{ExportError, Unsupported},
};
use serde::Serialize;
use serde_json::{Value, json};
use std::fmt;

/// Why a request frame or payload was refused before any query logic ran.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestIssue {
    /// A zero-length frame.
    EmptyFrame,
    /// The frame is not valid UTF-8.
    NotUtf8,
    /// The frame is not syntactically valid JSON.
    NotJson,
    /// The envelope is JSON but is not the closed request object.
    EnvelopeShape,
    /// `id` is not a string of at most 128 bytes.
    IdInvalid,
    /// The payload is missing, or is not the shape the op requires.
    PayloadShape,
    /// `export` was given a spec with no file `output`.
    ExportRequiresFileOutput,
    /// `query` was given a spec with a file `output`; use `export` (a query has no side effects).
    QueryRejectsFileOutput,
    /// `prune` was told to expect another retention than this engine is configured with.
    RetentionMismatch,
}
impl RequestIssue {
    fn describe(self) -> &'static str {
        match self {
            Self::EmptyFrame => "request frame is empty",
            Self::NotUtf8 => "request frame is not valid UTF-8",
            Self::NotJson => "request frame is not valid JSON",
            Self::EnvelopeShape => "request envelope is not the documented object",
            Self::IdInvalid => "request id must be a string of at most 128 bytes",
            Self::PayloadShape => "request payload is missing or has the wrong shape",
            Self::ExportRequiresFileOutput => "export requires a spec with a file output",
            Self::QueryRejectsFileOutput => {
                "a query has no side effects; send a spec with a file output to export"
            }
            Self::RetentionMismatch => {
                "nothing was deleted: the engine's configured retention is not the expected one"
            }
        }
    }
}

/// A capability this build does not have. Closed, so the message can name it safely.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Feature {
    /// `aggregate` rollups (phase 2e).
    Aggregate,
    /// Parquet export.
    ExportParquet,
    /// gzip / zstd export compression.
    ExportCompression,
}
impl Feature {
    fn describe(self) -> &'static str {
        match self {
            Self::Aggregate => "aggregate is implemented in phase 2e",
            Self::ExportParquet => "parquet export is not available in this build",
            Self::ExportCompression => "export compression is not available in this build",
        }
    }
}

/// Why the process could not start serving, or could not load its configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StartupIssue {
    /// The configuration file that was asked for does not exist.
    ConfigNotFound,
    /// The configuration file exists but cannot be read.
    ConfigUnreadable,
    /// The configuration file exceeds the size ceiling.
    ConfigTooLarge,
    /// The socket path does not fit in `sockaddr_un.sun_path`.
    SocketPathTooLong,
    /// Another daemon answered on the socket path.
    SocketInUse,
    /// Something that is not a socket occupies the socket path; it is never unlinked.
    SocketPathNotSocket,
    /// The path holds a socket but whether it is alive could not be established; it is left alone.
    SocketProbeFailed,
    /// `bind(2)` failed.
    SocketBindFailed,
    /// The bound socket is not mode 0600 and owned by this user.
    SocketModeUnsafe,
    /// `limits.max_concurrent_queries` is zero, which would refuse every query.
    ConcurrencyZero,
    /// The operating system refused to start a thread.
    ThreadSpawnFailed,
}
impl StartupIssue {
    fn describe(self) -> &'static str {
        match self {
            Self::ConfigNotFound => "configuration file not found",
            Self::ConfigUnreadable => "configuration file cannot be read",
            Self::ConfigTooLarge => "configuration file is too large",
            Self::SocketPathTooLong => "socket path is too long for a Unix socket",
            Self::SocketInUse => "another daemon is already listening on the socket",
            Self::SocketPathNotSocket => {
                "the socket path is occupied by something that is not a socket"
            }
            Self::SocketProbeFailed => "could not establish whether the existing socket is stale",
            Self::SocketBindFailed => "could not bind the socket",
            Self::SocketModeUnsafe => "the socket is not mode 0600 owned by this user",
            Self::ConcurrencyZero => "limits.max_concurrent_queries must be at least 1",
            Self::ThreadSpawnFailed => "could not start a worker thread",
        }
    }
}

/// A command-line usage mistake. The offending argument is never echoed back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UsageIssue {
    /// No subcommand was given.
    NoSubcommand,
    /// The subcommand is not one of the closed set.
    UnknownSubcommand,
    /// A flag this subcommand does not take.
    UnknownFlag,
    /// A flag that needs a value had none.
    MissingFlagValue,
    /// A positional argument; the spec arrives on stdin, never argv.
    UnexpectedArgument,
    /// `--format` named a format this subcommand does not produce.
    BadFormat,
    /// A numeric flag value did not parse.
    BadNumber,
    /// `--now` is not an RFC 3339 instant.
    BadNow,
}
impl UsageIssue {
    fn describe(self) -> &'static str {
        match self {
            Self::NoSubcommand => "no subcommand given",
            Self::UnknownSubcommand => "unknown subcommand",
            Self::UnknownFlag => "unknown flag for this subcommand",
            Self::MissingFlagValue => "a flag is missing its value",
            Self::UnexpectedArgument => {
                "unexpected argument; a spec is read from stdin and never from the command line"
            }
            Self::BadFormat => "unsupported --format for this subcommand",
            Self::BadNumber => "a numeric flag value is not a number",
            Self::BadNow => "--now must be an RFC 3339 instant",
        }
    }
}

/// Every way the engine can refuse or fail. See the module docs for the payload rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineError {
    /// An error from the core library, passed through with its own stable code.
    Core(CoreError),
    /// A malformed request frame or payload.
    InvalidRequest(RequestIssue),
    /// The `op` is not in the closed enum. Never defaulted.
    UnknownOp,
    /// A request or ingest batch larger than its ceiling.
    RequestTooLarge {
        /// The ceiling in bytes.
        limit: u64,
    },
    /// An export target already exists and `output.overwrite` was false.
    ExportTargetExists,
    /// A capability this build lacks.
    NotImplemented(Feature),
    /// Startup or configuration failure.
    Startup(StartupIssue),
    /// A command-line mistake.
    Usage(UsageIssue),
    /// A panic or an unexpected internal state. Carries no payload by design.
    Internal,
}
impl From<CoreError> for EngineError {
    fn from(error: CoreError) -> Self {
        Self::Core(error)
    }
}
impl From<ExportError> for EngineError {
    fn from(error: ExportError) -> Self {
        match error {
            ExportError::Core(error) => Self::Core(error),
            ExportError::TargetExists => Self::ExportTargetExists,
            ExportError::Unsupported(Unsupported::Parquet) => {
                Self::NotImplemented(Feature::ExportParquet)
            }
            ExportError::Unsupported(Unsupported::Compression) => {
                Self::NotImplemented(Feature::ExportCompression)
            }
        }
    }
}
impl EngineError {
    /// The stable machine-readable code.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Core(e) => e.code(),
            Self::InvalidRequest(_) => "invalid_request",
            Self::UnknownOp => "unknown_op",
            Self::RequestTooLarge { .. } => "request_too_large",
            Self::ExportTargetExists => "export_target_exists",
            Self::NotImplemented(_) => "not_implemented",
            Self::Startup(_) => "startup_failed",
            Self::Usage(_) => "usage_error",
            Self::Internal => "internal_error",
        }
    }

    /// The `{code, message, details}` object used by both transports.
    pub fn to_value(&self) -> Value {
        match self {
            Self::Core(e) => serde_json::to_value(e).unwrap_or_else(|_| internal_value()),
            Self::InvalidRequest(issue) => envelope(self, json!({"reason": issue})),
            Self::UnknownOp => envelope(
                self,
                json!({"ops": ["query","entries","export","ingest","compact","aggregate","prune","ping","version"]}),
            ),
            Self::RequestTooLarge { limit } => envelope(self, json!({"limit_bytes": limit})),
            Self::NotImplemented(feature) => envelope(self, json!({"feature": feature})),
            Self::Startup(issue) => envelope(self, json!({"reason": issue})),
            Self::Usage(issue) => envelope(self, json!({"reason": issue})),
            Self::ExportTargetExists | Self::Internal => envelope(self, json!({})),
        }
    }
}
fn envelope(error: &EngineError, details: Value) -> Value {
    json!({"code": error.code(), "message": error.to_string(), "details": details})
}
fn internal_value() -> Value {
    json!({"code": "internal_error", "message": "internal error", "details": {}})
}
impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Core(e) => write!(f, "{e}"),
            Self::InvalidRequest(issue) => f.write_str(issue.describe()),
            Self::UnknownOp => f.write_str("unknown op"),
            Self::RequestTooLarge { limit } => write!(f, "request exceeds {limit} bytes"),
            Self::ExportTargetExists => f.write_str(
                "an export with that file name already exists; set output.overwrite to replace it",
            ),
            Self::NotImplemented(feature) => f.write_str(feature.describe()),
            Self::Startup(issue) => f.write_str(issue.describe()),
            Self::Usage(issue) => f.write_str(issue.describe()),
            Self::Internal => f.write_str("internal error"),
        }
    }
}
impl std::error::Error for EngineError {}
