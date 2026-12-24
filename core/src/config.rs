//! Typed operator configuration. Paths and environment-variable names live here only.
//! Endpoint rules are segmented path templates, never regular expressions.
use crate::{
    error::{Error, SpecIssue},
    limits::Limits,
    spec::{Ident, ThresholdWindowMode as WindowMode},
};
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::BTreeMap;

/// Closed operator setting for EngineMode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum EngineMode {
    /// Wire value `auto`.
    #[serde(rename = "auto")]
    Auto,
    /// Wire value `daemon`.
    #[serde(rename = "daemon")]
    Daemon,
    /// Wire value `cli`.
    #[serde(rename = "cli")]
    Cli,
}
/// Closed operator setting for Flush.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Flush {
    /// Wire value `request_end`.
    #[serde(rename = "request_end")]
    RequestEnd,
}
/// Closed operator setting for OnOversize.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum OnOversize {
    /// Wire value `truncate_and_warn`.
    #[serde(rename = "truncate_and_warn")]
    TruncateAndWarn,
}
/// Closed operator setting for IpStrategy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum IpStrategy {
    /// Wire value `redact`.
    #[serde(rename = "redact")]
    Redact,
    /// Wire value `truncate`.
    #[serde(rename = "truncate")]
    Truncate,
    /// Wire value `hash`.
    #[serde(rename = "hash")]
    Hash,
}
/// Closed operator setting for OnInvalidMoney.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum OnInvalidMoney {
    /// Wire value `error`.
    #[serde(rename = "error")]
    Error,
    /// Wire value `skip_record`.
    #[serde(rename = "skip_record")]
    SkipRecord,
    /// Wire value `null`.
    #[serde(rename = "null")]
    Null,
}
/// Closed operator setting for LogParser.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum LogParser {
    /// Wire value `nginx_combined_request_time`.
    #[serde(rename = "nginx_combined_request_time")]
    NginxCombinedRequestTime,
    /// Wire value `laravel`.
    #[serde(rename = "laravel")]
    Laravel,
    /// Wire value `jsonl`.
    #[serde(rename = "jsonl")]
    Jsonl,
    /// Wire value `nginx_error`.
    #[serde(rename = "nginx_error")]
    NginxError,
}
/// Closed operator setting for EndpointFallback.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum EndpointFallback {
    /// Wire value `(other)`.
    #[serde(rename = "(other)")]
    Other,
    /// Wire value `path`.
    #[serde(rename = "path")]
    Path,
}
/// Documented `Engine` settings with secure defaults.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Engine {
    /// Operator `binary` setting.
    pub binary: String,
    /// Operator `version` setting.
    pub version: String,
    /// Operator `sha256` setting.
    pub sha256: Option<String>,
    /// Operator `signature` setting.
    pub signature: Option<String>,
    /// Operator `mode` setting.
    pub mode: EngineMode,
    /// Operator `socket` setting.
    pub socket: String,
    /// Operator `connect_timeout_ms` setting.
    pub connect_timeout_ms: u64,
}
impl Default for Engine {
    fn default() -> Self {
        Self {
            binary: "storage/astrolab/bin/astrolab".into(),
            version: crate::ENGINE_VERSION.into(),
            sha256: None,
            signature: None,
            mode: EngineMode::Auto,
            socket: "storage/astrolab/astrolab.sock".into(),
            connect_timeout_ms: 250,
        }
    }
}
/// Documented `Storage` settings with secure defaults.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Storage {
    /// Operator `root` setting.
    pub root: String,
    /// Operator `dir_mode` setting.
    pub dir_mode: String,
    /// Operator `file_mode` setting.
    pub file_mode: String,
    /// Operator `export_dir` setting.
    pub export_dir: String,
    /// Operator `retention_days_raw` setting.
    pub retention_days_raw: u64,
    /// Operator `retention_days_parquet` setting.
    pub retention_days_parquet: u64,
    /// Operator `retention_days_rollup` setting.
    pub retention_days_rollup: u64,
}
impl Storage {
    /// No retention is 0 days, and parts are kept at least as long as raw files: otherwise data
    /// would be deleted while a raw copy still answers queries.
    pub(crate) fn retention_is_valid(&self) -> bool {
        self.retention_days_raw > 0
            && self.retention_days_parquet >= self.retention_days_raw
            && self.retention_days_rollup > 0
    }
}
impl Default for Storage {
    fn default() -> Self {
        Self {
            root: "storage/astrolab".into(),
            dir_mode: "0750".into(),
            file_mode: "0640".into(),
            export_dir: "storage/astrolab/exports".into(),
            retention_days_raw: 14,
            retention_days_parquet: 400,
            retention_days_rollup: 1100,
        }
    }
}
/// Documented `Ingest` settings with secure defaults.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Ingest {
    /// Operator `flush` setting.
    pub flush: Flush,
    /// Operator `max_properties` setting.
    pub max_properties: u64,
    /// Operator `max_value_bytes` setting.
    pub max_value_bytes: u64,
    /// Operator `max_event_bytes` setting.
    pub max_event_bytes: u64,
    /// Operator `on_oversize` setting.
    pub on_oversize: OnOversize,
    /// Stable writer identity used for raw filenames and `ingest_seq` ordering.
    pub writer_id: String,
    /// Per-event property allowlists; unlisted events allow any property.
    pub allowlist: BTreeMap<Ident, Vec<Ident>>,
    /// Operator `privacy` setting.
    pub privacy: Privacy,
}
impl Default for Ingest {
    fn default() -> Self {
        Self {
            flush: Flush::RequestEnd,
            max_properties: 64,
            max_value_bytes: 1024,
            max_event_bytes: 8192,
            on_oversize: OnOversize::TruncateAndWarn,
            writer_id: "web-1".into(),
            allowlist: BTreeMap::new(),
            privacy: Privacy::default(),
        }
    }
}
/// Documented `Privacy` settings with secure defaults.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Privacy {
    /// Operator `ip_strategy` setting.
    pub ip_strategy: IpStrategy,
    /// Operator `hash_key_env` setting.
    pub hash_key_env: String,
    /// Operator `redact_emails` setting.
    pub redact_emails: bool,
    /// Operator `redact_phones` setting.
    pub redact_phones: bool,
}
impl Default for Privacy {
    fn default() -> Self {
        Self {
            ip_strategy: IpStrategy::Truncate,
            hash_key_env: "ASTROLAB_HASH_KEY".into(),
            redact_emails: true,
            redact_phones: true,
        }
    }
}
/// Documented `Security` settings with secure defaults.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Security {
    /// Operator `source` setting.
    pub source: Option<Ident>,
    /// Operator `failed_logins` setting.
    pub failed_logins: FailedLogins,
}
/// Documented `FailedLogins` settings with secure defaults.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FailedLogins {
    /// Operator `outcome_field` setting.
    pub outcome_field: Ident,
    /// Operator `failed_value` setting.
    pub failed_value: String,
    /// Operator `actor_field` setting.
    pub actor_field: Ident,
    /// Operator `window_mode` setting.
    pub window_mode: WindowMode,
}
impl Default for FailedLogins {
    fn default() -> Self {
        Self {
            outcome_field: Ident::new("outcome").expect("documented identifier is valid"),
            failed_value: "failed".into(),
            actor_field: Ident::new("remote_addr").expect("documented identifier is valid"),
            window_mode: WindowMode::Sliding,
        }
    }
}
/// Documented `Reports` settings with secure defaults.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Reports {
    /// Operator `path` setting.
    pub path: String,
    /// Operator `auto_discover` setting.
    pub auto_discover: bool,
}
impl Default for Reports {
    fn default() -> Self {
        Self {
            path: "app/Reports".into(),
            auto_discover: true,
        }
    }
}
/// Documented `Cache` settings with secure defaults.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Cache {
    /// Operator `store` setting.
    pub store: String,
    /// Operator `default_ttl` setting.
    pub default_ttl: u64,
    /// Operator `key_prefix` setting.
    pub key_prefix: String,
    /// Operator `resolution` setting in seconds (decision A8): a relative window's `to` is floored
    /// to this; `0` disables flooring. Default 60. Consumed by [`Config::resolve_window`].
    pub resolution: u64,
}
impl Default for Cache {
    fn default() -> Self {
        Self {
            store: "default".into(),
            default_ttl: 0,
            key_prefix: "astrolab".into(),
            resolution: 60,
        }
    }
}
/// Documented `Dashboard` settings with secure defaults.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Dashboard {
    /// Operator `enabled` setting.
    pub enabled: bool,
    /// Operator `path` setting.
    pub path: String,
    /// Operator `gate` setting.
    pub gate: String,
}
impl Default for Dashboard {
    fn default() -> Self {
        Self {
            enabled: false,
            path: "/astrolab".into(),
            gate: "viewAstrolab".into(),
        }
    }
}
/// Currency metadata for an integer minor-unit field. No scaling is implicit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MoneyField {
    /// Currency code declared by the operator.
    pub currency: String,
    /// Decimal minor-unit scale, independently declared per field.
    pub scale: u8,
}
fn money_policy() -> OnInvalidMoney {
    OnInvalidMoney::Error
}
fn utc() -> String {
    "UTC".into()
}
fn other_endpoint() -> EndpointFallback {
    EndpointFallback::Other
}

