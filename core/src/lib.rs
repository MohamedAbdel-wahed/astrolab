//! Astrolab's safe, typed query and result foundation.
#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod config;
pub mod error;
pub mod limits;
pub mod result;
pub mod spec;
pub mod timestamp;

pub use error::Error;
