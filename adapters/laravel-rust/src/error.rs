//! Typed errors: one variant per core code, plus the few failures only an adapter can have.
use std::fmt;

use astrolab::{
    error::{IoKind, LimitName, ManifestIssue, PathRefusal, SafeName, SpecIssue},
    export::{ExportError, Unsupported},
    spec::Ident,
};

/// An Astrolab failure. Match on the variant or on [`Error::code`], never on the message. No
/// variant can hold a path, a credential, an OS error or row data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// `spec_invalid`: the core refused the query.
    SpecInvalid {
        /// Closed validation reason.
        issue: SpecIssue,
    },
    /// `limit_exceeded`.
    LimitExceeded {
        /// Which budget.
        limit: LimitName,
        /// Effective ceiling.
        value: u64,
    },
    /// `timeout`.
    Timeout,
    /// `too_busy`.
    TooBusy,
    /// `source_unknown`.
    UnknownSource {
        /// Source name.
        source: Ident,
    },
    /// `field_not_allowed`.
    FieldNotAllowed {
        /// Field name.
        field: Ident,
    },
    /// `security_not_configured`.
    SecurityNotConfigured,
    /// `money_must_be_minor_units`.
    MoneyMustBeMinorUnits {
        /// Field name.
        field: Ident,
    },
    /// `arithmetic_overflow`.
    ArithmeticOverflow {
        /// Field name.
        field: Ident,
    },
    /// `result_too_large`.
    ResultTooLarge {
        /// Response-byte ceiling.
        value: u64,
    },
    /// `protocol_version_unsupported`.
    ProtocolVersionUnsupported,
    /// `analysis_unsupported`.
    AnalysisUnsupported,
    /// `numeric_field_required`.
    NumericFieldRequired {
        /// Field name.
        field: Ident,
    },
    /// `first_seen_unavailable`.
    FirstSeenUnavailable,
    /// `engine_unavailable`.
    EngineUnavailable,
    /// `path_refused`.
    PathRefused {
        /// Source name.
        source: Ident,
        /// Closed reason.
        reason: PathRefusal,
    },
    /// `compaction_locked`.
    CompactionLocked,
    /// `manifest_corrupt`.
    ManifestCorrupt {
        /// Closed reason.
        reason: ManifestIssue,
    },
    /// `io_error`.
    Io {
        /// Source name.
        source: Ident,
        /// Closed classification.
        kind: IoKind,
    },
    /// `spec_invalid`: the chain has no time window.
    MissingTimeWindow,
    /// `spec_invalid`: the query kind needs a call that was not made.
    Incomplete {
        /// The missing builder method.
        missing: &'static str,
    },
    /// `spec_invalid`: the query kind cannot carry this call.
    NotApplicable {
        /// The builder method.
        method: &'static str,
    },
    /// `spec_invalid`: a duration that is not a whole number of fixed-length seconds.
    InvalidDuration,
    /// `spec_invalid`: a comparison value the spec cannot express, such as NaN.
    InvalidValue,
    /// `report_unknown`.
    UnknownReport {
        /// Requested name, made safe to print.
        name: SafeName,
    },
    /// `report_name_invalid`: a registered report's name is not one the core accepts.
    InvalidReportName {
        /// The name, sanitised for display.
        name: SafeName,
        /// The report's type.
        report: &'static str,
    },
    /// `report_duplicate`.
    DuplicateReport {
        /// Shared name, made safe to print.
        name: SafeName,
        /// First type registered under it.
        first: &'static str,
        /// Second type registered under it.
        second: &'static str,
    },
    /// `cache_unsupported`.
    CacheUnsupported,
    /// `export_target_exists`: the file is there and `output.overwrite` is false.
    ExportTargetExists,
    /// `export_unsupported`: Parquet and compression cannot be written yet.
    ExportUnsupported {
        /// What was asked for.
        what: Unsupported,
    },
    /// `result_type_mismatch`: rows do not fit the requested type.
    ResultTypeMismatch,
    /// `not_registered`: `AstrolabServiceProvider` is not registered.
    NotRegistered,
    /// `internal`: the blocking query task did not finish.
    Internal,
}

