//! Safe error codes and messages containing only checked names and closed classifications.
use crate::{compact::manifest::ManifestError, spec::Ident};
use serde::{Serialize, Serializer};
use std::fmt;

/// A closed validation reason, independent of the stable top-level machine code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub enum SpecIssue {
    /// Validation failed: `shape_invalid`.
    #[serde(rename = "shape_invalid")]
    Shape,
    /// Validation failed: `identifier_invalid`.
    #[serde(rename = "identifier_invalid")]
    Identifier,
    /// Validation failed: `time_range_invalid`.
    #[serde(rename = "time_range_invalid")]
    TimeRange,
    /// Validation failed: `timezone_invalid`.
    #[serde(rename = "timezone_invalid")]
    Timezone,
    /// Validation failed: `order_key_invalid`.
    #[serde(rename = "order_key_invalid")]
    OrderKey,
    /// Validation failed: `measure_name_duplicate`.
    #[serde(rename = "measure_name_duplicate")]
    MeasureNameDuplicate,
    /// Validation failed: `dimension_name_duplicate`.
    #[serde(rename = "dimension_name_duplicate")]
    DimensionNameDuplicate,
    /// Validation failed: `output_name_collision`.
    #[serde(rename = "output_name_collision")]
    OutputNameCollision,
    /// Validation failed: `filter_depth_exceeded`.
    #[serde(rename = "filter_depth_exceeded")]
    FilterDepth,
    /// Validation failed: `filter_leaves_exceeded`.
    #[serde(rename = "filter_leaves_exceeded")]
    FilterLeaves,
    /// Validation failed: `filter_width_invalid`.
    #[serde(rename = "filter_width_invalid")]
    FilterWidth,
    /// Validation failed: `retention_offsets_duplicate`.
    #[serde(rename = "retention_offsets_duplicate")]
    RetentionOffsetsDuplicate,
    /// Validation failed: `source_query_mismatch`.
    #[serde(rename = "source_query_mismatch")]
    SourceQueryMismatch,
    /// Validation failed: `configuration_invalid`.
    #[serde(rename = "configuration_invalid")]
    Configuration,
    /// Validation failed: `result_value_invalid`.
    #[serde(rename = "result_value_invalid")]
    ResultValue,
    /// Validation failed: `json_syntax`.
    #[serde(rename = "json_syntax")]
    JsonSyntax,
    /// Validation failed: `json_invalid_utf8`.
    #[serde(rename = "json_invalid_utf8")]
    JsonInvalidUtf8,
    /// Validation failed: `json_byte_order_mark`.
    #[serde(rename = "json_byte_order_mark")]
    JsonByteOrderMark,
    /// Validation failed: `json_trailing_content`.
    #[serde(rename = "json_trailing_content")]
    JsonTrailingContent,
    /// Validation failed: `json_comment`.
    #[serde(rename = "json_comment")]
    JsonComment,
    /// Validation failed: `json_trailing_comma`.
    #[serde(rename = "json_trailing_comma")]
    JsonTrailingComma,
    /// Validation failed: `json_duplicate_key`.
    #[serde(rename = "json_duplicate_key")]
    JsonDuplicateKey,
    /// Validation failed: `json_integer_float`.
    #[serde(rename = "json_integer_float")]
    JsonIntegerFloat,
    /// Validation failed: `json_non_finite_number`.
    #[serde(rename = "json_non_finite_number")]
    JsonNonFinite,
    /// Validation failed: `json_non_json_literal`.
    #[serde(rename = "json_non_json_literal")]
    JsonNonJsonLiteral,
    /// Validation failed: `json_lone_surrogate`.
    #[serde(rename = "json_lone_surrogate")]
    JsonLoneSurrogate,
    /// Validation failed: `json_integer_out_of_i64`.
    #[serde(rename = "json_integer_out_of_i64")]
    JsonIntegerRange,
    /// Validation failed: `json_integer_beyond_2_53`.
    #[serde(rename = "json_integer_beyond_2_53")]
    JsonIntegerPrecision,
    /// Validation failed: `json_number_syntax`.
    #[serde(rename = "json_number_syntax")]
    JsonNumberSyntax,
    /// Validation failed: `json_nesting_exceeded`.
    #[serde(rename = "json_nesting_exceeded")]
    JsonNesting,
    /// Validation failed: `json_wrong_type`: a member of the wrong JSON type where serde is more
    /// lenient than the schema (a positional array for an object, an integer enum tag).
    #[serde(rename = "json_wrong_type")]
    JsonWrongType,
    /// Validation failed: `identifier_empty_segment`.
    #[serde(rename = "identifier_empty_segment")]
    IdentifierEmptySegment,
    /// Validation failed: `reserved_column_collision`.
    #[serde(rename = "reserved_column_collision")]
    ReservedColumn,
    /// Validation failed: `time_bucket_not_applicable`.
    #[serde(rename = "time_bucket_not_applicable")]
    TimeBucketNotApplicable,
    /// Validation failed: `predicate_operand_type`.
    #[serde(rename = "predicate_operand_type")]
    PredicateOperandType,
    /// Validation failed: `predicate_range_type_mismatch`.
    #[serde(rename = "predicate_range_type_mismatch")]
    PredicateRangeType,
    /// Validation failed: `predicate_range_reversed`.
    #[serde(rename = "predicate_range_reversed")]
    PredicateRangeReversed,
    /// Validation failed: `predicate_set_mixed_types`.
    #[serde(rename = "predicate_set_mixed_types")]
    PredicateSetMixedTypes,
    /// Validation failed: `sliding_measure_unsupported`.
    #[serde(rename = "sliding_measure_unsupported")]
    SlidingMeasureUnsupported,
    /// Validation failed: `time_window_ambiguous` (both `from`/`to` and `last`).
    #[serde(rename = "time_window_ambiguous")]
    TimeWindowAmbiguous,
    /// Validation failed: `time_window_incomplete` (neither a full `from`/`to` pair nor `last`).
    #[serde(rename = "time_window_incomplete")]
    TimeWindowIncomplete,
}

