//! Predicate typing and comparison rules of `spec/v1/semantics.md` section 13.
//!
//! # What is validated here (specification time)
//!
//! | Operator | Operand must be |
//! | --- | --- |
//! | `contains`, `starts_with`, `ends_with` | a string |
//! | `lt`, `lte`, `gt`, `gte` | a number or a string |
//! | `between` | two operands of the same ordered type (number or string), `low <= high` |
//! | `eq`, `ne`, `in`, `not_in` | any scalar; `in`/`not_in` values all the same type |
//! | `is_null`, `is_not_null` | no operand (enforced by the closed leaf shape) |
//!
//! Mismatches are **rejected, never coerced** (`predicate_operand_type`,
//! `predicate_range_type_mismatch`, `predicate_range_reversed`, `predicate_set_mixed_types`).
//! A `null` operand is therefore only expressible with `eq`, `ne`, `in` and `not_in`: every
//! ordering and string operator needs a number or string, so [`ScalarType::Null`] is rejected for
//! them. Duplicate `in`/`not_in` values are removed at deserialization with no semantic effect.
//!
//! # The null rule (execution time, NOT implemented here)
//!
//! Nulls are **two-valued, not SQL three-valued**. Every leaf evaluates to exactly `true` or
//! `false`; a comparison involving a null *field value* is `false`, including `ne`;
//! `is_null`/`is_not_null` are the only null tests; `not` is ordinary boolean negation. So
//! `not_in` on a null field is `true`, and `eq` with a `null` operand never matches (use
//! `is_null`). At runtime a value whose type differs from the operand's type does not match, and
//! the number of such rows per filtered field is reported in `meta.warnings`. Strings compare
//! bytewise over UTF-8, case-sensitive, with no normalisation or collation.
//!
//! TODO(phase 2c, query execution): implement the evaluation rules above and the per-field
//! type-mismatch warning count. Nothing in this module evaluates a predicate; the null and
//! mismatch rules are specified here so that validation and execution cannot drift apart.
use super::profile;
use super::{FilterLeaf, Scalar, ScalarType};
use crate::error::{Error, SpecIssue};

fn invalid(issue: SpecIssue) -> Error {
    Error::SpecInvalid { issue }
}

/// Checks one leaf's operand types. Structural shape was already enforced by deserialization.
pub(super) fn validate_leaf(leaf: &FilterLeaf) -> Result<(), Error> {
    match leaf {
        FilterLeaf::Eq { value, .. } | FilterLeaf::Ne { value, .. } => number_ok(value),
        FilterLeaf::Lt { value, .. }
        | FilterLeaf::Lte { value, .. }
        | FilterLeaf::Gt { value, .. }
        | FilterLeaf::Gte { value, .. } => {
            number_ok(value)?;
            ordered(value)
        }
        FilterLeaf::Contains { value, .. }
        | FilterLeaf::StartsWith { value, .. }
        | FilterLeaf::EndsWith { value, .. } => {
            if value.scalar_type() == ScalarType::String {
                Ok(())
            } else {
                Err(invalid(SpecIssue::PredicateOperandType))
            }
        }
        FilterLeaf::In { values, .. } | FilterLeaf::NotIn { values, .. } => {
            for value in values {
                number_ok(value)?;
            }
            let first = values.first().map(Scalar::scalar_type);
            if values.iter().any(|v| Some(v.scalar_type()) != first) {
                return Err(invalid(SpecIssue::PredicateSetMixedTypes));
            }
            Ok(())
        }
        FilterLeaf::Between { low, high, .. } => {
            number_ok(low)?;
            number_ok(high)?;
            ordered(low)?;
            ordered(high)?;
            if low.scalar_type() != high.scalar_type() {
                return Err(invalid(SpecIssue::PredicateRangeType));
            }
            let reversed = match (low, high) {
                (Scalar::Str(a), Scalar::Str(b)) => a.as_bytes() > b.as_bytes(),
                (Scalar::Number(a), Scalar::Number(b)) => match (a.as_f64(), b.as_f64()) {
                    (Some(a), Some(b)) => a > b,
                    _ => return Err(invalid(SpecIssue::PredicateOperandType)),
                },
                _ => return Err(invalid(SpecIssue::PredicateOperandType)),
            };
            if reversed {
                return Err(invalid(SpecIssue::PredicateRangeReversed));
            }
            Ok(())
        }
        FilterLeaf::IsNull { .. } | FilterLeaf::IsNotNull { .. } => Ok(()),
    }
}

/// An ordered comparison needs a number or a string; booleans and null have no order.
fn ordered(value: &Scalar) -> Result<(), Error> {
    match value.scalar_type() {
        ScalarType::Number | ScalarType::String => Ok(()),
        ScalarType::Bool | ScalarType::Null => Err(invalid(SpecIssue::PredicateOperandType)),
    }
}

/// Applies the wire profile's numeric rules to a number held in-process, so a `Spec` built
/// without going through `from_slice` cannot smuggle in a value the profile forbids.
fn number_ok(value: &Scalar) -> Result<(), Error> {
    if let Scalar::Number(n) = value {
        profile::check_number(n.as_str(), false).map_err(invalid)?;
    }
    Ok(())
}
