//! Configured ceilings and caller requests that can only lower them.
use crate::spec::SpecLimits;
use serde::{Deserialize, Serialize};

pub(crate) mod runtime;
pub use runtime::CancellationToken;

/// Effective resource limits, also serialized into result metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Limits {
    /// Configured `timeout_ms` ceiling; default 5000.
    pub timeout_ms: u64,
    /// Configured `max_memory_mb` ceiling; default 1024.
    pub max_memory_mb: u64,
    /// Configured `max_rows_scanned` ceiling; default 50000000.
    pub max_rows_scanned: u64,
    /// Configured `max_result_rows` ceiling; default 10000.
    pub max_result_rows: u64,
    /// Configured `max_group_cardinality` ceiling; default 100000.
    pub max_group_cardinality: u64,
    /// Configured `max_concurrent_queries` ceiling; default 4.
    pub max_concurrent_queries: u64,
    /// Configured `max_spec_bytes` ceiling; default 262144.
    pub max_spec_bytes: u64,
    /// Configured `max_record_bytes` ceiling; default 1048576.
    pub max_record_bytes: u64,
    /// Configured `max_distinct_states` ceiling; default 10000000.
    pub max_distinct_states: u64,
    /// Configured `max_partitions_scanned` ceiling; default 5000.
    pub max_partitions_scanned: u64,
    /// Configured `max_response_bytes` ceiling; default 8388608.
    pub max_response_bytes: u64,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            timeout_ms: 5000,
            max_memory_mb: 1024,
            max_rows_scanned: 50000000,
            max_result_rows: 10000,
            max_group_cardinality: 100000,
            max_concurrent_queries: 4,
            max_spec_bytes: 262144,
            max_record_bytes: 1048576,
            max_distinct_states: 10000000,
            max_partitions_scanned: 5000,
            max_response_bytes: 8388608,
        }
    }
}

/// Applies each requested ceiling using `min(requested, configured)`.
/// Fields that callers cannot request are preserved from configuration.
pub fn clamp(requested: Option<SpecLimits>, configured: &Limits) -> Limits {
    let mut result = configured.clone();
    if let Some(request) = requested {
        if let Some(value) = request.timeout_ms {
            result.timeout_ms = value.min(configured.timeout_ms);
        }
        if let Some(value) = request.max_memory_mb {
            result.max_memory_mb = value.min(configured.max_memory_mb);
        }
        if let Some(value) = request.max_rows_scanned {
            result.max_rows_scanned = value.min(configured.max_rows_scanned);
        }
        if let Some(value) = request.max_result_rows {
            result.max_result_rows = value.min(configured.max_result_rows);
        }
        if let Some(value) = request.max_group_cardinality {
            result.max_group_cardinality = value.min(configured.max_group_cardinality);
        }
        if let Some(value) = request.max_distinct_states {
            result.max_distinct_states = value.min(configured.max_distinct_states);
        }
        if let Some(value) = request.max_partitions_scanned {
            result.max_partitions_scanned = value.min(configured.max_partitions_scanned);
        }
    }
    result
}
