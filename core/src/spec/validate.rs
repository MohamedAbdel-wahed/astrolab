//! Cross-field and recursive validation, including a pre-parse byte ceiling.
use super::primitives::ISSUE_MARKER;
use super::*;
use crate::error::{Error, LimitName, SpecIssue};
use crate::result::reserved_columns;
use std::collections::HashSet;

/// Maximum size of a spec document, checked on its original bytes.
pub const MAX_SPEC_BYTES: usize = 262_144;

/// Parses a spec. The order is part of the contract:
///
/// 1. raw byte ceiling (oversized bytes never reach any parser),
/// 2. the JSON wire profile of semantics section 14 ([`profile::check`]), so a duplicate key, an
///    integer-valued float, a BOM and the rest fail with a reason naming the construct,
/// 3. serde with `deny_unknown_fields`,
/// 4. semantic validation (sections 1, 12 and 13).
///
/// All diagnostics discard serde's input excerpts and retain only safe classifications.
pub fn from_slice(bytes: &[u8]) -> Result<Spec, Error> {
    if bytes.len() > MAX_SPEC_BYTES {
        return Err(Error::LimitExceeded {
            limit: LimitName::MaxSpecBytes,
            value: MAX_SPEC_BYTES as u64,
        });
    }
    profile::check(bytes).map_err(invalid)?;
    let wire: SpecWire =
        serde_json::from_slice(bytes).map_err(|error| invalid(classify(&error)))?;
    Spec::try_from(wire)
}

/// Recovers a precise reason from a serde error. Only a message that *starts with* this crate's
/// marker is trusted: serde's own messages (`unknown field`, `invalid type`, ...) never do, so
/// input text cannot choose the reason.
fn classify(error: &serde_json::Error) -> SpecIssue {
    error
        .to_string()
        .strip_prefix(ISSUE_MARKER)
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(SpecIssue::from_code)
        .unwrap_or(SpecIssue::Shape)
}
fn invalid(issue: SpecIssue) -> Error {
    Error::SpecInvalid { issue }
}

