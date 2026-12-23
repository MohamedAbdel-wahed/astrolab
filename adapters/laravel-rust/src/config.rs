//! The package's Laravel config section.
use std::collections::BTreeMap;

use astrolab::config::{Config, Ingest};
use laravel::config::Section;

/// The core's defaults, with the ingest settings stated here: the core's documented example
/// allowlist would silently drop properties of an application's `order_paid` events.
fn core_defaults() -> Config {
    Config {
        ingest: Ingest {
            allowlist: BTreeMap::new(),
            ..Ingest::default()
        },
        ..Config::default()
    }
}

/// Astrolab's settings. There is no published file: override them from the environment, or in the
/// application's `with_config` through `config.section_mut::<AstrolabConfig>()`.
#[derive(Debug, Clone, Section)]
pub struct AstrolabConfig {
    /// Root of the event store. Unset keeps `core.storage.root`.
    #[env("ASTROLAB_STORAGE_ROOT")]
    pub storage_root: Option<String>,
    /// Query timeout ceiling in milliseconds.
    #[env("ASTROLAB_TIMEOUT_MS")]
    pub timeout_ms: Option<u64>,
    /// Advisory memory ceiling in MiB.
    #[env("ASTROLAB_MAX_MEMORY_MB")]
    pub max_memory_mb: Option<u64>,
    /// Scanned-row ceiling.
    #[env("ASTROLAB_MAX_ROWS_SCANNED")]
    pub max_rows_scanned: Option<u64>,
    /// Result-row ceiling.
    #[env("ASTROLAB_MAX_RESULT_ROWS")]
    pub max_result_rows: Option<u64>,
    /// Identifies this writer in event files and sequence numbers.
    #[env("ASTROLAB_WRITER_ID")]
    pub writer_id: Option<String>,
    /// Everything else the core is configured with: sources, money fields, security mapping,
    /// and `ingest` (privacy, size limits and the per-event property allowlist, empty here).
    #[section(default = core_defaults())]
    pub core: astrolab::config::Config,
}

impl AstrolabConfig {
    /// The core configuration with the environment overrides applied.
    pub fn engine_config(&self) -> astrolab::config::Config {
        let mut config = self.core.clone();
        if let Some(root) = &self.storage_root {
            config.storage.root.clone_from(root);
        }
        if let Some(writer_id) = &self.writer_id {
            config.ingest.writer_id.clone_from(writer_id);
        }
        let limits = &mut config.limits;
        for (target, value) in [
            (&mut limits.timeout_ms, self.timeout_ms),
            (&mut limits.max_memory_mb, self.max_memory_mb),
            (&mut limits.max_rows_scanned, self.max_rows_scanned),
            (&mut limits.max_result_rows, self.max_result_rows),
        ] {
            if let Some(value) = value {
                *target = value;
            }
        }
        config
    }
}
