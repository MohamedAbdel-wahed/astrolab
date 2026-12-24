//! The operations themselves, independent of transport. The CLI and the daemon both call
//! [`Service::execute`]; neither re-implements an op.
use crate::{
    ENGINE_VERSION,
    error::{EngineError, Feature, RequestIssue},
    protocol::{Op, PROTOCOL_VERSION},
};
use astrolab_core::{
    Error as CoreError,
    clock::Clock,
    compact,
    config::{Config, SourceConfig},
    entries,
    error::LimitName,
    exec, export,
    ingest::{IngestReport, Ingestor, WriterId},
    limits::CancellationToken,
    plan,
    redact::{IncomingEvent, Redactor},
    result::QueryResult,
    spec::{self, Ident, Spec},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{io::Read, path::Path, sync::Arc};

/// Ceiling on one CLI `ingest` stdin stream. Adapters chunk to the 256 KiB frame cap; this only
/// bounds an operator piping a file in by hand.
pub const MAX_INGEST_BYTES: usize = 16 * 1024 * 1024;

/// Configuration plus a clock: everything an op needs.
pub struct Service {
    config: Config,
    clock: Arc<dyn Clock>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IngestPayload {
    events: Vec<IncomingEvent>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PrunePayload {
    #[serde(default)]
    dry_run: bool,
    /// What the caller believes the retention to be; both or neither.
    retention_days_raw: Option<u64>,
    retention_days_parquet: Option<u64>,
}

impl Service {
    /// A service over `config` reading time from `clock`.
    pub fn new(config: Config, clock: Arc<dyn Clock>) -> Self {
        Self { config, clock }
    }

    /// The operator configuration.
    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Runs one op. `payload` is the request's JSON text (a spec for `query`/`export`,
    /// `{"events":[...]}` for `ingest`, ignored otherwise).
    pub fn execute(
        &self,
        op: Op,
        payload: &[u8],
        token: &CancellationToken,
    ) -> Result<Value, EngineError> {
        match op {
            Op::Query => self.query(payload, token),
            Op::Entries => self.entries(payload, token),
            Op::Export => self.export(payload, token),
            Op::Ingest => self.ingest_json(payload),
            Op::Compact => self.compact(token),
            Op::Aggregate => Err(EngineError::NotImplemented(Feature::Aggregate)),
            Op::Prune => self.prune(payload, token),
            Op::Ping => Ok(json!({"pong": true, "protocol_version": PROTOCOL_VERSION})),
            Op::Version => Ok(version_value()),
        }
    }

    /// The CLI's `query`: a spec with a file `output` is an export (the PHP adapter sends both
    /// through `astrolab query`), anything else is a read-only query. The daemon keeps the two ops
    /// apart, because only `query` is idempotent and safe to retry.
    pub fn query_or_export(
        &self,
        bytes: &[u8],
        token: &CancellationToken,
    ) -> Result<Value, EngineError> {
        let spec = self.parse_spec(bytes)?;
        if export::file_output(&spec).is_some() {
            self.run_export(&spec, token)
        } else {
            self.run_query(&spec, token)
        }
    }

    /// Checks the raw size **before** parsing, then parses. A document over the ceiling is never
    /// handed to a parser.
    pub fn parse_spec(&self, bytes: &[u8]) -> Result<Spec, EngineError> {
        let ceiling = self.config.limits.max_spec_bytes;
        if bytes.len() as u64 > ceiling {
            return Err(EngineError::Core(CoreError::LimitExceeded {
                limit: LimitName::MaxSpecBytes,
                value: ceiling,
            }));
        }
        Ok(spec::from_slice(bytes)?)
    }

    fn query(&self, bytes: &[u8], token: &CancellationToken) -> Result<Value, EngineError> {
        let spec = self.parse_spec(bytes)?;
        if export::file_output(&spec).is_some() {
            return Err(EngineError::InvalidRequest(
                RequestIssue::QueryRejectsFileOutput,
            ));
        }
        self.run_query(&spec, token)
    }

    fn export(&self, bytes: &[u8], token: &CancellationToken) -> Result<Value, EngineError> {
        let spec = self.parse_spec(bytes)?;
        if export::file_output(&spec).is_none() {
            return Err(EngineError::InvalidRequest(
                RequestIssue::ExportRequiresFileOutput,
            ));
        }
        self.run_export(&spec, token)
    }

    fn entries(&self, bytes: &[u8], token: &CancellationToken) -> Result<Value, EngineError> {
        let answer = entries::run(bytes, &self.config, token)?;
        serde_json::to_value(answer).map_err(|_| EngineError::Internal)
    }

    /// No query slot and no `timeout_ms`: only `token` stops it.
    fn compact(&self, token: &CancellationToken) -> Result<Value, EngineError> {
        let report = compact::run(&self.config, token)?;
        serde_json::to_value(report).map_err(|_| EngineError::Internal)
    }

    /// Maintenance like `compact`. Every field of the payload object is optional. An engine whose
    /// configuration is missing or older than the caller's would delete by the wrong retention, so
    /// a caller can say which one it expects and is refused if this is not it.
    fn prune(&self, bytes: &[u8], token: &CancellationToken) -> Result<Value, EngineError> {
        let shape = || EngineError::InvalidRequest(RequestIssue::PayloadShape);
        // An array would also deserialise, and `[]` would then delete for real.
        if !bytes.trim_ascii_start().starts_with(b"{") {
            return Err(shape());
        }
        let request: PrunePayload = serde_json::from_slice(bytes).map_err(|_| shape())?;
        let storage = &self.config.storage;
        match (request.retention_days_raw, request.retention_days_parquet) {
            (None, None) => {}
            (Some(raw), Some(parquet)) => {
                if (raw, parquet) != (storage.retention_days_raw, storage.retention_days_parquet) {
                    return Err(EngineError::InvalidRequest(RequestIssue::RetentionMismatch));
                }
            }
            _ => return Err(shape()),
        }
        let report = compact::prune::run(&self.config, &*self.clock, token, request.dry_run)?;
        serde_json::to_value(report).map_err(|_| EngineError::Internal)
    }

    fn run(&self, spec: &Spec, token: &CancellationToken) -> Result<QueryResult, EngineError> {
        let plan = plan::build(spec, &self.config, &*self.clock)?;
        Ok(exec::execute(&plan, token.clone(), None)?)
    }

    fn run_query(&self, spec: &Spec, token: &CancellationToken) -> Result<Value, EngineError> {
        let result = self.run(spec, token)?;
        serde_json::to_value(&result).map_err(|_| EngineError::Internal)
    }

    fn run_export(&self, spec: &Spec, token: &CancellationToken) -> Result<Value, EngineError> {
        let Some(output) = export::file_output(spec) else {
            return Err(EngineError::InvalidRequest(
                RequestIssue::ExportRequiresFileOutput,
            ));
        };
        // Refuse what this build cannot write before spending a scan on it.
        output.supported()?;
        let result = self.run(spec, token)?;
        let written = output.write(&result, Path::new(&self.config.storage.export_dir))?;
        let value = serde_json::to_value(&result).map_err(|_| EngineError::Internal)?;
        let Value::Object(mut object) = value else {
            return Err(EngineError::Internal);
        };
        object.insert(
            "export".to_owned(),
            serde_json::to_value(written).map_err(|_| EngineError::Internal)?,
        );
        Ok(Value::Object(object))
    }

    fn ingest_json(&self, payload: &[u8]) -> Result<Value, EngineError> {
        let batch: IngestPayload = serde_json::from_slice(payload)
            .map_err(|_| EngineError::InvalidRequest(RequestIssue::PayloadShape))?;
        let report = self.ingestor()?.ingest(batch.events, &*self.clock)?;
        Ok(report_value(&report))
    }

    /// The CLI's `ingest`: NDJSON, one event per line, on `input`. The stream is capped at
    /// [`MAX_INGEST_BYTES`] and read through the core's bounded line reader.
    pub fn ingest_ndjson<R: Read>(&self, input: R) -> Result<Value, EngineError> {
        let mut bytes = Vec::new();
        input
            .take(MAX_INGEST_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| crate::cli::stdin_error(e.kind()))?;
        if bytes.len() > MAX_INGEST_BYTES {
            return Err(EngineError::RequestTooLarge {
                limit: MAX_INGEST_BYTES as u64,
            });
        }
        let report = self
            .ingestor()?
            .ingest_ndjson(bytes.as_slice(), &*self.clock)?;
        Ok(report_value(&report))
    }

    fn ingestor(&self) -> Result<Ingestor, EngineError> {
        let Some(name) = self
            .config
            .sources
            .iter()
            .find(|(_, source)| matches!(source, SourceConfig::Events { .. }))
            .map(|(name, _)| name.as_str())
        else {
            return Err(CoreError::SourceUnknown {
                source: Ident::new("events")?,
            }
            .into());
        };
        let mut redactor = Redactor::from_config(&self.config, name)?;
        for (event, properties) in &self.config.ingest.allowlist {
            redactor = redactor.with_property_allowlist(event.clone(), properties);
        }
        let writer = WriterId::new(&self.config.ingest.writer_id)?;
        Ok(Ingestor::open(&self.config, name, writer, redactor)?.durable())
    }
}

/// The `version` op's result.
pub fn version_value() -> Value {
    json!({
        "version": ENGINE_VERSION,
        "engine_version": ENGINE_VERSION,
        "protocol_versions": crate::protocol::SUPPORTED_VERSIONS,
        "spec_versions": ["1.0"],
    })
}

fn report_value(report: &IngestReport) -> Value {
    let rejected: Vec<Value> = report
        .rejected
        .iter()
        .map(|r| json!({"index": r.index, "error": serde_json::to_value(&r.error).unwrap_or(Value::Null)}))
        .collect();
    json!({
        "accepted": report.accepted,
        "rejected": rejected,
        "money_skipped": report.money_skipped,
        "skipped_lines": report.skipped_lines,
        "warnings": report.warnings,
        "seq_range": report.seq_range.map(|(first, last)| json!([first, last])),
    })
}
