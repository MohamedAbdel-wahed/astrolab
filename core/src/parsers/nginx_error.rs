//! The nginx error-log parser (`nginx_error`).
//!
//! A record starts with `YYYY/MM/DD HH:MM:SS [level] `, then optionally `pid#tid: ` and
//! `*connection `, then free text, then, for most connection errors, the members nginx appends:
//! `, client: A, server: B, request: "…", subrequest: "…", upstream: "…", host: "…",
//! referrer: "…"`, each one but `client` and `server` optional.
//!
//! # Rules a reader must know
//!
//! * The time has no zone: it is read in the source's `timezone`, as the Laravel parser does it.
//! * Levels get Laravel's names (`warn` is `warning`, `crit` is `critical`, `emerg` is
//!   `emergency`), so that filters and colours agree. `channel` is `nginx`.
//! * Nothing in the line is escaped, and a client chooses the request, the host, the referrer and
//!   often a part of the message. So the members are read only when **exactly one**
//!   `, client: <address>, server: ` is in the record and what follows fits the shape to its end.
//!   With two, one is forged and nothing says which: the text stays whole and has no members.
//! * nginx cuts a line at 2048 bytes. A record that long may have lost its end, so it has no
//!   members either: what looks like them could be the client's.
//! * A record can go on over several lines (PHP's messages in FastCGI stderr). The members are
//!   then at the end of the last one. The `entries` operation joins them; a query reads one line
//!   at a time, so it sees the first line only, without members, and skips the others.
//! * Bytes that are not UTF-8 are replaced, not refused: nginx writes a client's bytes as they are.
use super::{
    LineParser, ParseStats,
    nginx::{NginxParser, split_request},
};
use crate::{
    Error,
    config::{EndpointFallback, EndpointRule, LogParser, SourceConfig},
    error::SpecIssue,
    timestamp::Timestamp,
};
use chrono::{LocalResult, NaiveDateTime, TimeZone};
use chrono_tz::Tz;
use std::net::IpAddr;

/// The fields a record exposes, in documentation order.
pub const FIELDS: [&str; 14] = [
    "ts", "level", "channel", "message", "ip", "server", "method", "path", "endpoint", "target",
    "protocol", "upstream", "host", "referer",
];

/// The `channel` of every record.
pub const CHANNEL: &str = "nginx";

/// nginx's `NGX_MAX_ERROR_STR` less the line end: a record this long may be cut.
pub const NGINX_LINE_BYTES: usize = 2047;

/// The longest address: an IPv6 one with an IPv4 tail.
const ADDRESS_BYTES: usize = 45;

/// The quoted members, in the order nginx writes them.
const QUOTED: [&str; 5] = ["request", "subrequest", "upstream", "host", "referrer"];

/// What the stream module writes after its members.
const STREAM_TAIL: &str = ", bytes from/to client:";

/// One record of the error log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NginxErrorRecord {
    /// Event time, UTC microseconds.
    pub ts: Timestamp,
    /// Laravel's name of the level.
    pub level: &'static str,
    /// The text without the appended members.
    pub message: String,
    /// The client's address.
    pub ip: Option<String>,
    /// The server name of the configuration.
    pub server: Option<String>,
    /// Request method.
    pub method: Option<String>,
    /// Request target including any query string.
    pub target: Option<String>,
    /// `target` without the query string.
    pub path: Option<String>,
    /// Derived from the path by the source's endpoint rules.
    pub endpoint: Option<String>,
    /// Protocol, e.g. `HTTP/1.1`.
    pub protocol: Option<String>,
    /// Where nginx was sending the request.
    pub upstream: Option<String>,
    /// The `Host` header.
    pub host: Option<String>,
    /// The `Referer` header.
    pub referer: Option<String>,
}

/// What the start of a record says.
pub(crate) struct Header {
    pub ts: Timestamp,
    pub level: &'static str,
    /// Where the text starts, past the process and the connection.
    pub body: usize,
}

