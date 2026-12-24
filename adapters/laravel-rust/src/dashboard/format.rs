//! Numbers, money and times as people read them.
use astrolab::timestamp::Timestamp;
use chrono::{DateTime, Utc};
use chrono_tz::Tz;

/// `signup_completed` and `daily-revenue` as words.
pub(crate) fn label(name: &str) -> String {
    let words = name.replace(['_', '-', '.'], " ");
    let mut chars = words.trim().chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

/// Commas between the thousands of the whole part of a decimal number.
fn group(decimal: &str) -> String {
    let (sign, unsigned) = match decimal.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", decimal),
    };
    let (whole, fraction) = unsigned
        .split_once('.')
        .map_or((unsigned, None), |(w, f)| (w, Some(f)));
    let mut out = sign.to_owned();
    for (i, digit) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    if let Some(fraction) = fraction {
        out.push('.');
        out.push_str(fraction);
    }
    out
}

pub(crate) fn integer(value: impl std::fmt::Display) -> String {
    group(&value.to_string())
}

/// `value` rounded half away from zero to `places`, as PHP's `number_format` rounds.
fn fixed(value: f64, places: usize) -> String {
    let scale = 10_f64.powi(i32::try_from(places).unwrap_or(0));
    let rounded = (value * scale).round() / scale;
    format!("{rounded:.places$}")
}

pub(crate) fn number(value: f64) -> String {
    let text = fixed(value, if value.abs() >= 100.0 { 1 } else { 3 });
    let text = match text.contains('.') {
        true => text.trim_end_matches('0').trim_end_matches('.'),
        false => &text,
    };
    group(text)
}

/// Whole minor units, never through a float.
pub(crate) fn money(minor: i64, currency: &str, scale: u8) -> String {
    let scale = usize::from(scale);
    let digits = format!("{:0>width$}", minor.unsigned_abs(), width = scale + 1);
    let (whole, fraction) = digits.split_at(digits.len() - scale);
    let sign = if minor < 0 { "-" } else { "" };
    let dot = if scale > 0 { "." } else { "" };
    format!(
        "{} {currency}",
        group(&format!("{sign}{whole}{dot}{fraction}"))
    )
}

/// An average of money is a number of minor units with a fraction; it is shown in whole ones.
pub(crate) fn money_average(minor: f64, currency: &str, scale: u8) -> String {
    // An average of i64 values is within i64; `as` saturates at the ends.
    #[allow(clippy::cast_possible_truncation)]
    let minor = minor.round() as i64;
    money(minor, currency, scale)
}

pub(crate) fn percent(ratio: f64) -> String {
    let text = fixed(ratio * 100.0, 1);
    format!("{}%", text.strip_suffix(".0").unwrap_or(&text))
}

/// The zone a name stands for; a name that no zone has is UTC (the core refuses it in a query).
pub(crate) fn zone(name: &str) -> Tz {
    name.parse().unwrap_or(Tz::UTC)
}

pub(crate) fn instant(at: Timestamp) -> DateTime<Utc> {
    DateTime::from_timestamp_micros(at.micros()).unwrap_or_default()
}

/// An instant in `zone`, written by a `strftime` pattern.
pub(crate) fn time(at: Timestamp, zone: Tz, pattern: &str) -> String {
    instant(at).with_timezone(&zone).format(pattern).to_string()
}

/// `5 minutes ago`.
pub(crate) fn ago(at: Timestamp, now_micros: i64) -> String {
    let seconds = (now_micros - at.micros()) / 1_000_000;
    let (ahead, seconds) = (seconds < 0, seconds.unsigned_abs());
    let (count, unit) = match seconds {
        0..60 => (seconds.max(1), "second"),
        60..3_600 => (seconds / 60, "minute"),
        3_600..86_400 => (seconds / 3_600, "hour"),
        86_400..604_800 => (seconds / 86_400, "day"),
        604_800..2_629_800 => (seconds / 604_800, "week"),
        2_629_800..31_557_600 => (seconds / 2_629_800, "month"),
        _ => (seconds / 31_557_600, "year"),
    };
    let plural = if count == 1 { "" } else { "s" };
    let tense = if ahead { "from now" } else { "ago" };
    format!("{count} {unit}{plural} {tense}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_numbers_as_people_read_them() {
        assert_eq!(money(-4_507_500, "EGP", 2), "-45,075.00 EGP");
        assert_eq!(money(1500, "JPY", 0), "1,500 JPY");
        assert_eq!(money(i64::MAX, "EGP", 2), "92,233,720,368,547,758.07 EGP");
        assert_eq!(money(i64::MIN, "EGP", 2), "-92,233,720,368,547,758.08 EGP");
        assert_eq!(money(5, "EGP", 2), "0.05 EGP");
        assert_eq!(money(-5, "KWD", 3), "-0.005 KWD");
        assert_eq!(money_average(100.5, "EGP", 2), "1.01 EGP");
        assert_eq!(number(0.5), "0.5");
        assert_eq!(number(1200.0), "1,200");
        assert_eq!(number(-1234.56), "-1,234.6");
        assert_eq!(integer(100), "100");
        assert_eq!(integer(-1_234_567), "-1,234,567");
        assert_eq!(percent(0.3333), "33.3%");
        assert_eq!(percent(1.0), "100%");
        assert_eq!(label("signup_completed"), "Signup completed");
        assert_eq!(label("daily-revenue"), "Daily revenue");
        assert_eq!(label(""), "");
    }

    #[test]
    fn says_how_long_ago() {
        let at = Timestamp::parse("2026-12-04T10:00:00Z").unwrap();
        let after = |seconds: i64| ago(at, at.micros() + seconds * 1_000_000);
        assert_eq!(after(0), "1 second ago");
        assert_eq!(after(59), "59 seconds ago");
        assert_eq!(after(60), "1 minute ago");
        assert_eq!(after(7_200), "2 hours ago");
        assert_eq!(after(86_400 * 8), "1 week ago");
        assert_eq!(after(86_400 * 800), "2 years ago");
        assert_eq!(after(-120), "2 minutes from now");
    }
}
