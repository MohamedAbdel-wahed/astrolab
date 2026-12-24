//! Astrolab's safe, typed query and result foundation.
#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod clock;
pub mod compact;
pub mod config;
pub mod doctor;
pub mod entries;
pub mod error;
pub mod exec;
pub mod export;
pub mod ingest;
pub mod limits;
pub mod parsers;
pub mod paths;
pub mod plan;
pub mod redact;
pub mod result;
pub mod rollup;
pub mod spec;
pub mod timestamp;
pub mod window;

pub use error::Error;
