//! The JSON wire profile of `spec/v1/semantics.md` section 14, enforced on raw bytes.
//!
//! "Valid JSON" is not one language: `check-jsonschema`, `serde_json`, Go's `encoding/json` and
//! PHP's `json_decode` disagree on duplicate keys, integer-valued floats, huge integers and more.
//! This module is a small strict scanner that runs **before** serde, so the failure is a
//! `spec_invalid` whose reason names the offending construct instead of a serde message. It
//! never retains or echoes input text: every failure is a closed [`SpecIssue`].
//!
//! The scanner is deliberately *stricter* than JSON Schema (Constitution Principle II is
//! one-way): everything it rejects is either not JSON or something the schema would accept but
//! other runtimes would read differently.
use crate::error::SpecIssue;
use std::collections::HashSet;

/// Deepest object/array nesting accepted. A valid spec needs well under 20 levels.
const MAX_DEPTH: usize = 64;
/// Largest magnitude of an integer token in a spec: 2^53, the edge of exact `float64` integers.
pub const MAX_SAFE_INTEGER: i128 = 1 << 53;

/// Object members whose schema type is `integer`. A number written with a fraction or an
/// exponent here (`1.0`, `1e0`) is rejected even though JSON Schema counts it as an integer.
const INTEGER_KEYS: &[&str] = &[
    "timeout_ms",
    "max_memory_mb",
    "max_rows_scanned",
    "max_result_rows",
    "max_group_cardinality",
    "max_distinct_states",
    "max_partitions_scanned",
    "ttl_seconds",
    "limit",
    "offset",
    "within_seconds",
    "window_seconds",
    // `time.last` units
    "minutes",
    "hours",
    "days",
    "weeks",
    "months",
];
/// Arrays whose every element is an `integer` (`retention.offsets`).
const INTEGER_ARRAY_KEYS: &[&str] = &["offsets"];
/// Members whose schema type is `object`. serde's derived struct deserializer **also accepts a
/// positional JSON array** (`"time": ["2026-11-04T00:00:00Z", ...]`), which the schema rejects;
/// found by the differential test. Requiring `{` here closes that gap in one place.
const OBJECT_KEYS: &[&str] = &[
    "source", "time", "query", "limits", "output", "cache", "filter", "measure", "not", "last",
];
/// Members whose schema type is an array of objects (same positional-array hazard per element).
const OBJECT_ARRAY_KEYS: &[&str] = &["select", "group_by", "order_by", "steps", "all", "any"];
/// Members whose schema type is an array of scalars.
const ARRAY_KEYS: &[&str] = &["events", "values"];
/// Members whose schema type is `string`, including every enum tag and enum-valued field. serde
/// resolves an enum tag by *variant index* when given an integer, so `"fn": 0` selects `count`;
/// the schema rejects it. Found by the differential test.
const STRING_KEYS: &[&str] = &[
    "spec_version",
    "report",
    "kind",
    "name",
    "table",
    "field",
    "from",
    "to",
    "bucket",
    "timezone",
    "week_start",
    "as",
    "fn",
    "key",
    "dir",
    "nulls",
    "event",
    "identity",
    "mode",
    "cohort_event",
    "return_event",
    "cohort_bucket",
    "offset_unit",
    "window_mode",
    "op",
    "format",
    "filename",
    "compression",
];
/// Members whose schema type is `boolean`.
const BOOL_KEYS: &[&str] = &["overwrite", "refresh"];

/// Checks `bytes` against the wire profile. `bytes` must already be within the size ceiling.
pub fn check(bytes: &[u8]) -> Result<(), SpecIssue> {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return Err(SpecIssue::JsonByteOrderMark);
    }
    if std::str::from_utf8(bytes).is_err() {
        return Err(SpecIssue::JsonInvalidUtf8);
    }
    let mut scanner = Scanner { bytes, at: 0 };
    scanner.skip_ws()?;
    scanner.value(0, Position::Object)?;
    scanner.skip_ws()?;
    if scanner.at != bytes.len() {
        return Err(SpecIssue::JsonTrailingContent);
    }
    Ok(())
}

