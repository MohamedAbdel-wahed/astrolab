//! Ingest-time privacy and limits (`docs/security-and-limits.md` section 9).
//!
//! Everything an event may contain is decided here, **before anything reaches disk**: this is the
//! whole reason ingest lives in the core. [`Redactor::prepare`] turns an untrusted
//! [`IncomingEvent`] into a [`PreparedEvent`] that is safe to write, or an error for a genuine
//! contract violation. It does no I/O.
//!
//! # What it does, in order
//!
//! 1. The event name must be a valid identifier.
//! 2. **Reserved names are rejected.** A property named `ts`, `event`, `user_id`, `session_id`,
//!    `anon_id`, `ingest_seq` or `writer_id` is an error ([`SpecIssue::ReservedColumn`]), checked
//!    over *every* property before anything is truncated, so a 10 000-property bag cannot smuggle
//!    one through. (`writer_id` is not in the brief's list; it is stored in the same flat record as
//!    `ingest_seq`, so a property of that name would shadow it. See the ingest module docs.)
//! 3. Property names that are not valid identifiers are dropped, then the per-event **allowlist**
//!    is applied (dropped properties are *counted*, never silently discarded).
//! 4. At most `max_properties` remain; the rest are dropped and counted.
//! 5. **Money** fields are checked as exact integers (section 11) under `on_invalid_money`.
//! 6. Every string value is scanned: a value that is an **IP address** is redacted, truncated or
//!    HMAC'd per `ip_strategy`; **email addresses and phone numbers** inside a string are replaced
//!    by a placeholder, or by a keyed HMAC when a key is configured.
//! 7. **Sizes**: a string over `max_value_bytes` is truncated (after redaction, never before, so a
//!    cut cannot leave half an email behind); a container over that size is dropped; and if the
//!    event as a whole would exceed `max_event_bytes`, trailing properties are dropped. Each is a
//!    warning. **A size problem is never an error**: `track()` must not break a web request.
//!
//! # Honest limits
//!
//! * PII detection is pattern-based and biased towards over-redaction. A phone number is a run of
//!   9 to 15 digits with optional `+ ( ) - . space` separators that does not touch a letter or
//!   underscore, so a bare 10-digit order number inside a string **is redacted**. A card number
//!   (13 to 19 digits) is not caught by the phone rule at 16 or more digits. Email detection is
//!   ASCII-structured around `@`. Nothing here is a DLP engine.
//! * An IP is recognised when the whole string value parses as one (or a comma-separated list of
//!   them), or when the property is named like one (`ip`, `client_ip`, `remote_addr`, ...). An IP
//!   embedded in free text is not detected.
//! * HMAC does not stop an **oracle** (an attacker who can `track()` a chosen value and read the
//!   resulting group key); see section 9. That is a deployment property, not something this
//!   module can add.
//! * The key is the **raw bytes** of the environment variable, not hex-decoded, and must be at
//!   least 32 bytes. Length is the only strength check; it cannot tell a random key from
//!   `aaaaaaaa...`.
//! * Key material is held in ordinary heap memory and is not zeroised on drop.
use crate::{
    Error,
    clock::Clock,
    config::{Config, IpStrategy, OnInvalidMoney, SourceConfig},
    error::SpecIssue,
    spec::Ident,
    timestamp::Timestamp,
};
use hmac::{Hmac, KeyInit, Mac};
use serde::Deserialize;
use serde_json::{Map, Value};
use sha2::Sha256;
use std::{
    collections::BTreeMap,
    fmt,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
};

/// Names that identify an event's own columns. A property may not use any of them.
pub const RESERVED_NAMES: [&str; 7] = [
    "ts",
    "event",
    "user_id",
    "session_id",
    "anon_id",
    "ingest_seq",
    "writer_id",
];

/// Minimum HMAC key length, in bytes (section 9).
pub const MIN_KEY_BYTES: usize = 32;
/// Identity strings (`user_id` and friends) are cut to this many bytes regardless of
/// `max_value_bytes`, so the fixed part of an event is bounded.
const MAX_ID_BYTES: usize = 256;
/// Nesting deeper than this inside a property value is dropped.
const MAX_DEPTH: usize = 8;
/// The smallest `max_event_bytes` that still fits an event with no properties.
pub const MIN_EVENT_BYTES: usize = 512;
/// Bytes reserved for the `writer_id` and `ingest_seq` members ingest adds after this module runs.
const SEQ_RESERVE: usize = 128;

fn configuration() -> Error {
    Error::SpecInvalid {
        issue: SpecIssue::Configuration,
    }
}

/// An HMAC key of at least [`MIN_KEY_BYTES`] bytes. There is no way to build one that is shorter,
/// and no unkeyed fallback anywhere in this module.
#[derive(Clone)]
pub struct HashKey(Hmac<Sha256>);
impl HashKey {
    /// Wraps key bytes, refusing anything under 32.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() < MIN_KEY_BYTES {
            return Err(configuration());
        }
        // HMAC accepts any key length, so this cannot fail; the 32-byte floor above is ours.
        <Hmac<Sha256> as KeyInit>::new_from_slice(bytes)
            .map(Self)
            .map_err(|_| configuration())
    }
    /// Reads the key from the environment variable `name`. `Ok(None)` if the variable is unset;
    /// an error if it is set but shorter than 32 bytes (a wrong key is not treated as no key).
    pub fn from_env(name: &str) -> Result<Option<Self>, Error> {
        Self::from_env_with(name, |n| std::env::var_os(n))
    }
    /// As [`HashKey::from_env`] with an injectable lookup, so tests need not mutate the process
    /// environment.
    pub fn from_env_with(
        name: &str,
        lookup: impl Fn(&str) -> Option<std::ffi::OsString>,
    ) -> Result<Option<Self>, Error> {
        match lookup(name) {
            None => Ok(None),
            Some(value) => {
                #[cfg(unix)]
                let bytes = {
                    use std::os::unix::ffi::OsStrExt;
                    value.as_os_str().as_bytes().to_vec()
                };
                #[cfg(not(unix))]
                let bytes = value.to_string_lossy().into_owned().into_bytes();
                Self::from_bytes(&bytes).map(Some)
            }
        }
    }
    fn mac(&self, data: &[u8]) -> [u8; 32] {
        let mut mac = self.0.clone();
        mac.update(data);
        mac.finalize().into_bytes().into()
    }
    /// Lower-case hex of `HMAC-SHA256(key, data)`, truncated to `bytes` bytes (at most 32).
    pub fn hex(&self, data: &[u8], bytes: usize) -> String {
        hex(&self.mac(data)[..bytes.min(32)])
    }
}
impl fmt::Debug for HashKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("HashKey(<redacted>)")
    }
}
fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(char::from(DIGITS[usize::from(b >> 4)]));
        out.push(char::from(DIGITS[usize::from(b & 15)]));
    }
    out
}