/// Parser for nginx's error log.
#[derive(Debug, Clone)]
pub struct NginxErrorParser {
    zone: Tz,
    /// Only for its endpoint rules, which are the access log's.
    endpoints: NginxParser,
}
impl NginxErrorParser {
    /// `timezone` is an IANA name; the rules name endpoints as for the access log.
    pub fn new(
        timezone: &str,
        rules: Vec<EndpointRule>,
        fallback: EndpointFallback,
    ) -> Result<Self, Error> {
        let zone: Tz = timezone.parse().map_err(|_| Error::SpecInvalid {
            issue: SpecIssue::Timezone,
        })?;
        Ok(Self {
            zone,
            endpoints: NginxParser::new(rules, fallback)?,
        })
    }

    /// Builds the parser a configured `nginx_error` log source describes.
    pub fn from_source(source: &SourceConfig) -> Result<Self, Error> {
        match source {
            SourceConfig::Logs {
                parser: LogParser::NginxError,
                timezone,
                endpoint_rules,
                unmatched_endpoint,
                ..
            } => Self::new(timezone, endpoint_rules.clone(), *unmatched_endpoint),
            _ => Err(Error::SpecInvalid {
                issue: SpecIssue::Configuration,
            }),
        }
    }

    /// Reads `<date> <time> [<level>] `, which is what makes a line start a record.
    pub(crate) fn header(&self, text: &str) -> Option<Header> {
        let ts = self.datetime(text.get(..19)?)?;
        let rest = text.get(19..)?.strip_prefix(" [")?;
        let (name, rest) = rest.split_at_checked(rest.bytes().take(8).position(|b| b == b']')?)?;
        let level = match name {
            "debug" => "debug",
            "info" => "info",
            "notice" => "notice",
            "warn" => "warning",
            "error" => "error",
            "crit" => "critical",
            "alert" => "alert",
            "emerg" => "emergency",
            _ => return None,
        };
        let rest = rest.strip_prefix("] ")?;
        let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        let rest = rest
            .split_once(": ")
            .filter(|(id, _)| {
                id.split_once('#')
                    .is_some_and(|(p, t)| digits(p) && digits(t))
            })
            .map_or(rest, |(_, after)| after);
        let rest = rest
            .strip_prefix('*')
            .and_then(|r| r.split_once(' '))
            .filter(|(n, _)| digits(n))
            .map_or(rest, |(_, after)| after);
        Some(Header {
            ts,
            level,
            body: text.len() - rest.len(),
        })
    }

    fn datetime(&self, text: &str) -> Option<Timestamp> {
        let naive = NaiveDateTime::parse_from_str(text, "%Y/%m/%d %H:%M:%S").ok()?;
        let local = match self.zone.from_local_datetime(&naive) {
            LocalResult::Single(t) => t,
            LocalResult::Ambiguous(earlier, _) => earlier,
            LocalResult::None => return None,
        };
        Timestamp::from_micros(local.timestamp_micros()).ok()
    }

    /// The record that `text`, one line or several, holds. `whole` is `false` when the end of the
    /// record is not in `text`; `bytes` is its length in the file.
    pub(crate) fn record(&self, text: &str, bytes: usize, whole: bool) -> Option<NginxErrorRecord> {
        let head = self.header(text)?;
        let body = text.get(head.body..)?.trim_end();
        let found = (whole && bytes < NGINX_LINE_BYTES)
            .then(|| members(body))
            .flatten();
        let (message, found) = match found {
            Some((at, found)) => (body.get(..at)?, found),
            None => (body, Members::default()),
        };
        let [request, _, upstream, host, referer] = found.quoted;
        let (method, target, protocol) = match request.and_then(split_request) {
            Some((m, t, p)) => (Some(m), Some(t), Some(p)),
            None => (None, None, None),
        };
        let path = target.map(|t| t.split_once('?').map_or(t, |(path, _)| path));
        let own = |s: Option<&str>| s.filter(|s| !s.is_empty()).map(str::to_owned);
        Some(NginxErrorRecord {
            ts: head.ts,
            level: head.level,
            message: message.to_owned(),
            ip: own(found.ip),
            server: own(found.server),
            method: own(method),
            target: own(target),
            path: own(path),
            endpoint: path.map(|p| self.endpoints.endpoint_for(p)),
            protocol: own(protocol),
            upstream: own(upstream),
            host: own(host),
            referer: own(referer),
        })
    }
}