/// Checks one number written as JSON text against the profile's numeric rules: integers must lie
/// within i64 and within +-2^53, floats must be finite, and an integer position forbids a
/// fraction or exponent. `text` must already be a syntactically valid JSON number.
pub fn check_number(text: &str, integer_required: bool) -> Result<(), SpecIssue> {
    let is_float = text.bytes().any(|b| matches!(b, b'.' | b'e' | b'E'));
    if is_float {
        match text.parse::<f64>() {
            Ok(v) if v.is_finite() => {}
            _ => return Err(SpecIssue::JsonNonFinite),
        }
        if integer_required {
            return Err(SpecIssue::JsonIntegerFloat);
        }
        return Ok(());
    }
    let digits = text.strip_prefix('-').unwrap_or(text);
    if digits.is_empty() || digits.len() > 19 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(SpecIssue::JsonIntegerRange);
    }
    let magnitude: i128 = digits.parse().map_err(|_| SpecIssue::JsonIntegerRange)?;
    let value = if text.starts_with('-') {
        -magnitude
    } else {
        magnitude
    };
    if value < i128::from(i64::MIN) || value > i128::from(i64::MAX) {
        return Err(SpecIssue::JsonIntegerRange);
    }
    if value.abs() > MAX_SAFE_INTEGER {
        return Err(SpecIssue::JsonIntegerPrecision);
    }
    Ok(())
}

struct Scanner<'a> {
    bytes: &'a [u8],
    at: usize,
}

type Scan<T = ()> = Result<T, SpecIssue>;

/// What the schema requires at the position being scanned.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Position {
    /// No integer constraint (a comparison scalar, a threshold value).
    Any,
    /// A schema `integer`.
    Integer,
    /// An array whose elements are schema `integer`s.
    IntegerArray,
    /// A schema `object`.
    Object,
    /// An array of schema objects.
    ObjectArray,
    /// An array of scalars.
    Array,
    /// A schema `string`.
    String,
    /// A schema `boolean`.
    Bool,
}