/// App field names mapped onto the four canonical JSON-lines log fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FieldMap {
    /// App field holding the timestamp.
    pub ts: String,
    /// App field holding the severity.
    pub level: String,
    /// App field holding the channel or logger name.
    pub channel: String,
    /// App field holding the message.
    pub message: String,
}

/// Configured named source. This type does not open or resolve any source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SourceConfig {
    /// A named event store.
    Events {
        /// Empty means any field; otherwise a strict field allowlist.
        #[serde(default)]
        queryable: Vec<Ident>,
        /// Exact money declarations by field name.
        #[serde(default)]
        money: BTreeMap<Ident, MoneyField>,
        /// Invalid existing money values fail the report unless explicitly overridden.
        #[serde(default = "money_policy")]
        on_invalid_money: OnInvalidMoney,
    },
    /// A configured log directory and parser name.
    Logs {
        /// Closed log parser choice.
        parser: LogParser,
        /// Optional nginx `log_format` directive string.
        #[serde(default)]
        log_format: Option<String>,
        /// Optional app-to-canonical field remapping for the JSON-lines parser.
        #[serde(default)]
        field_map: Option<FieldMap>,
        /// Operator directory; never included in errors.
        base_dir: String,
        /// Operator file glob.
        glob: String,
        /// Default timestamp zone for the source.
        #[serde(default = "utc")]
        timezone: String,
        /// Unmatched endpoint behavior.
        #[serde(default = "other_endpoint")]
        unmatched_endpoint: EndpointFallback,
        /// Ordered templates, compiled into segments while loading.
        #[serde(default)]
        endpoint_rules: Vec<EndpointRule>,
        /// Empty means any field; otherwise a strict field allowlist.
        #[serde(default)]
        queryable: Vec<Ident>,
        /// Exact money declarations by field name.
        #[serde(default)]
        money: BTreeMap<Ident, MoneyField>,
        /// Invalid existing money values fail the report unless explicitly overridden.
        #[serde(default = "money_policy")]
        on_invalid_money: OnInvalidMoney,
    },
    /// A named connection with explicit table and column allowlists; no database is opened here.
    Database {
        /// Environment variable holding read-only credentials.
        dsn_env: String,
        /// Allowed tables and their allowed columns.
        tables: BTreeMap<Ident, Vec<Ident>>,
        /// Empty means any field; otherwise a strict field allowlist.
        #[serde(default)]
        queryable: Vec<Ident>,
        /// Exact money declarations by field name.
        #[serde(default)]
        money: BTreeMap<Ident, MoneyField>,
        /// Invalid existing money values fail the report unless explicitly overridden.
        #[serde(default = "money_policy")]
        on_invalid_money: OnInvalidMoney,
    },
}
impl SourceConfig {
    /// Returns compiled endpoint rules for a log source, or an empty slice otherwise.
    pub fn endpoint_rules(&self) -> &[EndpointRule] {
        match self {
            Self::Logs { endpoint_rules, .. } => endpoint_rules,
            _ => &[],
        }
    }
}