impl SpecIssue {
    /// Every issue, so the closed code table can be checked exhaustively.
    pub const ALL: &'static [SpecIssue] = &[
        Self::Shape,
        Self::Identifier,
        Self::TimeRange,
        Self::Timezone,
        Self::OrderKey,
        Self::MeasureNameDuplicate,
        Self::DimensionNameDuplicate,
        Self::OutputNameCollision,
        Self::FilterDepth,
        Self::FilterLeaves,
        Self::FilterWidth,
        Self::RetentionOffsetsDuplicate,
        Self::SourceQueryMismatch,
        Self::Configuration,
        Self::ResultValue,
        Self::JsonSyntax,
        Self::JsonInvalidUtf8,
        Self::JsonByteOrderMark,
        Self::JsonTrailingContent,
        Self::JsonComment,
        Self::JsonTrailingComma,
        Self::JsonDuplicateKey,
        Self::JsonIntegerFloat,
        Self::JsonNonFinite,
        Self::JsonNonJsonLiteral,
        Self::JsonLoneSurrogate,
        Self::JsonIntegerRange,
        Self::JsonIntegerPrecision,
        Self::JsonNumberSyntax,
        Self::JsonNesting,
        Self::JsonWrongType,
        Self::IdentifierEmptySegment,
        Self::ReservedColumn,
        Self::TimeBucketNotApplicable,
        Self::PredicateOperandType,
        Self::PredicateRangeType,
        Self::PredicateRangeReversed,
        Self::PredicateSetMixedTypes,
        Self::SlidingMeasureUnsupported,
        Self::TimeWindowAmbiguous,
        Self::TimeWindowIncomplete,
    ];
    /// The stable machine-readable reason code, identical to the serialized form.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Shape => "shape_invalid",
            Self::Identifier => "identifier_invalid",
            Self::TimeRange => "time_range_invalid",
            Self::Timezone => "timezone_invalid",
            Self::OrderKey => "order_key_invalid",
            Self::MeasureNameDuplicate => "measure_name_duplicate",
            Self::DimensionNameDuplicate => "dimension_name_duplicate",
            Self::OutputNameCollision => "output_name_collision",
            Self::FilterDepth => "filter_depth_exceeded",
            Self::FilterLeaves => "filter_leaves_exceeded",
            Self::FilterWidth => "filter_width_invalid",
            Self::RetentionOffsetsDuplicate => "retention_offsets_duplicate",
            Self::SourceQueryMismatch => "source_query_mismatch",
            Self::Configuration => "configuration_invalid",
            Self::ResultValue => "result_value_invalid",
            Self::JsonSyntax => "json_syntax",
            Self::JsonInvalidUtf8 => "json_invalid_utf8",
            Self::JsonByteOrderMark => "json_byte_order_mark",
            Self::JsonTrailingContent => "json_trailing_content",
            Self::JsonComment => "json_comment",
            Self::JsonTrailingComma => "json_trailing_comma",
            Self::JsonDuplicateKey => "json_duplicate_key",
            Self::JsonIntegerFloat => "json_integer_float",
            Self::JsonNonFinite => "json_non_finite_number",
            Self::JsonNonJsonLiteral => "json_non_json_literal",
            Self::JsonLoneSurrogate => "json_lone_surrogate",
            Self::JsonIntegerRange => "json_integer_out_of_i64",
            Self::JsonIntegerPrecision => "json_integer_beyond_2_53",
            Self::JsonNumberSyntax => "json_number_syntax",
            Self::JsonNesting => "json_nesting_exceeded",
            Self::JsonWrongType => "json_wrong_type",
            Self::IdentifierEmptySegment => "identifier_empty_segment",
            Self::ReservedColumn => "reserved_column_collision",
            Self::TimeBucketNotApplicable => "time_bucket_not_applicable",
            Self::PredicateOperandType => "predicate_operand_type",
            Self::PredicateRangeType => "predicate_range_type_mismatch",
            Self::PredicateRangeReversed => "predicate_range_reversed",
            Self::PredicateSetMixedTypes => "predicate_set_mixed_types",
            Self::SlidingMeasureUnsupported => "sliding_measure_unsupported",
            Self::TimeWindowAmbiguous => "time_window_ambiguous",
            Self::TimeWindowIncomplete => "time_window_incomplete",
        }
    }
    /// Looks a reason up by its stable code.
    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|issue| issue.as_str() == code)
    }
}

