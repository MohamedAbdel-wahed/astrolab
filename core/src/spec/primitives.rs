use crate::error::SpecIssue;
use serde::{Deserialize, Deserializer, Serialize};

/// Prefix of a deserialization error message that carries a closed [`SpecIssue`] code.
/// serde errors are strings, so a precise reason crosses serde as `astrolab:<code>`; only this
/// crate can produce a message starting with it, and `from_slice` maps it back to the issue.
pub(crate) const ISSUE_MARKER: &str = "astrolab:";

/// Builds a serde error that carries `issue` through a `Deserialize` implementation.
pub(crate) fn de_issue<E: serde::de::Error>(issue: SpecIssue) -> E {
    E::custom(format!("{ISSUE_MARKER}{}", issue.as_str()))
}

/// An ASCII-only identifier by design: `[A-Za-z_][A-Za-z0-9_.]{0,63}`, with **no empty dotted
/// segment** (`a..b` and `a.` are rejected: the schema regex admits them, Rust does not, per
/// semantics section 12). Matching is case-sensitive and never normalised: `A` and `a` are two
/// different names. Its private representation prevents construction of unchecked names.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(deny_unknown_fields, transparent)]
pub struct Ident(String);

impl Ident {
    /// Checks a name without accepting Unicode letters or trailing newlines.
    pub fn new(value: impl Into<String>) -> Result<Self, crate::Error> {
        let value = value.into();
        if value.is_empty()
            || value.len() > 64
            || !value.as_bytes()[0].is_ascii_alphabetic() && value.as_bytes()[0] != b'_'
            || !value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'.')
        {
            return Err(crate::Error::SpecInvalid {
                issue: SpecIssue::Identifier,
            });
        }
        // `a..b` and `a.` pass the schema regex but name an empty path segment.
        if value.split('.').any(str::is_empty) {
            return Err(crate::Error::SpecInvalid {
                issue: SpecIssue::IdentifierEmptySegment,
            });
        }
        Ok(Self(value))
    }
    /// Returns the checked name.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
impl<'de> Deserialize<'de> for Ident {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Self::new(String::deserialize(d)?).map_err(|error| match error {
            crate::Error::SpecInvalid { issue } => de_issue(issue),
            _ => de_issue(SpecIssue::Identifier),
        })
    }
}

/// The four value types a comparison scalar can have. `1`, `"1"` and `true` are three different
/// values and never compare equal (semantics section 13: no cross-type coercion, ever).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScalarType {
    /// Text, compared bytewise over UTF-8.
    String,
    /// A finite JSON number; integers and floats share one numeric domain.
    Number,
    /// A boolean.
    Bool,
    /// Explicit JSON null.
    Null,
}

/// A comparison scalar; text is bounded to 512 Unicode code points.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum Scalar {
    /// Bounded text.
    Str(#[serde(deserialize_with = "text")] String),
    /// A JSON number, retaining integer precision.
    Number(serde_json::Number),
    /// A boolean.
    Bool(bool),
    /// Explicit JSON null, distinct from a missing field.
    Null(()),
}
fn text<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let s = String::deserialize(d)?;
    if s.chars().count() > 512 {
        return Err(serde::de::Error::custom(
            "scalar text exceeds 512 characters",
        ));
    }
    Ok(s)
}

impl Scalar {
    /// The scalar's type, the unit of every operator type-domain check.
    pub fn scalar_type(&self) -> ScalarType {
        match self {
            Self::Str(_) => ScalarType::String,
            Self::Number(_) => ScalarType::Number,
            Self::Bool(_) => ScalarType::Bool,
            Self::Null(()) => ScalarType::Null,
        }
    }
    /// Value equality within one type, used to deduplicate `in`/`not_in` lists. Strings compare
    /// bytewise; numbers compare by value (`1` equals `1.0`); different types are never equal.
    pub fn same_value(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Str(a), Self::Str(b)) => a == b,
            (Self::Number(a), Self::Number(b)) => a.as_f64() == b.as_f64(),
            (Self::Bool(a), Self::Bool(b)) => a == b,
            (Self::Null(()), Self::Null(())) => true,
            _ => false,
        }
    }
}