// ------------------------------------------------------------------------------------- money

/// What a money check found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoneyCheck {
    /// Every declared money field is absent, null, or an exact integer.
    Clean,
    /// This many invalid values were replaced by null (`on_invalid_money = "null"`).
    Nulled(u32),
    /// The record must be dropped (`on_invalid_money = "skip_record"`).
    Skip,
}

/// The money fields a source declares and what to do with a bad value (section 11).
///
/// A value is valid only if it is a JSON **integer** that fits `i64`. A float (`450.0`, `1e2`), a
/// numeric string (`"450"`), a boolean or a container is invalid. The value is classified from its
/// textual form and is **never** converted through `f64`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoneyPolicy {
    fields: Vec<Ident>,
    on_invalid: OnInvalidMoney,
}
impl MoneyPolicy {
    /// No money fields: every check is `Clean`.
    pub fn none() -> Self {
        Self {
            fields: Vec::new(),
            on_invalid: OnInvalidMoney::Error,
        }
    }
    /// Declared field names (dotted names walk nested objects) and a policy.
    pub fn new(fields: Vec<Ident>, on_invalid: OnInvalidMoney) -> Self {
        Self { fields, on_invalid }
    }
    /// Builds the policy a configured source declares. A source with no `money` table gets none.
    pub fn from_source(source: &SourceConfig) -> Self {
        match source {
            SourceConfig::Events {
                money,
                on_invalid_money,
                ..
            }
            | SourceConfig::Logs {
                money,
                on_invalid_money,
                ..
            }
            | SourceConfig::Database {
                money,
                on_invalid_money,
                ..
            } => Self::new(money.keys().cloned().collect(), *on_invalid_money),
        }
    }
    /// Whether any money field is declared.
    pub fn is_empty(&self) -> bool {
        self.fields.is_empty()
    }
    /// The policy for an invalid value.
    pub fn on_invalid(&self) -> OnInvalidMoney {
        self.on_invalid
    }
    /// Checks `root` in place. Under `error` the first invalid field is returned as
    /// [`Error::MoneyMustBeMinorUnits`]; under `null` invalid values are overwritten with null.
    pub fn check(&self, root: &mut Map<String, Value>) -> Result<MoneyCheck, Error> {
        let mut nulled = 0u32;
        for field in &self.fields {
            let Some(slot) = walk_mut(root, field.as_str()) else {
                continue;
            };
            if slot.is_null() || is_exact_integer(slot) {
                continue;
            }
            match self.on_invalid {
                OnInvalidMoney::Error => {
                    return Err(Error::MoneyMustBeMinorUnits {
                        field: field.clone(),
                    });
                }
                OnInvalidMoney::SkipRecord => return Ok(MoneyCheck::Skip),
                OnInvalidMoney::Null => {
                    *slot = Value::Null;
                    nulled += 1;
                }
            }
        }
        Ok(if nulled == 0 {
            MoneyCheck::Clean
        } else {
            MoneyCheck::Nulled(nulled)
        })
    }
}

/// A JSON number that is an integer in `i64`. With `arbitrary_precision` this inspects the literal,
/// so `450.0`, `4.5e2` and `1e2` are rejected and no `f64` is ever formed.
fn is_exact_integer(value: &Value) -> bool {
    matches!(value, Value::Number(n) if n.is_i64())
}

fn walk_mut<'a>(root: &'a mut Map<String, Value>, path: &str) -> Option<&'a mut Value> {
    let mut parts = path.split('.');
    let mut current = root.get_mut(parts.next()?)?;
    for part in parts {
        current = current.as_object_mut()?.get_mut(part)?;
    }
    Some(current)
}

// -------------------------------------------------------------------------- IP redaction

/// Applies the configured IP strategy to a string value.
#[derive(Debug, Clone)]
struct IpRule {
    strategy: IpStrategy,
    key: Option<HashKey>,
}
impl IpRule {
    /// `None` means the value must be dropped.
    fn apply(&self, text: &str) -> Option<String> {
        let mut out = Vec::new();
        for part in text.split(',') {
            let ip: IpAddr = part.trim().parse().ok()?;
            out.push(self.apply_one(ip)?);
        }
        (!out.is_empty()).then(|| out.join(","))
    }
    fn apply_one(&self, ip: IpAddr) -> Option<String> {
        // An IPv4-mapped IPv6 address is an IPv4 address; treat it as one so `::ffff:1.2.3.4`
        // cannot dodge a /24 truncation.
        let ip = match ip {
            IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(IpAddr::V6(v6), IpAddr::V4),
            v4 => v4,
        };
        match self.strategy {
            IpStrategy::Redact => None,
            IpStrategy::Truncate => Some(truncate_ip(ip).to_string()),
            IpStrategy::Hash => self
                .key
                .as_ref()
                .map(|k| k.hex(ip.to_string().as_bytes(), 32)),
        }
    }
}

/// IPv4: last octet zeroed. IPv6: last 80 bits zeroed (the first 48 bits are kept).
pub fn truncate_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, c, _] = v4.octets();
            IpAddr::V4(Ipv4Addr::new(a, b, c, 0))
        }
        IpAddr::V6(v6) => {
            let s = v6.segments();
            IpAddr::V6(Ipv6Addr::new(s[0], s[1], s[2], 0, 0, 0, 0, 0))
        }
    }
}

fn looks_like_ip_name(key: &str) -> bool {
    let last = key.rsplit('.').next().unwrap_or(key).to_ascii_lowercase();
    matches!(
        last.as_str(),
        "ip" | "ip_address"
            | "ipaddress"
            | "client_ip"
            | "remote_ip"
            | "remote_addr"
            | "user_ip"
            | "ipv4"
            | "ipv6"
            | "x_forwarded_for"
            | "forwarded_for"
    )
}

// ------------------------------------------------------------------------ PII detection