/// A configured resource limit; arbitrary text cannot enter a limit error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum LimitName {
    /// Maximum individual input record size.
    MaxRecordBytes,
    /// Maximum accumulated aggregation state.
    MaxDistinctStates,
    /// Maximum date partitions opened by a plan.
    MaxPartitionsScanned,
    /// The `timeout_ms` limit.
    TimeoutMs,
    /// The `max_memory_mb` limit.
    MaxMemoryMb,
    /// The `max_rows_scanned` limit.
    MaxRowsScanned,
    /// The `max_result_rows` limit.
    MaxResultRows,
    /// The `max_group_cardinality` limit.
    MaxGroupCardinality,
    /// The `max_concurrent_queries` limit.
    MaxConcurrentQueries,
    /// The `max_spec_bytes` limit.
    MaxSpecBytes,
    /// The `max_response_bytes` limit.
    MaxResponseBytes,
}
impl LimitName {
    fn as_str(self) -> &'static str {
        match self {
            Self::MaxRecordBytes => "max_record_bytes",
            Self::MaxDistinctStates => "max_distinct_states",
            Self::MaxPartitionsScanned => "max_partitions_scanned",
            Self::TimeoutMs => "timeout_ms",
            Self::MaxMemoryMb => "max_memory_mb",
            Self::MaxRowsScanned => "max_rows_scanned",
            Self::MaxResultRows => "max_result_rows",
            Self::MaxGroupCardinality => "max_group_cardinality",
            Self::MaxConcurrentQueries => "max_concurrent_queries",
            Self::MaxSpecBytes => "max_spec_bytes",
            Self::MaxResponseBytes => "max_response_bytes",
        }
    }
}