impl LineParser for NginxErrorParser {
    type Record = NginxErrorRecord;
    fn parse_line(
        &self,
        line: &[u8],
        _: &mut ParseStats,
    ) -> Result<Option<NginxErrorRecord>, Error> {
        if line.contains(&0) {
            return Ok(None);
        }
        Ok(self.record(&String::from_utf8_lossy(line), line.len(), true))
    }
}

#[derive(Default)]
struct Members<'a> {
    ip: Option<&'a str>,
    server: Option<&'a str>,
    /// In the order of [`QUOTED`].
    quoted: [Option<&'a str>; 5],
}

/// Where the appended members start and what they say; `None` when there are none, or when it
/// cannot be told which text is nginx's.
fn members(body: &str) -> Option<(usize, Members<'_>)> {
    // Each look is bounded, so a flood of marks stays linear.
    let mut marks = body.match_indices(", client: ").filter_map(|(at, mark)| {
        let rest = body.get(at + mark.len()..)?;
        let end = rest
            .bytes()
            .take(ADDRESS_BYTES + 1)
            .position(|b| b == b',')?;
        let address = rest.get(..end)?;
        let known = address == "unix:" || address.parse::<IpAddr>().is_ok();
        let after = rest.get(end..)?.strip_prefix(", server: ")?;
        known.then_some((at, address, after))
    });
    let (at, address, after) = marks.next()?;
    if marks.next().is_some() {
        return None;
    }
    let (server, mut rest) = after.split_at(after.find(", ").unwrap_or(after.len()));
    // A server name has neither: this is text that goes on after a forged mark.
    if server.contains(['"', ' ']) {
        return None;
    }
    let mut out = Members {
        ip: (address != "unix:").then_some(address),
        server: Some(server),
        quoted: [None; 5],
    };
    for (i, (name, slot)) in QUOTED.iter().zip(&mut out.quoted).enumerate() {
        let Some(value) = rest
            .strip_prefix(", ")
            .and_then(|r| r.strip_prefix(name))
            .and_then(|r| r.strip_prefix(": \""))
        else {
            continue;
        };
        // The value ends where a later member starts, or with the record. The referrer is the
        // last one, so whatever it holds is its own.
        let later = QUOTED.get(i + 1..).unwrap_or(&[]);
        let end = later
            .iter()
            .map(|next| format!("\", {next}: \""))
            .chain((!later.is_empty()).then(|| format!("\"{STREAM_TAIL}")))
            .filter_map(|mark| value.find(&mark))
            .min()
            .or_else(|| value.strip_suffix('"').map(str::len))?;
        *slot = value.get(..end);
        rest = value.get(end + 1..)?;
    }
    (rest.is_empty() || rest.starts_with(STREAM_TAIL)).then_some((at, out))
}

#[cfg(test)]
mod tests {
    use super::*;

    const REFUSED: &str = r#"2026/12/24 10:07:58 [error] 1234#1234: *56 connect() failed (111: Connection refused) while connecting to upstream, client: 203.0.113.20, server: shop.test, request: "POST /checkout HTTP/1.1", upstream: "fastcgi://127.0.0.1:9000", host: "shop.test", referrer: "https://shop.test/cart""#;

    fn parser(zone: &str) -> NginxErrorParser {
        NginxErrorParser::new(zone, Vec::new(), EndpointFallback::Path).unwrap()
    }
    fn read(line: &str) -> NginxErrorRecord {
        parser("UTC")
            .parse_line(line.as_bytes(), &mut ParseStats::default())
            .unwrap()
            .unwrap()
    }
    fn line(rest: &str) -> String {
        format!("2026/12/24 10:07:58 [error] 1#1: *2 {rest}")
    }