fn is_email_local(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'%' | b'+' | b'-') || b >= 0x80
}
fn is_email_domain(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-') || b >= 0x80
}

/// Byte ranges of email addresses in `s`. Linear: every `@` expands over bytes that cannot
/// themselves be `@`, and matches never overlap.
fn email_spans(s: &str) -> Vec<(usize, usize)> {
    let b = s.as_bytes();
    let mut spans = Vec::new();
    let mut floor = 0usize;
    for (at, &byte) in b.iter().enumerate() {
        if byte != b'@' || at < floor {
            continue;
        }
        let mut start = at;
        while start > floor && is_email_local(b[start - 1]) {
            start -= 1;
        }
        let mut end = at + 1;
        while end < b.len() && is_email_domain(b[end]) {
            end += 1;
        }
        while end > at + 1 && matches!(b[end - 1], b'.' | b'-') {
            end -= 1;
        }
        let domain = &b[at + 1..end];
        let tld = domain.rsplit(|&c| c == b'.').next().unwrap_or(&[]);
        let valid = start < at
            && domain.contains(&b'.')
            && !domain.starts_with(b".")
            && tld.len() >= 2
            && !tld.iter().all(u8::is_ascii_digit);
        if valid {
            spans.push((start, end));
            floor = end;
        }
    }
    spans
}

fn is_phone_char(b: u8) -> bool {
    b.is_ascii_digit() || matches!(b, b' ' | b'-' | b'.' | b'(' | b')')
}

/// Byte ranges of phone-number-like runs: 9 to 15 digits, optional leading `+`, separators
/// `space - . ( )`, not touching a letter/underscore on the left, and not an IPv4 address.
fn phone_spans(s: &str) -> Vec<(usize, usize)> {
    let b = s.as_bytes();
    let mut spans = Vec::new();
    let mut i = 0usize;
    while i < b.len() {
        let c = b[i];
        if !(c.is_ascii_digit() || c == b'+' || c == b'(') {
            i += 1;
            continue;
        }
        let start = i;
        let attached = start > 0 && (b[start - 1].is_ascii_alphanumeric() || b[start - 1] == b'_');
        let mut end = start + usize::from(c == b'+');
        while end < b.len() && is_phone_char(b[end]) {
            end += 1;
        }
        // Trim trailing separators so "555 123 4567 " does not swallow the space.
        let mut trimmed = end;
        while trimmed > start && !b[trimmed - 1].is_ascii_digit() && b[trimmed - 1] != b')' {
            trimmed -= 1;
        }
        let digits = b[start..trimmed]
            .iter()
            .filter(|d| d.is_ascii_digit())
            .count();
        let run = s.get(start..trimmed).unwrap_or("");
        let is_ipv4 = run.parse::<Ipv4Addr>().is_ok();
        if !attached && (9..=15).contains(&digits) && !is_ipv4 {
            spans.push((start, trimmed));
        }
        // Always advance past the run, so a long digit string is scanned once.
        i = end.max(start + 1);
    }
    spans
}

#[derive(Clone, Copy)]
enum PiiKind {
    Email,
    Phone,
}

// ----------------------------------------------------------------------------- the event

/// An event as a caller hands it over. Properties are kept apart from the event's own columns, so
/// a property *named* `event` is distinguishable from the event name and can be refused.
///
/// `deny_unknown_fields`: a top-level `ingest_seq` or `writer_id` is rejected by the shape check,
/// because those are assigned by the core and a caller may not choose them.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IncomingEvent {
    /// Event name; must be a valid identifier.
    pub event: String,
    /// RFC 3339 instant with an explicit offset. Absent means "now" from the injected clock.
    #[serde(default)]
    pub ts: Option<String>,
    /// Identity columns (strings).
    #[serde(default)]
    pub user_id: Option<String>,
    /// Identity columns (strings).
    #[serde(default)]
    pub session_id: Option<String>,
    /// Identity columns (strings).
    #[serde(default)]
    pub anon_id: Option<String>,
    /// Arbitrary properties. Values may be nested JSON.
    #[serde(default)]
    pub properties: Map<String, Value>,
}

/// A non-fatal observation about one event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum WarningKind {
    /// Properties dropped because the event's allowlist does not name them.
    PropertyNotAllowlisted,
    /// Properties dropped because their name is not a valid identifier.
    PropertyNameInvalid,
    /// Properties dropped because the event exceeded `max_properties`.
    TooManyProperties,
    /// String values cut to `max_value_bytes`.
    ValueTruncated,
    /// Values dropped because they were too large or nested too deeply to truncate.
    ValueDropped,
    /// Properties or identity columns dropped to fit `max_event_bytes`.
    EventTruncated,
    /// Email addresses or phone numbers replaced.
    PiiRedacted,
    /// Money values replaced by null (`on_invalid_money = "null"`).
    MoneyNulled,
}
impl WarningKind {
    /// Stable snake_case label used in `meta.warnings` text.
    pub const fn label(self) -> &'static str {
        match self {
            Self::PropertyNotAllowlisted => "properties_not_allowlisted",
            Self::PropertyNameInvalid => "property_names_invalid",
            Self::TooManyProperties => "properties_over_max_dropped",
            Self::ValueTruncated => "values_truncated",
            Self::ValueDropped => "values_dropped",
            Self::EventTruncated => "event_truncated_to_max_event_bytes",
            Self::PiiRedacted => "pii_redacted",
            Self::MoneyNulled => "money_nulled",
        }
    }
}

/// An event that has passed every check and may be written. It still lacks `writer_id` and
/// `ingest_seq`, which the ingest layer assigns.
#[derive(Debug, Clone, PartialEq)]
pub struct PreparedEvent {
    /// Event instant.
    pub ts: Timestamp,
    /// Event name.
    pub event: Ident,
    /// Identity columns after redaction.
    pub user_id: Option<String>,
    /// Identity columns after redaction.
    pub session_id: Option<String>,
    /// Identity columns after redaction.
    pub anon_id: Option<String>,
    /// Redacted, size-limited properties.
    pub properties: Map<String, Value>,
    /// What was dropped, truncated or redacted, with counts.
    pub warnings: BTreeMap<WarningKind, u64>,
}

/// Limits resolved from `[ingest]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IngestLimits {
    /// `max_properties`.
    pub max_properties: usize,
    /// `max_value_bytes`.
    pub max_value_bytes: usize,
    /// `max_event_bytes`.
    pub max_event_bytes: usize,
}
fn clamp_usize(v: u64) -> usize {
    usize::try_from(v).unwrap_or(usize::MAX)
}

