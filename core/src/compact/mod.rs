//! Compaction: raw NDJSON events into date-partitioned Parquet, committed through one manifest.

pub mod first_seen;
pub mod manifest;
pub mod parquet;
pub mod prune;
pub mod run;
pub use prune::PruneReport;
pub use run::{CompactReport, run};