    #[test]
    fn every_member_of_a_full_line() {
        let r = read(REFUSED);
        assert_eq!(r.ts.to_string(), "2026-12-24T10:07:58Z");
        assert_eq!(r.level, "error");
        assert_eq!(
            r.message,
            "connect() failed (111: Connection refused) while connecting to upstream"
        );
        let got = [
            r.ip, r.server, r.method, r.target, r.path, r.endpoint, r.protocol, r.upstream, r.host,
            r.referer,
        ];
        let want = [
            "203.0.113.20",
            "shop.test",
            "POST",
            "/checkout",
            "/checkout",
            "/checkout",
            "HTTP/1.1",
            "fastcgi://127.0.0.1:9000",
            "shop.test",
            "https://shop.test/cart",
        ];
        assert_eq!(got.map(Option::unwrap), want);
    }

    #[test]
    fn levels_get_laravels_names() {
        for (nginx, ours) in [
            ("debug", "debug"),
            ("info", "info"),
            ("notice", "notice"),
            ("warn", "warning"),
            ("error", "error"),
            ("crit", "critical"),
            ("alert", "alert"),
            ("emerg", "emergency"),
        ] {
            let r = read(&format!("2026/12/24 10:07:58 [{nginx}] 1#1: x"));
            assert_eq!((r.level, r.message.as_str()), (ours, "x"));
        }
    }

    #[test]
    fn lines_without_process_connection_or_members() {
        for (text, message) in [
            (
                "2026/12/24 10:07:58 [notice] using the \"epoll\" event method",
                "using the \"epoll\" event method",
            ),
            (
                "2026/12/24 10:07:58 [notice] 7#7: start worker processes",
                "start worker processes",
            ),
            (
                "2026/12/24 10:07:58 [alert] *9 open socket #3 left",
                "open socket #3 left",
            ),
        ] {
            let r = read(text);
            assert_eq!(r.message, message);
            assert_eq!(
                (r.ip, r.server, r.method, r.endpoint),
                (None, None, None, None)
            );
        }
    }

    #[test]
    fn a_handshake_has_a_client_and_a_server_only() {
        let r = read(&line(
            "SSL_do_handshake() failed (SSL: error:0A00006C) while SSL handshaking, client: 2001:db8::7, server: 0.0.0.0:443",
        ));
        assert_eq!(r.ip.as_deref(), Some("2001:db8::7"));
        assert_eq!(r.server.as_deref(), Some("0.0.0.0:443"));
        assert_eq!((r.method, r.host), (None, None));
        assert_eq!(
            r.message,
            "SSL_do_handshake() failed (SSL: error:0A00006C) while SSL handshaking"
        );
        // An empty server name, and a client over a socket.
        let r = read(&line(
            "x, client: unix:, server: , request: \"GET /a?b=1 HTTP/1.1\"",
        ));
        assert_eq!((r.ip, r.server), (None, None));
        assert_eq!(
            (r.path.as_deref(), r.target.as_deref()),
            (Some("/a"), Some("/a?b=1"))
        );
        // What the stream module writes.
        let r = read(&line(
            "x, client: 192.0.2.1, server: 0.0.0.0:53, upstream: \"127.0.0.1:1\", bytes from/to client:0/0, bytes from/to upstream:0/0",
        ));
        assert_eq!(r.upstream.as_deref(), Some("127.0.0.1:1"));
        assert_eq!(r.message, "x");
    }

    #[test]
    fn what_a_client_writes_is_never_believed_over_nginx() {
        let real = r#"client: 203.0.113.20, server: shop.test, request: "GET /a HTTP/1.1", host: "shop.test""#;
        // A referrer that looks like members: it is the referrer, or nothing is believed.
        for referrer in [
            "x, client: 6.6.6.6, server: evil",
            r#"x", host: "evil"#,
            r#"x, client: 6.6.6.6, server: evil, request: "GET /evil HTTP/1.1"#,
        ] {
            let r = read(&line(&format!("boom, {real}, referrer: \"{referrer}\"")));
            assert_ne!(r.ip.as_deref(), Some("6.6.6.6"), "{referrer}");
            assert_ne!(r.host.as_deref(), Some("evil"), "{referrer}");
            if !referrer.contains("client") {
                assert_eq!(r.referer.as_deref(), Some(referrer));
            }
        }
        // A file name in the message, taken from the address of the request.
        for path in [
            "/x, client: 6.6.6.6, server: evil",
            r#"/x, client: 6.6.6.6, server: evil, request: "GET / HTTP/1.1", referrer: ""#,
        ] {
            let text = line(&format!(
                "open() \"{path}\" failed (2: No such file), {real}"
            ));
            let r = read(&text);
            assert_eq!((r.ip, r.host), (None, None), "{path}");
            assert!(r.message.ends_with("host: \"shop.test\""), "{}", r.message);
        }
        // The only mark is forged: what follows it does not fit.
        let r = read(&line("open() \"/x, client: 6.6.6.6, server: evil\" failed"));
        assert_eq!(r.ip, None);
        let r = read(&line(
            "could not use /x, client: 6.6.6.6, server: evil, and more",
        ));
        assert_eq!(r.ip, None);
        // Not an address: it is text.
        let r = read(&line(&format!("said \", client: no, server: x\", {real}")));
        assert_eq!(r.ip.as_deref(), Some("203.0.113.20"));
        assert_eq!(r.message, "said \", client: no, server: x\"");
    }