impl Scanner<'_> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.at).copied()
    }
    /// Skips JSON whitespace only. A `/` can never legally appear between tokens, so it is
    /// reported as a comment rather than a generic syntax error.
    fn skip_ws(&mut self) -> Scan {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
        if self.peek() == Some(b'/') {
            return Err(SpecIssue::JsonComment);
        }
        Ok(())
    }
    fn expect(&mut self, byte: u8) -> Scan {
        if self.peek() == Some(byte) {
            self.at += 1;
            Ok(())
        } else {
            Err(SpecIssue::JsonSyntax)
        }
    }
    fn literal(&mut self, word: &[u8]) -> Scan {
        if self.bytes[self.at..].starts_with(word) {
            self.at += word.len();
            Ok(())
        } else {
            Err(SpecIssue::JsonSyntax)
        }
    }

    fn value(&mut self, depth: usize, position: Position) -> Scan {
        if depth > MAX_DEPTH {
            return Err(SpecIssue::JsonNesting);
        }
        // Container kind is checked on the first byte. Anything that is not the required
        // container is `json_wrong_type` unless it is a comment or whitespace error.
        let required = match position {
            Position::Object => Some(b'{'),
            Position::ObjectArray | Position::Array | Position::IntegerArray => Some(b'['),
            _ => None,
        };
        let required = match position {
            Position::String => Some(b'"'),
            Position::Bool => None,
            _ => required,
        };
        if position == Position::Bool && !matches!(self.peek(), Some(b't' | b'f' | b'/')) {
            return Err(SpecIssue::JsonWrongType);
        }
        if let Some(open) = required
            && self.peek().is_some_and(|b| {
                b != open
                    && matches!(
                        b,
                        b'{' | b'[' | b'"' | b'-' | b'0'..=b'9' | b't' | b'f' | b'n'
                    )
            })
        {
            return Err(SpecIssue::JsonWrongType);
        }
        match self.peek() {
            Some(b'{') => self.object(depth),
            Some(b'[') => self.array(depth, position),
            Some(b'"') => self.string().map(drop),
            Some(b't') => self.literal(b"true"),
            Some(b'f') => self.literal(b"false"),
            Some(b'n') => self.literal(b"null"),
            Some(b'N') => self.bare_word(b"NaN"),
            Some(b'I') => self.bare_word(b"Infinity"),
            Some(b'-' | b'0'..=b'9') => self.number(position == Position::Integer),
            Some(b'+' | b'.') => Err(SpecIssue::JsonNumberSyntax),
            Some(b'/') => Err(SpecIssue::JsonComment),
            _ => Err(SpecIssue::JsonSyntax),
        }
    }

    fn bare_word(&mut self, word: &[u8]) -> Scan {
        if self.bytes[self.at..].starts_with(word) {
            Err(SpecIssue::JsonNonJsonLiteral)
        } else {
            Err(SpecIssue::JsonSyntax)
        }
    }

    fn object(&mut self, depth: usize) -> Scan {
        self.expect(b'{')?;
        self.skip_ws()?;
        if self.peek() == Some(b'}') {
            self.at += 1;
            return Ok(());
        }
        let mut seen: HashSet<String> = HashSet::new();
        loop {
            self.skip_ws()?;
            match self.peek() {
                Some(b'"') => {}
                Some(b'}') => return Err(SpecIssue::JsonTrailingComma),
                _ => return Err(SpecIssue::JsonSyntax),
            }
            // Keys are compared after escape decoding, so "a" and "\u0061" collide.
            let key = self.string()?;
            self.skip_ws()?;
            self.expect(b':')?;
            self.skip_ws()?;
            let position = if INTEGER_KEYS.contains(&key.as_str()) {
                Position::Integer
            } else if INTEGER_ARRAY_KEYS.contains(&key.as_str()) {
                Position::IntegerArray
            } else if OBJECT_KEYS.contains(&key.as_str()) {
                Position::Object
            } else if OBJECT_ARRAY_KEYS.contains(&key.as_str()) {
                Position::ObjectArray
            } else if ARRAY_KEYS.contains(&key.as_str()) {
                Position::Array
            } else if STRING_KEYS.contains(&key.as_str()) {
                Position::String
            } else if BOOL_KEYS.contains(&key.as_str()) {
                Position::Bool
            } else {
                Position::Any
            };
            if !seen.insert(key) {
                return Err(SpecIssue::JsonDuplicateKey);
            }
            self.value(depth + 1, position)?;
            self.skip_ws()?;
            match self.peek() {
                Some(b',') => self.at += 1,
                Some(b'}') => {
                    self.at += 1;
                    return Ok(());
                }
                _ => return Err(SpecIssue::JsonSyntax),
            }
        }
    }

    fn array(&mut self, depth: usize, position: Position) -> Scan {
        self.expect(b'[')?;
        self.skip_ws()?;
        if self.peek() == Some(b']') {
            self.at += 1;
            return Ok(());
        }
        let element = match position {
            Position::IntegerArray => Position::Integer,
            Position::ObjectArray => Position::Object,
            _ => Position::Any,
        };
        loop {
            self.skip_ws()?;
            if self.peek() == Some(b']') {
                return Err(SpecIssue::JsonTrailingComma);
            }
            self.value(depth + 1, element)?;
            self.skip_ws()?;
            match self.peek() {
                Some(b',') => self.at += 1,
                Some(b']') => {
                    self.at += 1;
                    return Ok(());
                }
                _ => return Err(SpecIssue::JsonSyntax),
            }
        }
    }

    /// Scans a string, returning its decoded text. Rejects control characters, bad escapes and
    /// lone surrogates (`"\ud800"`), because Go and PHP disagree about what they decode to.
    fn string(&mut self) -> Scan<String> {
        self.expect(b'"')?;
        let mut out: Vec<u8> = Vec::new();
        loop {
            let byte = self.peek().ok_or(SpecIssue::JsonSyntax)?;
            self.at += 1;
            match byte {
                b'"' => break,
                0x00..=0x1f => return Err(SpecIssue::JsonSyntax),
                b'\\' => {
                    let escape = self.peek().ok_or(SpecIssue::JsonSyntax)?;
                    self.at += 1;
                    match escape {
                        b'"' => out.push(b'"'),
                        b'\\' => out.push(b'\\'),
                        b'/' => out.push(b'/'),
                        b'b' => out.push(0x08),
                        b'f' => out.push(0x0c),
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        b'u' => {
                            let unit = self.hex4()?;
                            let scalar = match unit {
                                0xD800..=0xDBFF => {
                                    if self.bytes[self.at..].starts_with(b"\\u") {
                                        self.at += 2;
                                        let low = self.hex4()?;
                                        if !(0xDC00..=0xDFFF).contains(&low) {
                                            return Err(SpecIssue::JsonLoneSurrogate);
                                        }
                                        0x10000 + ((unit - 0xD800) << 10) + (low - 0xDC00)
                                    } else {
                                        return Err(SpecIssue::JsonLoneSurrogate);
                                    }
                                }
                                0xDC00..=0xDFFF => return Err(SpecIssue::JsonLoneSurrogate),
                                other => other,
                            };
                            let ch = char::from_u32(scalar).ok_or(SpecIssue::JsonLoneSurrogate)?;
                            let mut buffer = [0_u8; 4];
                            out.extend_from_slice(ch.encode_utf8(&mut buffer).as_bytes());
                        }
                        _ => return Err(SpecIssue::JsonSyntax),
                    }
                }
                other => out.push(other),
            }
        }
        // Raw bytes were validated as UTF-8 for the whole document and escapes were encoded
        // from scalar values, so this cannot fail; a failure is still reported, never panicked.
        String::from_utf8(out).map_err(|_| SpecIssue::JsonInvalidUtf8)
    }

    fn hex4(&mut self) -> Scan<u32> {
        let mut value = 0_u32;
        for _ in 0..4 {
            let byte = self.peek().ok_or(SpecIssue::JsonSyntax)?;
            let digit = char::from(byte).to_digit(16).ok_or(SpecIssue::JsonSyntax)?;
            value = value * 16 + digit;
            self.at += 1;
        }
        Ok(value)
    }

    fn digits(&mut self) -> usize {
        let start = self.at;
        while self.peek().is_some_and(|b| b.is_ascii_digit()) {
            self.at += 1;
        }
        self.at - start
    }

    /// Scans a number per the JSON grammar. Leading zeros, `+`, hex and missing digits are
    /// `json_number_syntax`; range and finiteness rules are applied by [`check_number`].
    fn number(&mut self, integer_required: bool) -> Scan {
        let start = self.at;
        if self.peek() == Some(b'-') {
            self.at += 1;
            if self.peek() == Some(b'I') {
                return self.bare_word(b"Infinity");
            }
        }
        match self.peek() {
            Some(b'0') => {
                self.at += 1;
                if self
                    .peek()
                    .is_some_and(|b| b.is_ascii_digit() || b == b'x' || b == b'X')
                {
                    return Err(SpecIssue::JsonNumberSyntax);
                }
            }
            Some(b'1'..=b'9') => {
                self.digits();
            }
            _ => return Err(SpecIssue::JsonNumberSyntax),
        }
        if self.peek() == Some(b'.') {
            self.at += 1;
            if self.digits() == 0 {
                return Err(SpecIssue::JsonNumberSyntax);
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.at += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.at += 1;
            }
            if self.digits() == 0 {
                return Err(SpecIssue::JsonNumberSyntax);
            }
        }
        // The token is ASCII by construction.
        let text =
            std::str::from_utf8(&self.bytes[start..self.at]).map_err(|_| SpecIssue::JsonSyntax)?;
        check_number(text, integer_required)
    }
}
