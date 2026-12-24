//! Laravel for Rust adapter for Astrolab: the core runs in-process.
//!
//! Every builder here is a spec builder. Nothing touches a source until [`Query::get`], which
//! resolves the [`Astrolab`] service, builds a core spec and runs the core on a blocking thread.
//! The adapter holds no aggregation, limit, field-name or path logic: the core validates.
#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod client;
mod commands;
mod config;
mod dashboard;
mod entries;
mod error;
mod provider;
mod query;
mod report;
mod track;
mod value;

/// The analytics core this adapter runs in-process.
pub use astrolab as core;
pub use astrolab::{
    result::{Meta, Value},
    spec::{Ident, Spec},
};
pub use astrolab_laravel_macros::report;
pub use client::{Astrolab, ExportResult, QueryResult, Row, row};
pub use config::{AstrolabConfig, AstrolabSwitches};
pub use entries::{Entries, EntryQuery};
pub use error::Error;
#[cfg(feature = "auto-discover")]
#[doc(hidden)]
pub use linkme as __linkme;
pub use provider::AstrolabServiceProvider;
pub use query::{Op, Query, Security};
#[cfg(feature = "auto-discover")]
#[doc(hidden)]
pub use report::__REPORTS;
pub use report::{Report, ReportName, Reports};
pub use track::{MAX_BUFFERED_EVENTS, Props, track};
pub use value::{IntoScalar, IntoSeconds};

/// Compiles the README's examples.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