/// A single compiled path-template segment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Segment {
    /// An exact literal path segment.
    Literal(String),
    /// A named placeholder consuming exactly one segment.
    Parameter(String),
}
/// An endpoint path template whose segments were parsed at load time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EndpointRule {
    #[serde(rename = "match")]
    template: String,
    #[serde(skip)]
    segments: Vec<Segment>,
}
impl EndpointRule {
    /// Returns the parsed segments, in matching order.
    pub fn segments(&self) -> &[Segment] {
        &self.segments
    }
    /// Returns the original path template.
    pub fn template(&self) -> &str {
        &self.template
    }
}
impl<'de> Deserialize<'de> for EndpointRule {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            #[serde(rename = "match")]
            template: String,
        }
        let Wire { template } = Wire::deserialize(d)?;
        if !template.starts_with('/') || template.contains(['?', '#']) {
            return Err(serde::de::Error::custom("expected absolute path template"));
        }
        let mut segments = Vec::new();
        if template != "/" {
            for part in template[1..].split('/') {
                if let Some(name) = part.strip_prefix(':') {
                    if Ident::new(name).is_err() {
                        return Err(serde::de::Error::custom("invalid template parameter"));
                    }
                    segments.push(Segment::Parameter(name.into()));
                } else {
                    segments.push(Segment::Literal(part.into()));
                }
            }
        }
        Ok(Self { template, segments })
    }
}