impl Error {
    /// The stable machine-readable code.
    pub fn code(&self) -> &'static str {
        if let Some(core) = self.core() {
            return core.code();
        }
        match self {
            Self::UnknownReport { .. } => "report_unknown",
            Self::InvalidReportName { .. } => "report_name_invalid",
            Self::DuplicateReport { .. } => "report_duplicate",
            Self::CacheUnsupported => "cache_unsupported",
            Self::ExportTargetExists => "export_target_exists",
            Self::ExportUnsupported { .. } => "export_unsupported",
            Self::ResultTypeMismatch => "result_type_mismatch",
            Self::NotRegistered => "not_registered",
            Self::Internal => "internal",
            _ => "spec_invalid",
        }
    }

    /// The core error this variant mirrors, which owns its code and message.
    fn core(&self) -> Option<astrolab::Error> {
        use astrolab::Error as Core;
        Some(match self.clone() {
            Self::SpecInvalid { issue } => Core::SpecInvalid { issue },
            Self::LimitExceeded { limit, value } => Core::LimitExceeded { limit, value },
            Self::Timeout => Core::Timeout,
            Self::TooBusy => Core::TooBusy,
            Self::UnknownSource { source } => Core::SourceUnknown { source },
            Self::FieldNotAllowed { field } => Core::FieldNotAllowed { field },
            Self::SecurityNotConfigured => Core::SecurityNotConfigured,
            Self::MoneyMustBeMinorUnits { field } => Core::MoneyMustBeMinorUnits { field },
            Self::ArithmeticOverflow { field } => Core::ArithmeticOverflow { field },
            Self::ResultTooLarge { value } => Core::ResultTooLarge { value },
            Self::ProtocolVersionUnsupported => Core::ProtocolVersionUnsupported,
            Self::AnalysisUnsupported => Core::AnalysisUnsupported,
            Self::NumericFieldRequired { field } => Core::NumericFieldRequired { field },
            Self::FirstSeenUnavailable => Core::FirstSeenUnavailable,
            Self::EngineUnavailable => Core::EngineUnavailable,
            Self::PathRefused { source, reason } => Core::PathRefused { source, reason },
            Self::CompactionLocked => Core::CompactionLocked,
            Self::ManifestCorrupt { reason } => Core::ManifestCorrupt { reason },
            Self::Io { source, kind } => Core::IoError { source, kind },
            _ => return None,
        })
    }
}

impl From<astrolab::Error> for Error {
    fn from(error: astrolab::Error) -> Self {
        use astrolab::Error as Core;
        match error {
            Core::SpecInvalid { issue } => Self::SpecInvalid { issue },
            Core::LimitExceeded { limit, value } => Self::LimitExceeded { limit, value },
            Core::Timeout => Self::Timeout,
            Core::TooBusy => Self::TooBusy,
            Core::SourceUnknown { source } => Self::UnknownSource { source },
            Core::FieldNotAllowed { field } => Self::FieldNotAllowed { field },
            Core::SecurityNotConfigured => Self::SecurityNotConfigured,
            Core::MoneyMustBeMinorUnits { field } => Self::MoneyMustBeMinorUnits { field },
            Core::ArithmeticOverflow { field } => Self::ArithmeticOverflow { field },
            Core::ResultTooLarge { value } => Self::ResultTooLarge { value },
            Core::ProtocolVersionUnsupported => Self::ProtocolVersionUnsupported,
            Core::AnalysisUnsupported => Self::AnalysisUnsupported,
            Core::NumericFieldRequired { field } => Self::NumericFieldRequired { field },
            Core::FirstSeenUnavailable => Self::FirstSeenUnavailable,
            Core::EngineUnavailable => Self::EngineUnavailable,
            Core::PathRefused { source, reason } => Self::PathRefused { source, reason },
            Core::CompactionLocked => Self::CompactionLocked,
            Core::ManifestCorrupt { reason } => Self::ManifestCorrupt { reason },
            Core::IoError { source, kind } => Self::Io { source, kind },
        }
    }
}

impl From<ExportError> for Error {
    fn from(error: ExportError) -> Self {
        match error {
            ExportError::Core(error) => error.into(),
            ExportError::TargetExists => Self::ExportTargetExists,
            ExportError::Unsupported(what) => Self::ExportUnsupported { what },
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(core) = self.core() {
            return core.fmt(f);
        }
        match self {
            Self::MissingTimeWindow => {
                f.write_str("query has no time window: call between() or a last_*() method")
            }
            Self::Incomplete { missing } => write!(f, "query needs {missing}()"),
            Self::NotApplicable { method } => {
                write!(f, "{method}() does not apply to this kind of query")
            }
            Self::InvalidDuration => {
                f.write_str("duration must be whole seconds, without months or years")
            }
            Self::InvalidValue => f.write_str("comparison value cannot be expressed in a query"),
            Self::UnknownReport { name } => {
                write!(f, "report {} is not registered", name.as_str())
            }
            Self::InvalidReportName { name, report } => write!(
                f,
                "{} is not a valid report name (report {report})",
                name.as_str()
            ),
            Self::DuplicateReport {
                name,
                first,
                second,
            } => write!(
                f,
                "report name {} is used by both {first} and {second}",
                name.as_str()
            ),
            Self::CacheUnsupported => f.write_str("caching is not supported yet: remove cached()"),
            Self::ExportTargetExists => ExportError::TargetExists.fmt(f),
            Self::ExportUnsupported { what } => ExportError::Unsupported(*what).fmt(f),
            Self::ResultTypeMismatch => f.write_str("result rows do not match the requested type"),
            Self::NotRegistered => f.write_str("AstrolabServiceProvider is not registered"),
            _ => f.write_str("query task did not finish"),
        }
    }
}

impl std::error::Error for Error {}