/// Redacts and limits events. Holds configuration only; `prepare` takes `&self` and is
/// thread-safe.
#[derive(Debug, Clone)]
pub struct Redactor {
    limits: IngestLimits,
    ip: IpRule,
    pii_key: Option<HashKey>,
    redact_emails: bool,
    redact_phones: bool,
    money: MoneyPolicy,
    allowlists: BTreeMap<Ident, Vec<String>>,
}

impl Redactor {
    /// Builds a redactor for the events source `source`.
    ///
    /// * `ip_strategy = "hash"` **requires** `key`; without one this fails. There is no unkeyed
    ///   hash to fall back to.
    /// * With a key, emails and phones are HMAC'd; without one they are replaced by a fixed
    ///   placeholder (dropped).
    /// * `max_event_bytes` must be at least [`MIN_EVENT_BYTES`].
    pub fn new(config: &Config, source: &str, key: Option<HashKey>) -> Result<Self, Error> {
        let name = Ident::new(source)?;
        let source_cfg = match config.sources.get(&name) {
            Some(cfg @ SourceConfig::Events { .. }) => cfg,
            _ => return Err(Error::SourceUnknown { source: name }),
        };
        let ingest = &config.ingest;
        let limits = IngestLimits {
            max_properties: clamp_usize(ingest.max_properties),
            max_value_bytes: clamp_usize(ingest.max_value_bytes),
            max_event_bytes: clamp_usize(ingest.max_event_bytes),
        };
        if limits.max_event_bytes < MIN_EVENT_BYTES || limits.max_value_bytes == 0 {
            return Err(configuration());
        }
        let privacy = &ingest.privacy;
        if privacy.ip_strategy == IpStrategy::Hash && key.is_none() {
            return Err(configuration());
        }
        Ok(Self {
            limits,
            ip: IpRule {
                strategy: privacy.ip_strategy,
                key: key.clone(),
            },
            pii_key: key,
            redact_emails: privacy.redact_emails,
            redact_phones: privacy.redact_phones,
            money: MoneyPolicy::from_source(source_cfg),
            allowlists: BTreeMap::new(),
        })
    }

    /// As [`Redactor::new`], reading the key from `ingest.privacy.hash_key_env`. An unset variable
    /// is fine unless `ip_strategy = "hash"`; a set-but-short variable is always an error.
    pub fn from_config(config: &Config, source: &str) -> Result<Self, Error> {
        let key = HashKey::from_env(&config.ingest.privacy.hash_key_env)?;
        Self::new(config, source, key)
    }

    /// Restricts `event` to the named properties (dotted names allow a nested path; naming a
    /// parent allows its whole subtree). An event with no allowlist accepts any property.
    pub fn with_property_allowlist(mut self, event: Ident, properties: &[Ident]) -> Self {
        self.allowlists.insert(
            event,
            properties.iter().map(|p| p.as_str().to_owned()).collect(),
        );
        self
    }

    /// The resolved limits.
    pub fn limits(&self) -> IngestLimits {
        self.limits
    }

    /// The money policy in force.
    pub fn money(&self) -> &MoneyPolicy {
        &self.money
    }

    /// Applies the IP strategy to one value. `None` means drop it. Exposed for the nginx parser's
    /// `remote_addr`.
    pub fn redact_ip(&self, text: &str) -> Option<String> {
        self.ip.apply(text)
    }

    /// Validates and sanitises one event. See the module docs for the order of operations.
    ///
    /// * `Ok(Some(_))`: write it.
    /// * `Ok(None)`: dropped by `on_invalid_money = "skip_record"`.
    /// * `Err(_)`: a contract violation the caller should see (invalid event name or timestamp, a
    ///   reserved property name, a bad money value under `error`). Never a size problem.
    pub fn prepare(
        &self,
        incoming: IncomingEvent,
        clock: &dyn Clock,
    ) -> Result<Option<PreparedEvent>, Error> {
        let event = Ident::new(incoming.event)?;
        // Reserved names first, over every property, before any truncation.
        if incoming
            .properties
            .keys()
            .any(|k| RESERVED_NAMES.contains(&k.as_str()))
        {
            return Err(Error::SpecInvalid {
                issue: SpecIssue::ReservedColumn,
            });
        }
        let ts = match incoming.ts.as_deref() {
            Some(text) => Timestamp::parse(text).map_err(|_| Error::SpecInvalid {
                issue: SpecIssue::Shape,
            })?,
            None => Timestamp::from_micros(clock.now_micros())?,
        };
        let mut warnings: BTreeMap<WarningKind, u64> = BTreeMap::new();
        let mut warn = |kind: WarningKind, n: u64| {
            if n > 0 {
                *warnings.entry(kind).or_insert(0) += n;
            }
        };

        // Names, then allowlist (cheap, over everything), then the property cap.
        let allow = self.allowlists.get(&event);
        let mut kept: Vec<(String, Value)> = Vec::new();
        let (mut bad_names, mut not_allowed) = (0u64, 0u64);
        for (name, value) in incoming.properties {
            if Ident::new(name.as_str()).is_err() {
                bad_names += 1;
                continue;
            }
            match allow {
                None => kept.push((name, value)),
                Some(list) => {
                    if let Some(v) = filter_allowed(value, &name, list, &mut not_allowed) {
                        kept.push((name, v));
                    }
                }
            }
        }
        warn(WarningKind::PropertyNameInvalid, bad_names);
        warn(WarningKind::PropertyNotAllowlisted, not_allowed);
        if kept.len() > self.limits.max_properties {
            warn(
                WarningKind::TooManyProperties,
                (kept.len() - self.limits.max_properties) as u64,
            );
            kept.truncate(self.limits.max_properties);
        }
        let mut properties: Map<String, Value> = kept.into_iter().collect();

        // Money before anything can mangle a value.
        match self.money.check(&mut properties)? {
            MoneyCheck::Clean => {}
            MoneyCheck::Nulled(n) => warn(WarningKind::MoneyNulled, u64::from(n)),
            MoneyCheck::Skip => return Ok(None),
        }

        // Identities.
        let mut ids = [incoming.user_id, incoming.session_id, incoming.anon_id];
        for slot in &mut ids {
            if let Some(text) = slot.take().filter(|t| !t.is_empty()) {
                *slot = self.sanitize_identity(text, &mut warn);
            }
        }
        let [user_id, session_id, anon_id] = ids;

        // Property values.
        let names: Vec<String> = properties.keys().cloned().collect();
        let mut sanitized = Map::new();
        for name in names {
            let Some(value) = properties.remove(&name) else {
                continue;
            };
            if let Some(v) = self.sanitize_value(value, &name, 0, &mut warn) {
                sanitized.insert(name, v);
            }
        }

        let mut prepared = PreparedEvent {
            ts,
            event,
            user_id,
            session_id,
            anon_id,
            properties: sanitized,
            warnings: BTreeMap::new(),
        };
        let dropped = self.fit_event(&mut prepared);
        warn(WarningKind::EventTruncated, dropped);
        prepared.warnings = warnings;
        Ok(Some(prepared))
    }

