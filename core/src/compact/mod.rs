//! Compaction: raw NDJSON events into date-partitioned Parquet, committed through one manifest.

pub mod manifest;
pub mod parquet;