impl Spec {
    /// Rechecks bounds and semantics, including for values constructed in-process.
    pub fn validate(&self) -> Result<(), Error> {
        let value = serde_json::to_value(self).map_err(|_| invalid(SpecIssue::Shape))?;
        let _: SpecWire =
            serde_json::from_value(value).map_err(|error| invalid(classify(&error)))?;
        self.validate_semantics()
    }
    pub(super) fn validate_semantics(&self) -> Result<(), Error> {
        // A relative window (`last`) has no instants to order until the core resolves it
        // against a clock (`crate::window::resolve`); a resolved window can only be empty, never
        // reversed. An absolute one must satisfy from < to, which the schema cannot express.
        if let TimeWindow::Absolute {
            from: from_text,
            to: to_text,
        } = &self.time.window
        {
            let from = chrono::DateTime::parse_from_rfc3339(from_text)
                .map_err(|_| invalid(SpecIssue::Shape))?;
            let to = chrono::DateTime::parse_from_rfc3339(to_text)
                .map_err(|_| invalid(SpecIssue::Shape))?;
            if from
                .cmp(&to)
                .then_with(|| fraction_tail(from_text).cmp(&fraction_tail(to_text)))
                != std::cmp::Ordering::Less
            {
                return Err(invalid(SpecIssue::TimeRange));
            }
        }
        // chrono-tz embeds IANA data, needs no host filesystem or clock, and shares chrono's instants.
        if self.time.timezone.parse::<chrono_tz::Tz>().is_err() {
            return Err(invalid(SpecIssue::Timezone));
        }
        let events_source = matches!(self.source, Source::Events { .. });
        let kind = self.query.kind();
        // Funnel, retention and threshold carry their own grain (`cohort_bucket`,
        // `window_seconds`); `time.bucket` has no defined effect there, so it is rejected
        // rather than silently ignored (section 12).
        if kind != QueryKind::Aggregate && self.time.bucket != TimeBucket::None {
            return Err(invalid(SpecIssue::TimeBucketNotApplicable));
        }
        match &self.query {
            Query::Aggregate(q) => {
                if q.events.is_some() && !events_source {
                    return Err(invalid(SpecIssue::SourceQueryMismatch));
                }
                columns(
                    kind,
                    q.select.iter(),
                    q.group_by.as_deref().unwrap_or_default(),
                    q.order_by.as_deref().unwrap_or_default(),
                    self.time.bucket,
                    None,
                )?;
                check_optional_filter(q.filter.as_ref())?;
                for measure in &q.select {
                    check_optional_filter(measure.filter())?;
                }
            }
            Query::Funnel(q) => {
                if !events_source {
                    return Err(invalid(SpecIssue::SourceQueryMismatch));
                }
                columns(
                    kind,
                    std::iter::empty(),
                    q.group_by.as_deref().unwrap_or_default(),
                    &[],
                    self.time.bucket,
                    None,
                )?;
                check_optional_filter(q.filter.as_ref())?;
                for step in &q.steps {
                    check_optional_filter(step.filter.as_ref())?;
                }
            }
            Query::Retention(q) => {
                if !events_source {
                    return Err(invalid(SpecIssue::SourceQueryMismatch));
                }
                if q.offsets.iter().collect::<HashSet<_>>().len() != q.offsets.len() {
                    return Err(invalid(SpecIssue::RetentionOffsetsDuplicate));
                }
                check_optional_filter(q.filter.as_ref())?;
            }
            Query::Threshold(q) => {
                if q.events.is_some() && !events_source {
                    return Err(invalid(SpecIssue::SourceQueryMismatch));
                }
                columns(
                    kind,
                    std::iter::once(&q.measure),
                    q.group_by.as_deref().unwrap_or_default(),
                    q.order_by.as_deref().unwrap_or_default(),
                    self.time.bucket,
                    Some(q.window_mode),
                )?;
                // A9: sliding windows are O(1)-memory only for the exactly invertible measures.
                // The schema says the same; Rust re-checks because the in-process path never
                // sees the schema.
                if q.window_mode == ThresholdWindowMode::Sliding
                    && !matches!(q.measure, Measure::Count { .. } | Measure::Sum { .. })
                {
                    return Err(invalid(SpecIssue::SlidingMeasureUnsupported));
                }
                profile::check_number(q.value.as_str(), false).map_err(invalid)?;
                check_optional_filter(q.filter.as_ref())?;
                check_optional_filter(q.measure.filter())?;
            }
        }
        Ok(())
    }
}

