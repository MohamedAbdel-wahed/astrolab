//! The Astrolab engine: the CLI and the Unix-socket daemon around the `astrolab` core library.
//!
//! The core is a pure library; this crate owns everything that needs a process boundary -- the
//! socket and its permissions, the concurrency semaphore, the timeout watchdog, `catch_unwind`.
#![forbid(unsafe_code)]

#[cfg(not(unix))]
compile_error!("astrolab-engine requires a Unix platform (Unix sockets, openat, umask)");

pub mod cli;
pub mod daemon;
pub mod doctor;
pub mod error;
pub mod export;
pub mod log;
pub mod protocol;
pub mod semaphore;
pub mod service;
#[doc(hidden)]
pub mod testkit;

pub use error::EngineError;

/// The engine release, reported by `version` and compared with `engine.version` by `doctor`.
pub const ENGINE_VERSION: &str = env!("CARGO_PKG_VERSION");
