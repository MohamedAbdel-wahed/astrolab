//! The package's Laravel config section.
use astrolab::config::{Config, SourceConfig};
use laravel::config::Section;

/// The core's defaults without its log sources: which logs an application has, and where, is
/// for the application to say.
fn core_defaults() -> Config {
    let mut config = Config::default();
    config
        .sources
        .retain(|_, source| !matches!(source, SourceConfig::Logs { .. }));
    config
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
    /// Whether the scheduler runs `astrolab:compact` daily at 03:00 and `astrolab:prune`, which
    /// deletes data past retention, at 04:00.
    #[env("ASTROLAB_SCHEDULE", default = false)]
    pub schedule: bool,
    /// Everything else the core is configured with: sources (no log source by default), money fields, security mapping,
    /// and `ingest` (privacy, size limits and the per-event property allowlist, empty by default).
    #[section(default = core_defaults())]
    pub core: astrolab::config::Config,
}

/// The on/off switches and the dashboard's settings. A section of its own, so that
/// [`AstrolabConfig`] stays as it was in 0.1.0.
#[derive(Debug, Clone, Section)]
#[non_exhaustive]
pub struct AstrolabSwitches {
    /// Off: `track()` records nothing, there is no dashboard and nothing is scheduled. Queries
    /// that the application asks for still answer from what is stored.
    #[env("ASTROLAB_ENABLED", default = true)]
    pub enabled: bool,
    /// Off: the dashboard has no routes.
    #[env("ASTROLAB_DASHBOARD_ENABLED", default = true)]
    pub dashboard: bool,
    /// Where the dashboard answers.
    #[env("ASTROLAB_DASHBOARD_PATH", default = "astrolab".to_owned())]
    pub path: String,
    /// The only host the dashboard answers on; unset is any.
    #[env("ASTROLAB_DASHBOARD_DOMAIN")]
    pub domain: Option<String>,
    /// The IANA time zone the pages show times in. Unset is UTC.
    #[env("ASTROLAB_DASHBOARD_TIMEZONE")]
    pub timezone: Option<String>,
    /// Off: no log pages and no link to them. Secrets in log lines are hidden by pattern; some
    /// may remain.
    #[env("ASTROLAB_LOGS_ENABLED", default = true)]
    pub logs: bool,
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