/// Why a stored compaction manifest cannot be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ManifestIssue {
    /// It does not parse or validate.
    Corrupt,
    /// It was written in a format this build does not know.
    VersionUnsupported,
    /// It exceeds the size ceiling.
    TooLarge,
}

/// Short, closed IO classifications. No path or OS error can be stored here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum IoKind {
    /// A source was absent.
    NotFound,
    /// Access was denied.
    PermissionDenied,
    /// An operation was interrupted.
    Interrupted,
    /// Input was invalid.
    InvalidData,
    /// Other IO failure, without the original OS message.
    Other,
}
impl From<std::io::ErrorKind> for IoKind {
    fn from(value: std::io::ErrorKind) -> Self {
        match value {
            std::io::ErrorKind::NotFound => Self::NotFound,
            std::io::ErrorKind::PermissionDenied => Self::PermissionDenied,
            std::io::ErrorKind::Interrupted => Self::Interrupted,
            std::io::ErrorKind::InvalidData => Self::InvalidData,
            _ => Self::Other,
        }
    }
}

/// A file name made safe to print: every byte outside `[A-Za-z0-9._-]` (so `/`, control
/// characters, spaces and non-ASCII) is replaced by `?`, and it is cut to 64 characters.
///
/// Used for printable diagnostic labels. This prevents separators and control characters,
/// but does not conceal secrets made of allowlisted characters. Discovered names must not
/// be carried in caller-facing errors, even through this type.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct SafeName(String);
impl SafeName {
    /// Longest rendered name, in characters.
    pub const MAX_LEN: usize = 64;
    /// Sanitises raw bytes (a file name need not be UTF-8) into a printable, separator-free label.
    pub fn from_bytes(raw: &[u8]) -> Self {
        let mut out = String::with_capacity(raw.len().min(Self::MAX_LEN));
        for &b in raw.iter().take(Self::MAX_LEN) {
            out.push(
                if b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-') {
                    char::from(b)
                } else {
                    '?'
                },
            );
        }
        Self(out)
    }
    /// The sanitised label.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Why a file inside a configured source directory was refused. A closed set: no path, no OS text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum PathRefusal {
    /// The requested name is not a single plain file name: empty, `.`/`..`, a separator, a NUL,
    /// or too long. This is the traversal case.
    NameInvalid,
    /// The name does not match the source's configured glob.
    NotMatched,
    /// The entry is a symbolic link. Symlinks are refused outright, including ones that point
    /// back inside the directory, so behaviour is identical with and without `openat2`.
    Symlink,
    /// Resolution would leave the configured base directory.
    OutsideBase,
    /// The entry is not a regular file (a FIFO, socket, device or directory).
    NotRegularFile,
    /// The object that was opened is not the one that was checked: it was replaced in between.
    IdentityChanged,
    /// This platform has no implementation of the containment check, so nothing is opened.
    PlatformUnsupported,
}
impl PathRefusal {
    fn describe(self) -> &'static str {
        match self {
            Self::NameInvalid => "not a plain file name",
            Self::NotMatched => "does not match the source glob",
            Self::Symlink => "is a symbolic link",
            Self::OutsideBase => "resolves outside the configured base directory",
            Self::NotRegularFile => "is not a regular file",
            Self::IdentityChanged => "changed between check and open",
            Self::PlatformUnsupported => "cannot be contained on this platform",
        }
    }
}