    fn pii_action(&self, kind: PiiKind, matched: &str) -> String {
        let (tag, normal) = match kind {
            PiiKind::Email => ("email", matched.to_ascii_lowercase()),
            PiiKind::Phone => (
                "phone",
                matched
                    .chars()
                    .filter(|c| c.is_ascii_digit() || *c == '+')
                    .collect(),
            ),
        };
        match &self.pii_key {
            Some(key) => format!("[{tag}:{}]", key.hex(normal.as_bytes(), 16)),
            None => format!("[{tag}]"),
        }
    }

    /// Replaces emails and phones in `text`. Returns the new text and the number of replacements.
    fn scrub(&self, text: &str) -> (String, u64) {
        let mut spans: Vec<(usize, usize, PiiKind)> = Vec::new();
        if self.redact_emails {
            spans.extend(
                email_spans(text)
                    .into_iter()
                    .map(|(a, b)| (a, b, PiiKind::Email)),
            );
        }
        if self.redact_phones {
            spans.extend(
                phone_spans(text)
                    .into_iter()
                    .map(|(a, b)| (a, b, PiiKind::Phone)),
            );
        }
        if spans.is_empty() {
            return (text.to_owned(), 0);
        }
        spans.sort_by_key(|&(a, b, _)| (a, std::cmp::Reverse(b)));
        let mut out = String::with_capacity(text.len());
        let (mut cursor, mut count) = (0usize, 0u64);
        for (a, b, kind) in spans {
            if a < cursor {
                continue; // overlaps an earlier match
            }
            if let (Some(before), Some(matched)) = (text.get(cursor..a), text.get(a..b)) {
                out.push_str(before);
                out.push_str(&self.pii_action(kind, matched));
                cursor = b;
                count += 1;
            }
        }
        out.push_str(text.get(cursor..).unwrap_or(""));
        (out, count)
    }

    fn sanitize_identity(
        &self,
        text: String,
        warn: &mut impl FnMut(WarningKind, u64),
    ) -> Option<String> {
        let mut text = text;
        let (scrubbed, hits) = self.scrub(&text);
        if hits > 0 {
            warn(WarningKind::PiiRedacted, hits);
            // An identity that contained PII becomes a keyed token of the whole value, so the same
            // person stays the same identity across events. Without a key it becomes null:
            // collapsing every such user into one shared placeholder would fabricate conversions.
            let key = self.pii_key.as_ref()?;
            return Some(format!("h:{}", key.hex(text.as_bytes(), 16)));
        }
        text = scrubbed;
        if text.len() > MAX_ID_BYTES.min(self.limits.max_value_bytes.max(1)) {
            warn(WarningKind::ValueTruncated, 1);
            truncate_at_boundary(
                &mut text,
                MAX_ID_BYTES.min(self.limits.max_value_bytes.max(1)),
            );
        }
        Some(text)
    }

    /// Redacts and limits one value. `None` drops it.
    fn sanitize_value(
        &self,
        value: Value,
        name: &str,
        depth: usize,
        warn: &mut impl FnMut(WarningKind, u64),
    ) -> Option<Value> {
        if depth > MAX_DEPTH {
            warn(WarningKind::ValueDropped, 1);
            return None;
        }
        match value {
            Value::String(text) => {
                // IPs: by name, or because the whole value is one.
                let by_name = looks_like_ip_name(name);
                if by_name || text.parse::<IpAddr>().is_ok() {
                    match self.ip.apply(&text) {
                        Some(out) => return Some(Value::String(out)),
                        None if by_name || self.ip.strategy == IpStrategy::Redact => return None,
                        None => {}
                    }
                }
                let (mut out, hits) = self.scrub(&text);
                warn(WarningKind::PiiRedacted, hits);
                if out.len() > self.limits.max_value_bytes {
                    warn(WarningKind::ValueTruncated, 1);
                    truncate_at_boundary(&mut out, self.limits.max_value_bytes);
                }
                Some(Value::String(out))
            }
            Value::Array(items) => {
                let mut out = Vec::with_capacity(items.len().min(1024));
                for item in items {
                    if let Some(v) = self.sanitize_value(item, name, depth + 1, warn) {
                        out.push(v);
                    }
                }
                self.container_fits(Value::Array(out), warn)
            }
            Value::Object(map) => {
                let mut out = Map::new();
                for (key, item) in map {
                    if Ident::new(key.as_str()).is_err() {
                        warn(WarningKind::PropertyNameInvalid, 1);
                        continue;
                    }
                    if let Some(v) = self.sanitize_value(item, &key, depth + 1, warn) {
                        out.insert(key, v);
                    }
                }
                self.container_fits(Value::Object(out), warn)
            }
            scalar => Some(scalar),
        }
    }

    fn container_fits(
        &self,
        value: Value,
        warn: &mut impl FnMut(WarningKind, u64),
    ) -> Option<Value> {
        if serialized_len(&value) > self.limits.max_value_bytes {
            warn(WarningKind::ValueDropped, 1);
            None
        } else {
            Some(value)
        }
    }