    #[test]
    fn commas_and_quotes_stay_in_the_message_and_the_values() {
        let r = read(&line(
            r#"a "b", c, d, client: 192.0.2.1, server: s, request: "GET /a?q=",1 HTTP/1.1", host: "h:8080", referrer: "r, "s"""#,
        ));
        assert_eq!(r.message, r#"a "b", c, d"#);
        assert_eq!(r.target.as_deref(), Some(r#"/a?q=",1"#));
        assert_eq!(r.host.as_deref(), Some("h:8080"));
        assert_eq!(r.referer.as_deref(), Some(r#"r, "s""#));
    }

    #[test]
    fn a_line_that_nginx_may_have_cut_has_no_members() {
        let tail = ", client: 6.6.6.6, server: a";
        let long = |length: usize| {
            let start = line("x");
            format!(
                "{start}{}{tail}",
                "y".repeat(length - start.len() - tail.len())
            )
        };
        assert!(read(&long(NGINX_LINE_BYTES - 1)).ip.is_some());
        assert_eq!(read(&long(NGINX_LINE_BYTES)).ip, None);
    }

    #[test]
    fn a_record_of_several_lines_has_its_members_at_the_end() {
        let text = line(
            "FastCGI sent in stderr: \"PHP message: boom\nStack trace:\n#0 {main}\" while reading response header from upstream, client: 192.0.2.1, server: s",
        );
        let r = parser("UTC").record(&text, text.len(), true).unwrap();
        assert_eq!(r.ip.as_deref(), Some("192.0.2.1"));
        assert_eq!(r.message.lines().count(), 3);
        let r = parser("UTC").record(&text, text.len(), false).unwrap();
        assert_eq!(r.ip, None);
    }

    #[test]
    fn the_zone_gaps_and_folds() {
        let at = |zone, time: &str| {
            parser(zone)
                .header(&format!("{time} [error] x"))
                .map(|h| h.ts.to_string())
        };
        let ny = "America/New_York";
        assert_eq!(
            at("Africa/Cairo", "2026/12/24 10:07:58").unwrap(),
            "2026-12-24T08:07:58Z"
        );
        assert_eq!(at(ny, "2026/03/08 02:30:00"), None);
        assert_eq!(
            at(ny, "2026/11/01 01:30:00").unwrap(),
            "2026-11-01T05:30:00Z"
        );
        assert!(NginxErrorParser::new("No/Zone", Vec::new(), EndpointFallback::Path).is_err());
    }

    #[test]
    fn other_lines_are_no_records() {
        for text in [
            "",
            "#0 {main}",
            "2026/12/24 10:07:58",
            "2026/12/24 10:07:58 [fatal] x",
            "2026/12/24 10:07:58 [error]x",
            "2026-12-24 10:07:58 [error] x",
            "nginx: [emerg] bind() failed",
            "2026/12/24 10:07:5\u{e9} [error] x",
        ] {
            assert!(parser("UTC").header(text).is_none(), "{text:?}");
        }
    }

    #[test]
    fn a_flood_of_marks_stays_fast() {
        let text = line(&", client: ".repeat(200_000));
        assert!(parser("UTC").record(&text, 100, true).unwrap().ip.is_none());
    }
}