/// Full operator configuration. Missing sections retain the documented secure defaults.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// Operator `engine` settings.
    pub engine: Engine,
    /// Operator `storage` settings.
    pub storage: Storage,
    /// Operator `limits` settings.
    pub limits: Limits,
    /// Operator `ingest` settings.
    pub ingest: Ingest,
    /// Operator `sources` settings.
    #[serde(default = "default_sources")]
    pub sources: BTreeMap<Ident, SourceConfig>,
    /// Operator `security` settings.
    pub security: Security,
    /// Operator `reports` settings.
    pub reports: Reports,
    /// Operator `cache` settings.
    pub cache: Cache,
    /// Operator `dashboard` settings.
    pub dashboard: Dashboard,
}
impl Config {
    /// Loads typed TOML, compiling endpoint templates and discarding parser diagnostics.
    /// Missing credentials/signatures remain absent and must be verified by the later engine.
    pub fn from_toml(input: &str) -> Result<Self, Error> {
        let invalid = || Error::SpecInvalid {
            issue: SpecIssue::Configuration,
        };
        let config: Self = toml::from_str(input).map_err(|_| invalid())?;
        if !config.storage.retention_is_valid() {
            return Err(invalid());
        }
        Ok(config)
    }
    /// Resolves a spec's `time` window against `clock`, flooring a relative window's `to` to
    /// `cache.resolution` (decision A8). This is what consumes that setting.
    pub fn resolve_window(
        &self,
        time: &crate::spec::Time,
        clock: &dyn crate::clock::Clock,
    ) -> Result<crate::result::EffectiveWindow, Error> {
        crate::window::resolve(time, self.cache.resolution, clock)
    }
}
fn default_sources() -> BTreeMap<Ident, SourceConfig> {
    toml::from_str::<SourcesDefault>(include_str!("default_sources.toml"))
        .expect("documented source defaults are valid")
        .sources
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SourcesDefault {
    sources: BTreeMap<Ident, SourceConfig>,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            engine: Engine::default(),
            storage: Storage::default(),
            limits: Limits::default(),
            ingest: Ingest::default(),
            sources: default_sources(),
            security: Security::default(),
            reports: Reports::default(),
            cache: Cache::default(),
            dashboard: Dashboard::default(),
        }
    }
}