    /// Drops identity columns, then trailing properties, until the stored form fits
    /// `max_event_bytes` (with room for the sequence members). Returns how many were dropped.
    fn fit_event(&self, ev: &mut PreparedEvent) -> u64 {
        let budget = self.limits.max_event_bytes.saturating_sub(SEQ_RESERVE);
        let mut dropped = 0u64;
        let base = |ev: &PreparedEvent| {
            let mut n = 64 + ev.event.as_str().len() + 40; // keys, braces, ts
            for id in [&ev.user_id, &ev.session_id, &ev.anon_id]
                .into_iter()
                .flatten()
            {
                n += serialized_len(&Value::String(id.clone())) + 16;
            }
            n
        };
        while base(ev) > budget {
            if ev.session_id.take().is_some()
                || ev.anon_id.take().is_some()
                || ev.user_id.take().is_some()
            {
                dropped += 1;
            } else {
                break;
            }
        }
        let mut sizes: Vec<(String, usize)> = ev
            .properties
            .iter()
            .map(|(k, v)| (k.clone(), k.len() + serialized_len(v) + 6))
            .collect();
        let mut total = base(ev) + sizes.iter().map(|(_, n)| n).sum::<usize>();
        while total > budget {
            let Some((key, n)) = sizes.pop() else { break };
            ev.properties.remove(&key);
            total = total.saturating_sub(n);
            dropped += 1;
        }
        dropped
    }
}

fn serialized_len(value: &Value) -> usize {
    serde_json::to_vec(value).map_or(usize::MAX, |v| v.len())
}

/// Cuts `text` to at most `max` bytes without splitting a character.
fn truncate_at_boundary(text: &mut String, max: usize) {
    if text.len() <= max {
        return;
    }
    let mut cut = max;
    while cut > 0 && !text.is_char_boundary(cut) {
        cut -= 1;
    }
    text.truncate(cut);
}

