//! Laravel for Rust adapter for Astrolab: the core runs in-process.
//!
//! Every builder here is a spec builder. Nothing touches a source until [`Query::get`], which
//! resolves the [`Astrolab`] service, builds a core spec and runs the core on a blocking thread.
//! The adapter holds no aggregation, limit, field-name or path logic: the core validates.
#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod client;
mod config;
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
pub use client::{Astrolab, QueryResult, Row, row};
pub use config::AstrolabConfig;
pub use error::Error;
pub use provider::AstrolabServiceProvider;
pub use query::{Op, Query, Security};
pub use report::{Report, Reports};
pub use track::{MAX_BUFFERED_EVENTS, Props, track};
pub use value::{IntoScalar, IntoSeconds};

/// Compiles the README's examples.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
