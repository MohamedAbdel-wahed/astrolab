//! Conversions from Rust values to the spec's closed scalar and duration forms.
use std::time::Duration;

use astrolab::spec::Scalar;
use laravel::time::Span;

use crate::Error;

/// A value a filter or threshold can compare against.
pub trait IntoScalar {
    /// The spec scalar, or [`Error::InvalidValue`] for a number JSON cannot hold.
    fn into_scalar(self) -> Result<Scalar, Error>;
}

macro_rules! scalar {
    ($($type:ty => $make:expr),* $(,)?) => {$(
        impl IntoScalar for $type {
            fn into_scalar(self) -> Result<Scalar, Error> {
                let make: fn($type) -> Scalar = $make;
                Ok(make(self))
            }
        }
    )*};
}

scalar! {
    &str => |v| Scalar::Str(v.to_owned()),
    String => Scalar::Str,
    bool => Scalar::Bool,
    i32 => |v| Scalar::Number(v.into()),
    i64 => |v| Scalar::Number(v.into()),
    u32 => |v| Scalar::Number(v.into()),
    u64 => |v| Scalar::Number(v.into()),
}

impl IntoScalar for f64 {
    fn into_scalar(self) -> Result<Scalar, Error> {
        serde_json::Number::from_f64(self)
            .map(Scalar::Number)
            .ok_or(Error::InvalidValue)
    }
}

/// `None` is the spec's explicit null.
impl<T: IntoScalar> IntoScalar for Option<T> {
    fn into_scalar(self) -> Result<Scalar, Error> {
        self.map_or(Ok(Scalar::Null(())), IntoScalar::into_scalar)
    }
}

/// A fixed-length duration, as `within`, `cached` take it.
pub trait IntoSeconds {
    /// Whole seconds, or [`Error::InvalidDuration`].
    fn into_seconds(self) -> Result<u64, Error>;
}

impl IntoSeconds for Duration {
    fn into_seconds(self) -> Result<u64, Error> {
        if self.subsec_nanos() == 0 {
            Ok(self.as_secs())
        } else {
            Err(Error::InvalidDuration)
        }
    }
}

/// `1.days()` is 86400 seconds and `1.weeks()` seven of them. Months and years have no fixed
/// length and are refused, as is anything finer than a second.
impl IntoSeconds for Span {
    fn into_seconds(self) -> Result<u64, Error> {
        if self.get_years() != 0
            || self.get_months() != 0
            || self.get_milliseconds() != 0
            || self.get_microseconds() != 0
            || self.get_nanoseconds() != 0
        {
            return Err(Error::InvalidDuration);
        }
        [
            (i64::from(self.get_weeks()), 604_800),
            (i64::from(self.get_days()), 86_400),
            (i64::from(self.get_hours()), 3_600),
            (self.get_minutes(), 60),
            (self.get_seconds(), 1),
        ]
        .into_iter()
        .try_fold(0_i64, |total, (count, unit)| {
            total.checked_add(count.checked_mul(unit)?)
        })
        .and_then(|total| u64::try_from(total).ok())
        .ok_or(Error::InvalidDuration)
    }
}