/// Keeps the parts of `value` that the allowlist permits. A path is permitted if it, or any
/// ancestor, is listed. An object whose descendants are listed is filtered child by child. Each
/// dropped property adds one to `dropped`.
fn filter_allowed(value: Value, path: &str, allow: &[String], dropped: &mut u64) -> Option<Value> {
    if allow.iter().any(|a| {
        a == path
            || path
                .strip_prefix(a.as_str())
                .is_some_and(|r| r.starts_with('.'))
    }) {
        return Some(value);
    }
    let below = |prefix: &str| {
        allow
            .iter()
            .any(|a| a.strip_prefix(prefix).is_some_and(|r| r.starts_with('.')))
    };
    match value {
        Value::Object(map) if below(path) => {
            let mut out = Map::new();
            for (key, item) in map {
                let child = format!("{path}.{key}");
                if let Some(v) = filter_allowed(item, &child, allow, dropped) {
                    out.insert(key, v);
                }
            }
            (!out.is_empty()).then_some(Value::Object(out))
        }
        _ => {
            *dropped += 1;
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emails_found_and_bounded() {
        let s = "contact john.smith@example.com or a@b.co, not me@localhost or @x.com";
        let found: Vec<&str> = email_spans(s).iter().map(|&(a, b)| &s[a..b]).collect();
        assert_eq!(found, vec!["john.smith@example.com", "a@b.co"]);
        assert!(email_spans("a@a@a@a@a@a").is_empty());
        let nasty = "@".repeat(10_000) + &"a.".repeat(10_000);
        let _ = email_spans(&nasty);
    }

    #[test]
    fn an_email_ends_before_the_dots_and_hyphens_that_follow_it() {
        let hidden = |s: &str| {
            let mut out = s.to_owned();
            for (a, b) in email_spans(s).into_iter().rev() {
                out.replace_range(a..b, "*");
            }
            out
        };
        for (text, expected) in [
            ("a@b.co", "*"),
            ("a@b.co.", "*."),
            ("a@b.co-", "*-"),
            ("a@b.co..", "*.."),
            ("to a@b.co-. ok", "to *-. ok"),
            ("a@b.co, c.d@e-f.org.", "*, *."),
            ("a@.", "a@."),
            ("a@-.", "a@-."),
        ] {
            assert_eq!(hidden(text), expected, "{text}");
        }
    }

    #[test]
    fn phones_found_dates_ips_and_ids_spared() {
        let hit = |s: &str| {
            phone_spans(s)
                .iter()
                .map(|&(a, b)| s[a..b].to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(hit("call +20 100 123 4567 now"), vec!["+20 100 123 4567"]);
        assert_eq!(hit("(415) 555-2671"), vec!["(415) 555-2671"]);
        assert!(hit("2026-12-04").is_empty());
        assert!(hit("from 192.168.100.200 ok").is_empty());
        assert!(hit("order ORD1234567890").is_empty());
        assert!(hit("12345678").is_empty());
    }

    #[test]
    fn ip_truncation() {
        let t = |s: &str| truncate_ip(s.parse().unwrap()).to_string();
        assert_eq!(t("203.0.113.77"), "203.0.113.0");
        assert_eq!(
            t("2001:db8:abcd:1234:5678:9abc:def0:1234"),
            "2001:db8:abcd::"
        );
    }

    #[test]
    fn short_key_refused() {
        assert!(HashKey::from_bytes(&[7u8; 31]).is_err());
        assert!(HashKey::from_bytes(&[7u8; 32]).is_ok());
        assert!(HashKey::from_env_with("K", |_| Some("short".into())).is_err());
        assert!(HashKey::from_env_with("K", |_| None).unwrap().is_none());
    }

    #[test]
    fn hmac_matches_rfc4231_case_2() {
        // RFC 4231 test case 2 uses a 4-byte key, below our 32-byte floor, so exercise the MAC
        // directly through a long-key vector instead: case 6 (131-byte key).
        let key = HashKey::from_bytes(&[0xaa; 131]).unwrap();
        let data = b"Test Using Larger Than Block-Size Key - Hash Key First";
        assert_eq!(
            key.hex(data, 32),
            "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
        );
    }

    #[test]
    fn money_is_judged_by_literal_never_f64() {
        let policy = MoneyPolicy::new(vec![Ident::new("amount").unwrap()], OnInvalidMoney::Error);
        let case = |text: &str| {
            let mut m: Map<String, Value> =
                serde_json::from_str(&format!(r#"{{"amount":{text}}}"#)).unwrap();
            policy.check(&mut m)
        };
        for ok in [
            "450",
            "-450",
            "0",
            "9007199254740993",
            "9223372036854775807",
        ] {
            assert_eq!(case(ok).unwrap(), MoneyCheck::Clean, "{ok}");
        }
        for bad in [
            "450.0",
            "4.5e2",
            "1e2",
            "\"450\"",
            "true",
            "[1]",
            "9223372036854775808",
        ] {
            assert!(case(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_set_key_variable_is_never_read_as_unset_and_debug_hides_the_key() {
        // `PATH` is set wherever tests run: whatever its length, it is not "no key".
        assert!(!matches!(HashKey::from_env("PATH"), Ok(None)));
        assert!(matches!(
            HashKey::from_env("ASTROLAB_NO_SUCH_VARIABLE"),
            Ok(None)
        ));
        let key = HashKey::from_bytes(&[b'k'; 32]).unwrap();
        assert_eq!(format!("{key:?}"), "HashKey(<redacted>)");
    }

    #[test]
    fn a_value_under_an_ip_name_is_dropped_even_if_it_does_not_parse_as_one() {
        let config = Config::from_toml("[sources.events]\nkind = \"events\"\n").unwrap();
        let redactor = Redactor::new(&config, "events", None).unwrap();
        // An address with a port, and a `Forwarded` element: no list of `IpAddr`s.
        for value in ["203.0.113.7:443", "for=203.0.113.7"] {
            for name in [
                "ip",
                "IP_Address",
                "ipaddress",
                "client_ip",
                "remote_ip",
                "remote_addr",
                "user_ip",
                "ipv4",
                "ipv6",
                "x_forwarded_for",
                "forwarded_for",
            ] {
                let incoming = IncomingEvent {
                    event: "e".into(),
                    ts: Some("2026-12-04T09:00:00Z".into()),
                    properties: serde_json::from_value(serde_json::json!(
                        {name: value, "net": {name: value}, "note": "kept"}
                    ))
                    .unwrap(),
                    ..IncomingEvent::default()
                };
                let clock = crate::clock::FixedClock::parse("2026-12-04T10:00:00Z").unwrap();
                let event = redactor.prepare(incoming, &clock).unwrap().unwrap();
                assert_eq!(
                    Value::Object(event.properties),
                    serde_json::json!({"net": {}, "note": "kept"}),
                    "{name} = {value}"
                );
            }
        }
    }

    #[test]
    fn a_jsonl_record_keeps_its_fields_when_no_money_is_declared() {
        use crate::parsers::{
            LineParser, ParseStats,
            jsonl::{JsonlFieldMap, JsonlParser},
        };
        let map = JsonlFieldMap::new("ts", "level", "channel", "message", "meta").unwrap();
        let parser = JsonlParser::new(map, MoneyPolicy::none());
        let line = br#"{"ts":"2026-12-04T09:00:00Z","context":{"a":1}}"#;
        let record = parser
            .parse_line(line, &mut ParseStats::default())
            .unwrap()
            .unwrap();
        assert_eq!(record.context, None);
        assert_eq!(
            record.fields.get("context"),
            Some(&serde_json::json!({"a": 1}))
        );
    }

    fn redactor(ingest: &str, key: Option<HashKey>) -> Redactor {
        let config = Config::from_toml(&format!(
            "[ingest]\n{ingest}\n[sources.events]\nkind = \"events\"\n"
        ))
        .unwrap();
        Redactor::new(&config, "events", key).unwrap()
    }

    fn prepared(redactor: &Redactor, incoming: serde_json::Value) -> PreparedEvent {
        let incoming: IncomingEvent = serde_json::from_value(incoming).unwrap();
        let clock = crate::clock::FixedClock::parse("2026-12-04T10:00:00Z").unwrap();
        redactor.prepare(incoming, &clock).unwrap().unwrap()
    }

    fn warned(of: &[(WarningKind, u64)]) -> BTreeMap<WarningKind, u64> {
        of.iter().copied().collect()
    }

    #[test]
    fn numbers_and_addresses_are_hidden_exactly_where_they_are() {
        let redactor = redactor("", None);
        for (text, expected) in [
            // Nine to fifteen digits, at the start, in the middle and at the end.
            ("12345678", "12345678"),
            ("123456789", "[phone]"),
            ("123456789012345", "[phone]"),
            ("1234567890123456", "1234567890123456"),
            ("call 5551234567", "call [phone]"),
            ("5551234567 now", "[phone] now"),
            ("a 555-123-4567. b", "a [phone]. b"),
            ("x 5551234567) y", "x [phone] y"),
            ("(5551234567)", "[phone]"),
            ("(415) 555-2671 - ", "[phone] - "),
            ("+20 100 123 4567", "[phone]"),
            ("12345 x 67890", "12345 x 67890"),
            // Part of a longer word, or an address.
            ("id_5551234567", "id_5551234567"),
            ("ORD5551234567", "ORD5551234567"),
            ("at 192.168.100.200 ok", "at 192.168.100.200 ok"),
            ("+", "+"),
            ("( x", "( x"),
            // Addresses.
            ("a@b.co", "[email]"),
            ("to a@b.co and c@d.io", "to [email] and [email]"),
            ("a@.co", "a@.co"),
            ("a@.b.co", "a@.b.co"),
        ] {
            let (out, hits) = redactor.scrub(text);
            assert_eq!(out, expected, "{text}");
            let marks = out.matches("[phone]").count() + out.matches("[email]").count();
            assert_eq!(hits, marks as u64, "{text}");
        }
    }

    #[test]
    fn a_keyed_token_is_the_mac_of_the_normalised_match() {
        let key = HashKey::from_bytes(&[5u8; 32]).unwrap();
        let redactor = redactor("", Some(key.clone()));
        let phone = format!("[phone:{}]", key.hex(b"+201001234567", 16));
        let email = format!("[email:{}]", key.hex(b"bob@corp.example", 16));
        assert_eq!(redactor.scrub("+20 (100) 123-4567").0, phone);
        assert_eq!(redactor.scrub("Bob@Corp.Example").0, email);
        let event = prepared(
            &redactor,
            serde_json::json!({"event": "e", "user_id": "Bob@Corp.Example",
                "session_id": "s-1", "anon_id": "call 555 123 4567",
                "properties": {"n": {"list": ["Bob@Corp.Example"]}}}),
        );
        let token = |whole: &str| Some(format!("h:{}", key.hex(whole.as_bytes(), 16)));
        assert_eq!(event.user_id, token("Bob@Corp.Example"));
        assert_eq!(event.session_id.as_deref(), Some("s-1"));
        assert_eq!(event.anon_id, token("call 555 123 4567"));
        assert_eq!(
            Value::Object(event.properties),
            serde_json::json!({"n": {"list": [email]}})
        );
        assert_eq!(event.warnings, warned(&[(WarningKind::PiiRedacted, 3)]));
    }

    #[test]
    fn each_value_is_kept_at_its_limit_and_cut_or_dropped_one_past_it() {
        let small = redactor("max_value_bytes = 8", None);
        let event = prepared(
            &small,
            serde_json::json!({"event": "e", "properties": {
                "fits": "abcdefgh", "long": "abcdefghi",
                // A three-byte character across the cut.
                "wide": "abcdefg€", "wider": "€€€€",
                "list": ["abcd"], "longlist": ["abcde"],
                "map": {"a": ""}, "longmap": {"a": "b"},
            }}),
        );
        assert_eq!(
            Value::Object(event.properties),
            serde_json::json!({"fits": "abcdefgh", "long": "abcdefgh", "wide": "abcdefg",
                "wider": "€€", "list": ["abcd"], "map": {"a": ""}})
        );
        assert_eq!(
            event.warnings,
            warned(&[
                (WarningKind::ValueTruncated, 3),
                (WarningKind::ValueDropped, 2)
            ])
        );

        // Identities are cut at 256 bytes.
        let plain = redactor("", None);
        for (id, kept, cuts) in [
            ("u".repeat(256), "u".repeat(256), 0),
            ("u".repeat(257), "u".repeat(256), 1),
            ("u".repeat(255) + "é", "u".repeat(255), 1),
        ] {
            let event = prepared(&plain, serde_json::json!({"event": "e", "user_id": id}));
            assert_eq!(event.user_id, Some(kept));
            let expected: &[_] = if cuts == 0 {
                &[]
            } else {
                &[(WarningKind::ValueTruncated, 1)]
            };
            assert_eq!(event.warnings, warned(expected));
        }

        // Eight containers around a value are kept; in a ninth it is dropped.
        for wrap in [
            (|v| serde_json::json!([v])) as fn(Value) -> Value,
            |v| serde_json::json!({"a": v}),
        ] {
            let nest = |levels, core: Value| (0..levels).fold(core, |v, _| wrap(v));
            let event = prepared(
                &plain,
                serde_json::json!({"event": "e", "properties": {"d": nest(8, "x".into())}}),
            );
            assert_eq!(event.properties["d"], nest(8, "x".into()));
            assert_eq!(event.warnings, warned(&[]));
            let event = prepared(
                &plain,
                serde_json::json!({"event": "e", "properties": {"d": nest(9, "x".into())}}),
            );
            let mut empty = wrap(Value::Null);
            match &mut empty {
                Value::Array(a) => a.clear(),
                Value::Object(o) => o.clear(),
                _ => {}
            }
            assert_eq!(event.properties["d"], nest(8, empty));
            assert_eq!(event.warnings, warned(&[(WarningKind::ValueDropped, 1)]));
        }

        let event = prepared(
            &plain,
            serde_json::json!({"event": "e", "properties": {"bad name": 1, "also!": 2, "ok": 3}}),
        );
        assert_eq!(
            event.warnings,
            warned(&[(WarningKind::PropertyNameInvalid, 2)])
        );
    }

    /// `max_event_bytes` less the 128 reserved for `writer_id` and `ingest_seq` is compared with:
    /// 104 and the event name, each identity as JSON and 16, each property's name, JSON and 6.
    #[test]
    fn an_event_is_trimmed_exactly_when_it_passes_max_event_bytes() {
        let run = |max: usize, incoming: serde_json::Value| {
            let event = prepared(
                &redactor(&format!("max_event_bytes = {max}"), None),
                incoming,
            );
            let ids = [&event.session_id, &event.anon_id, &event.user_id].map(|id| id.is_some());
            let names: Vec<String> = event.properties.keys().cloned().collect();
            let dropped = event.warnings.get(&WarningKind::EventTruncated).copied();
            (ids, names.join(","), dropped.unwrap_or(0))
        };
        let id = |n: usize| "i".repeat(n);
        let all = |n: usize| {
            serde_json::json!({"event": "pay", "session_id": id(n), "anon_id": id(n),
                "user_id": id(n)})
        };
        // Three identities of 100: 107 + 3 * 118 = 461. Properties of 50: 60 each.
        let mut full = all(100);
        full["properties"] = serde_json::json!({"p1": id(50), "p2": id(50), "p3": id(50)});
        let ids = [true; 3];
        assert_eq!(run(641 + 128, full.clone()), (ids, "p1,p2,p3".into(), 0));
        assert_eq!(run(640 + 128, full.clone()), (ids, "p1,p2".into(), 1));
        assert_eq!(run(581 + 128, full.clone()), (ids, "p1,p2".into(), 1));
        assert_eq!(run(580 + 128, full), (ids, "p1".into(), 2));

        // Identities go only when they alone are too much: session, then anonymous, then user.
        let none = String::new();
        assert_eq!(run(461 + 128, all(100)), (ids, none.clone(), 0));
        assert_eq!(
            run(460 + 128, all(100)),
            ([false, true, true], none.clone(), 1)
        );
        assert_eq!(run(512, all(200)), ([false, false, true], none.clone(), 2));
        let two = serde_json::json!({"event": "pay", "anon_id": id(150), "user_id": id(150)});
        assert_eq!(run(442 + 128, two), ([false, false, true], none.clone(), 1));
        let one = serde_json::json!({"event": "e".repeat(30), "user_id": id(256)});
        assert_eq!(run(512, one), ([false; 3], none, 1));
    }

    #[test]
    fn an_object_with_nothing_allowed_in_it_is_one_dropped_property() {
        let names =
            |of: &[&str]| -> Vec<Ident> { of.iter().map(|n| Ident::new(*n).unwrap()).collect() };
        let redactor =
            redactor("", None).with_property_allowlist(Ident::new("e").unwrap(), &names(&["a.b"]));
        let event = prepared(
            &redactor,
            serde_json::json!({"event": "e", "properties": {
                "a": {"b": 1, "c": 2},
                "other": {"x": 1, "y": 2, "z": 3},
                "empty": {},
            }}),
        );
        assert_eq!(
            Value::Object(event.properties),
            serde_json::json!({"a": {"b": 1}})
        );
        // `a.c`, `other` and `empty`.
        assert_eq!(
            event.warnings,
            warned(&[(WarningKind::PropertyNotAllowlisted, 3)])
        );
    }
}