/// A safe failure. Payloads are checked identifiers, numbers, or closed enums;
/// paths, credentials, raw row data, and OS error objects are structurally excluded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// A malformed query or invalid cross-field relationship.
    SpecInvalid {
        /// Closed validation reason.
        issue: SpecIssue,
    },
    /// A configured resource budget was exceeded.
    LimitExceeded {
        /// Which budget was exceeded.
        limit: LimitName,
        /// Effective configured ceiling.
        value: u64,
    },
    /// The query timed out.
    Timeout,
    /// All query slots are occupied.
    TooBusy,
    /// The requested source is not configured.
    SourceUnknown {
        /// Checked source name.
        source: Ident,
    },
    /// The field is absent from an allowlist.
    FieldNotAllowed {
        /// Checked field name.
        field: Ident,
    },
    /// Security presets require an explicit source mapping.
    SecurityNotConfigured,
    /// A declared money field received a non-integer value.
    MoneyMustBeMinorUnits {
        /// Checked field name.
        field: Ident,
    },
    /// Checked money arithmetic overflowed.
    ArithmeticOverflow {
        /// Checked field name.
        field: Ident,
    },
    /// The response cannot fit in the configured byte budget.
    ResultTooLarge {
        /// Effective response-byte ceiling.
        value: u64,
    },
    /// Only daemon protocol version 1 is supported.
    ProtocolVersionUnsupported,
    /// This query requires an analysis mode not implemented in v1.
    AnalysisUnsupported,
    /// A numeric measure encountered a non-numeric source value.
    NumericFieldRequired {
        /// Checked source field.
        field: Ident,
    },
    /// Retention requires a complete first-ever cohort index.
    FirstSeenUnavailable,
    /// The configured engine is unavailable.
    EngineUnavailable,
    /// A file in a configured source directory was refused by path containment. Carries only
    /// the source name and a closed reason; discovered file names belong in the operator log.
    PathRefused {
        /// Checked source name.
        source: Ident,
        /// Closed reason.
        reason: PathRefusal,
    },
    /// Another compaction holds the lock.
    CompactionLocked,
    /// The compaction manifest cannot be used.
    ManifestCorrupt {
        /// Closed reason.
        reason: ManifestIssue,
    },
    /// IO failure with no original OS error or path retained.
    IoError {
        /// Checked source name, never its path.
        source: Ident,
        /// Short closed classification.
        kind: IoKind,
    },
}
impl Error {
    /// Returns the stable machine-readable code; adapters must match this rather than messages.
    pub fn code(&self) -> &'static str {
        match self {
            Self::SpecInvalid { .. } => "spec_invalid",
            Self::LimitExceeded { .. } => "limit_exceeded",
            Self::Timeout => "timeout",
            Self::TooBusy => "too_busy",
            Self::SourceUnknown { .. } => "source_unknown",
            Self::FieldNotAllowed { .. } => "field_not_allowed",
            Self::SecurityNotConfigured => "security_not_configured",
            Self::MoneyMustBeMinorUnits { .. } => "money_must_be_minor_units",
            Self::ArithmeticOverflow { .. } => "arithmetic_overflow",
            Self::ResultTooLarge { .. } => "result_too_large",
            Self::ProtocolVersionUnsupported => "protocol_version_unsupported",
            Self::EngineUnavailable => "engine_unavailable",
            Self::AnalysisUnsupported => "analysis_unsupported",
            Self::NumericFieldRequired { .. } => "numeric_field_required",
            Self::FirstSeenUnavailable => "first_seen_unavailable",
            Self::PathRefused { .. } => "path_refused",
            Self::CompactionLocked => "compaction_locked",
            Self::ManifestCorrupt { .. } => "manifest_corrupt",
            Self::IoError { .. } => "io_error",
        }
    }
    fn details(&self) -> serde_json::Value {
        use serde_json::json;
        match self {
            Self::SpecInvalid { issue } => json!({"reason":issue}),
            Self::LimitExceeded { limit, value } => json!({"limit":limit,"value":value}),
            Self::SourceUnknown { source } => json!({"source":source}),
            Self::FieldNotAllowed { field }
            | Self::MoneyMustBeMinorUnits { field }
            | Self::NumericFieldRequired { field }
            | Self::ArithmeticOverflow { field } => json!({"field":field}),
            Self::SecurityNotConfigured => json!({"config_key":"security.source"}),
            Self::ResultTooLarge { value } => json!({"limit":"max_response_bytes","value":value}),
            Self::ProtocolVersionUnsupported => json!({"supported_versions":[1]}),
            Self::PathRefused { source, reason } => json!({"source":source,"reason":reason}),
            Self::ManifestCorrupt { reason } => json!({"reason":reason}),
            Self::IoError { source, kind } => json!({"source":source,"kind":kind}),
            _ => json!({}),
        }
    }
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SpecInvalid { .. } => f.write_str("query specification is invalid"),
            Self::LimitExceeded { limit, value } => {
                write!(f, "query exceeded {} ({value})", limit.as_str())
            }
            Self::Timeout => f.write_str("query timed out"),
            Self::TooBusy => f.write_str("all query slots are occupied"),
            Self::SourceUnknown { source } => {
                write!(f, "source {} is not configured", source.as_str())
            }
            Self::FieldNotAllowed { field } => write!(f, "field {} is not allowed", field.as_str()),
            Self::SecurityNotConfigured => {
                f.write_str("set security.source to configure security presets")
            }
            Self::MoneyMustBeMinorUnits { field } => write!(
                f,
                "money field {} requires integer minor units",
                field.as_str()
            ),
            Self::ArithmeticOverflow { field } => {
                write!(f, "money arithmetic overflow for field {}", field.as_str())
            }
            Self::ResultTooLarge { value } => {
                write!(f, "result exceeded max_response_bytes ({value})")
            }
            Self::ProtocolVersionUnsupported => {
                f.write_str("unsupported protocol version; supported versions: 1")
            }
            Self::EngineUnavailable => f.write_str("configured engine is unavailable"),
            Self::AnalysisUnsupported => f.write_str("analysis mode is unsupported"),
            Self::FirstSeenUnavailable => f.write_str("complete first-seen index is unavailable"),
            Self::NumericFieldRequired { field } => {
                write!(f, "field {} must be numeric", field.as_str())
            }
            Self::PathRefused { source, reason } => write!(
                f,
                "source {} refused: {}",
                source.as_str(),
                reason.describe()
            ),
            Self::CompactionLocked => f.write_str("another compaction is running"),
            Self::ManifestCorrupt { .. } => f.write_str("compaction manifest cannot be used"),
            Self::IoError { source, .. } => write!(f, "IO failure for source {}", source.as_str()),
        }
    }
}
impl std::error::Error for Error {}
impl From<ManifestError> for Error {
    fn from(error: ManifestError) -> Self {
        // Paths and IO belong to the events store. `Ident::new` cannot refuse this literal.
        let events = |build: &dyn Fn(Ident) -> Self| Ident::new("events").map_or_else(|e| e, build);
        let corrupt = |reason| Self::ManifestCorrupt { reason };
        match error {
            ManifestError::Locked => Self::CompactionLocked,
            ManifestError::Corrupt => corrupt(ManifestIssue::Corrupt),
            ManifestError::VersionUnsupported => corrupt(ManifestIssue::VersionUnsupported),
            ManifestError::TooLarge => corrupt(ManifestIssue::TooLarge),
            ManifestError::Refused(reason) => {
                events(&|source| Self::PathRefused { source, reason })
            }
            ManifestError::Io(kind) => events(&|source| Self::IoError { source, kind }),
            // The compactor offered something that cannot be committed: its data is at fault.
            ManifestError::Invalid | ManifestError::NotLineBoundary => {
                events(&|source| Self::IoError {
                    source,
                    kind: IoKind::InvalidData,
                })
            }
        }
    }
}
impl Serialize for Error {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut object = serializer.serialize_struct("Error", 3)?;
        object.serialize_field("code", self.code())?;
        object.serialize_field("message", &self.to_string())?;
        object.serialize_field("details", &self.details())?;
        object.end()
    }
}