impl Measure {
    /// The checked output column name of this measure.
    pub fn alias(&self) -> &Ident {
        match self {
            Self::Count { alias, .. }
            | Self::CountDistinct { alias, .. }
            | Self::Sum { alias, .. }
            | Self::Avg { alias, .. }
            | Self::Min { alias, .. }
            | Self::Max { alias, .. }
            | Self::Quantile { alias, .. } => alias,
        }
    }
    /// An optional predicate local to this measure.
    pub fn filter(&self) -> Option<&Filter> {
        match self {
            Self::Count { filter, .. }
            | Self::CountDistinct { filter, .. }
            | Self::Sum { filter, .. }
            | Self::Avg { filter, .. }
            | Self::Min { filter, .. }
            | Self::Max { filter, .. }
            | Self::Quantile { filter, .. } => filter.as_ref(),
        }
    }
}
fn columns<'a>(
    kind: QueryKind,
    measures: impl Iterator<Item = &'a Measure>,
    dimensions: &'a [Dimension],
    order: &[OrderBy],
    bucket: TimeBucket,
    window_mode: Option<ThresholdWindowMode>,
) -> Result<(), Error> {
    let mut measure_names = HashSet::new();
    for m in measures {
        if !measure_names.insert(m.alias().as_str()) {
            return Err(invalid(SpecIssue::MeasureNameDuplicate));
        }
    }
    let mut dimension_names = HashSet::new();
    for d in dimensions {
        if !dimension_names.insert(d.alias.as_ref().unwrap_or(&d.field).as_str()) {
            return Err(invalid(SpecIssue::DimensionNameDuplicate));
        }
    }
    // Reserved result columns of this query kind (section 12). Comparison is exact and
    // case-sensitive: `Bucket` is an ordinary name, `bucket` is not.
    let reserved: Vec<&str> = reserved_columns(kind, bucket != TimeBucket::None)
        .iter()
        .map(|column| column.name)
        .collect();
    if measure_names
        .iter()
        .chain(dimension_names.iter())
        .any(|name| reserved.contains(name))
    {
        return Err(invalid(SpecIssue::ReservedColumn));
    }
    if !measure_names.is_disjoint(&dimension_names) {
        return Err(invalid(SpecIssue::OutputNameCollision));
    }
    // Allowed `order_by` keys per kind (section 12): the reserved columns of the kind that are
    // meaningful to sort by are allowed, and a sliding threshold has no measure column.
    for entry in order {
        let name = entry.key.as_str();
        let allowed = match (kind, window_mode) {
            (QueryKind::Threshold, Some(ThresholdWindowMode::Sliding)) => {
                dimension_names.contains(name) || matches!(name, "first_breach_at" | "peak")
            }
            (QueryKind::Threshold, _) => {
                measure_names.contains(name)
                    || dimension_names.contains(name)
                    || matches!(name, "window_start" | "window_end")
            }
            _ => {
                measure_names.contains(name)
                    || dimension_names.contains(name)
                    || (name == "bucket" && bucket != TimeBucket::None)
            }
        };
        if !allowed {
            return Err(invalid(SpecIssue::OrderKey));
        }
    }
    Ok(())
}
fn check_optional_filter(filter: Option<&Filter>) -> Result<(), Error> {
    if let Some(filter) = filter {
        filter.validate()?;
    }
    Ok(())
}
impl Filter {
    /// Checks depth, leaf count, and the schema's one-to-eight child bound.
    pub fn validate(&self) -> Result<(), Error> {
        let mut pending = vec![(self, 1)];
        let mut leaf_nodes: Vec<&FilterLeaf> = Vec::new();
        let mut leaves = 0;
        let mut invalid_width = false;
        let mut invalid_depth = false;
        while let Some((node, depth)) = pending.pop() {
            match node {
                Self::Leaf(leaf) => {
                    leaf_nodes.push(leaf);
                    leaves += 1;
                    if leaves > 512 {
                        return Err(invalid(SpecIssue::FilterLeaves));
                    }
                }
                Self::All { all: children } | Self::Any { any: children } => {
                    if children.is_empty() || children.len() > 8 {
                        invalid_width = true;
                    }
                    pending.extend(children.iter().map(|child| (child, depth + 1)));
                }
                Self::Not { not } => pending.push((not, depth + 1)),
            }
            if depth > 4 {
                invalid_depth = true;
            }
        }
        if invalid_depth {
            return Err(invalid(SpecIssue::FilterDepth));
        }
        if invalid_width {
            return Err(invalid(SpecIssue::FilterWidth));
        }
        // Typing is checked after structure so a pathological tree reports its shape first.
        for leaf in leaf_nodes {
            predicate::validate_leaf(leaf)?;
        }
        Ok(())
    }
}

// The schema permits up to nineteen fractional digits. Chrono retains nine;
// compare the remaining digits when its nanosecond instants compare equal.
fn fraction_tail(timestamp: &str) -> [u8; 10] {
    let mut tail = [b'0'; 10];
    if timestamp.as_bytes().get(19) == Some(&b'.') {
        for (out, digit) in tail.iter_mut().zip(
            timestamp.as_bytes()[20..]
                .iter()
                .take_while(|b| b.is_ascii_digit())
                .skip(9),
        ) {
            *out = *digit;
        }
    }
    tail
}
