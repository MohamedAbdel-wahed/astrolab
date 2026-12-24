//! Line-oriented source parsers: nginx access and error logs, Laravel logs, JSON lines, and the NDJSON event reader.
//!
//! Every parser here obeys the same contract (`docs/security-and-limits.md` section 12):
//!
//! * **Never panic on arbitrary bytes.** Invalid UTF-8, embedded NULs, absurdly nested JSON and
//!   truncated records all end in a skipped line, never a panic. Nothing here indexes a slice
//!   without bounds-checking or does unchecked arithmetic on input-derived values.
//! * **A malformed record is skipped and counted, and parsing continues.** It never aborts the
//!   report and never yields a partial row: a record is either fully parsed or absent.
//! * **`max_record_bytes` is enforced before the record is allocated.** [`LineReader`] keeps at
//!   most `max_record_bytes` of the current line; the remainder of an over-long line is streamed
//!   through a fixed buffer and discarded. A single unterminated multi-gigabyte line therefore
//!   costs one fixed buffer plus at most `max_record_bytes`, not its own length.
//! * **`rows_scanned + skipped_lines == lines read`** (semantics section 2). Every line is exactly
//!   one of the two. A blank line is a malformed record and is skipped.
//!
//! The only error a parser returns is [`Error::MoneyMustBeMinorUnits`], raised under
//! `on_invalid_money = "error"` (section 11), because that policy exists to fail a report loudly.
//! I/O failures map to [`Error::IoError`] carrying the source name only.
//!
//! A "line" is the bytes up to a `\n`; one trailing `\r` is removed. A final unterminated
//! fragment counts as a line if non-empty.
use crate::{Error, error::IoKind, spec::Ident, timestamp::Timestamp};
use serde_json::{Map, Value};
use std::io::Read;

pub mod jsonl;
pub mod laravel;
pub mod ndjson;
pub mod nginx;
pub mod nginx_error;

pub use crate::redact::MoneyPolicy;

/// Counters a parse produces. They are what `meta.rows_scanned` / `meta.skipped_lines` and the
/// money warnings are built from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ParseStats {
    /// Records parsed successfully and handed to the sink.
    pub rows_scanned: u64,
    /// Lines that were not turned into a record: malformed, over-long, blank, or dropped by
    /// `on_invalid_money = "skip_record"`.
    pub skipped_lines: u64,
    /// Of `skipped_lines`, how many were dropped by `on_invalid_money = "skip_record"`.
    pub money_skipped: u64,
    /// Money values replaced by null under `on_invalid_money = "null"`.
    pub money_nulled: u64,
    /// Of `skipped_lines`, how many exceeded `max_record_bytes`.
    pub oversize_lines: u64,
}
impl ParseStats {
    /// Lines read: `rows_scanned + skipped_lines`.
    pub fn lines_read(&self) -> u64 {
        self.rows_scanned.saturating_add(self.skipped_lines)
    }
}

/// A parser for one line of one format.
pub trait LineParser {
    /// The fully parsed record.
    type Record;
    /// Parses one line (without its terminator). `Ok(None)` means the line is skipped. May bump
    /// `stats.money_skipped` / `stats.money_nulled`. `Err` is only the fail-loudly money policy.
    fn parse_line(
        &self,
        line: &[u8],
        stats: &mut ParseStats,
    ) -> Result<Option<Self::Record>, Error>;
}

/// One line from a [`LineReader`].
#[derive(Debug, PartialEq, Eq)]
pub enum Line<'a> {
    /// A complete line within `max_record_bytes`.
    Text(&'a [u8]),
    /// A line longer than `max_record_bytes`. Its bytes were discarded, not buffered.
    TooLong,
}

const CHUNK: usize = 64 * 1024;

/// A bounded line splitter over any [`Read`].
///
/// Unlike `BufRead::read_until`, which grows its buffer to the length of the line, this never
/// holds more than `max_record_bytes` of a line.
pub struct LineReader<R: Read> {
    inner: R,
    chunk: Vec<u8>,
    pos: usize,
    filled: usize,
    max: usize,
    line: Vec<u8>,
    discarding: bool,
    emitted: bool,
    eof: bool,
}
impl<R: Read> LineReader<R> {
    /// Wraps `inner`. A `max_record_bytes` that does not fit `usize` is clamped.
    pub fn new(inner: R, max_record_bytes: u64) -> Self {
        Self {
            inner,
            chunk: vec![0; CHUNK],
            pos: 0,
            filled: 0,
            max: usize::try_from(max_record_bytes).unwrap_or(usize::MAX),
            line: Vec::new(),
            discarding: false,
            emitted: false,
            eof: false,
        }
    }

    /// The next line, or `None` at end of input.
    pub fn next_line(&mut self) -> std::io::Result<Option<Line<'_>>> {
        if self.emitted {
            self.line.clear();
            self.emitted = false;
        }
        loop {
            if self.pos >= self.filled && !self.eof {
                self.pos = 0;
                self.filled = 0;
                loop {
                    match self.inner.read(&mut self.chunk) {
                        Ok(0) => {
                            self.eof = true;
                            break;
                        }
                        Ok(n) => {
                            self.filled = n.min(self.chunk.len());
                            break;
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                        Err(e) => return Err(e),
                    }
                }
            }
            if self.pos >= self.filled {
                // End of input.
                if self.discarding {
                    self.discarding = false;
                    return Ok(Some(Line::TooLong));
                }
                if self.line.is_empty() {
                    return Ok(None);
                }
                return Ok(Some(self.finish_line()));
            }
            let available = self.chunk.get(self.pos..self.filled).unwrap_or(&[]);
            let newline = available.iter().position(|&b| b == b'\n');
            let take = newline.unwrap_or(available.len());
            if self.discarding {
                self.pos += take + usize::from(newline.is_some());
                if newline.is_some() {
                    self.discarding = false;
                    return Ok(Some(Line::TooLong));
                }
                continue;
            }
            if self.line.len().saturating_add(take) > self.max {
                // Over the cap: free what was buffered and stream the rest away.
                self.line = Vec::new();
                self.discarding = true;
                self.pos += take + usize::from(newline.is_some());
                if newline.is_some() {
                    self.discarding = false;
                    return Ok(Some(Line::TooLong));
                }
                continue;
            }
            self.line.extend_from_slice(&available[..take]);
            self.pos += take + usize::from(newline.is_some());
            if newline.is_some() {
                return Ok(Some(self.finish_line()));
            }
        }
    }

    fn finish_line(&mut self) -> Line<'_> {
        self.emitted = true;
        if self.line.last() == Some(&b'\r') {
            self.line.pop();
        }
        Line::Text(&self.line)
    }
}

/// Reads `reader` line by line, parsing each with `parser` and passing every record to `sink`.
///
/// `source` is only used to label an I/O failure. This is the single loop all four formats share,
/// so the `rows_scanned + skipped_lines == lines read` invariant is established once.
pub fn parse_reader<R: Read, P: LineParser>(
    source: &Ident,
    reader: R,
    parser: &P,
    max_record_bytes: u64,
    mut sink: impl FnMut(P::Record),
) -> Result<ParseStats, Error> {
    let mut lines = LineReader::new(reader, max_record_bytes);
    let mut stats = ParseStats::default();
    loop {
        let next = lines.next_line().map_err(|e| Error::IoError {
            source: source.clone(),
            kind: IoKind::from(e.kind()),
        })?;
        match next {
            None => return Ok(stats),
            Some(Line::TooLong) => {
                stats.skipped_lines += 1;
                stats.oversize_lines += 1;
            }
            Some(Line::Text(line)) => match parser.parse_line(line, &mut stats)? {
                Some(record) => {
                    stats.rows_scanned += 1;
                    sink(record);
                }
                None => stats.skipped_lines += 1,
            },
        }
    }
}

/// Convenience over a byte slice. Used by tests and the fuzz targets; `source` is fixed.
pub fn parse_bytes<P: LineParser>(
    data: &[u8],
    parser: &P,
    max_record_bytes: u64,
    sink: impl FnMut(P::Record),
) -> Result<ParseStats, Error> {
    let source = Ident::new("fuzz").map_err(|_| Error::EngineUnavailable)?;
    parse_reader(&source, data, parser, max_record_bytes, sink)
}

/// The number of lines in `data` by the definition used here: `\n`-terminated lines, plus a final
/// non-empty unterminated fragment. The independent oracle the invariant tests compare against.
pub fn count_lines(data: &[u8]) -> u64 {
    let newlines = data.iter().filter(|&&b| b == b'\n').count() as u64;
    let tail = data.last().is_some_and(|&b| b != b'\n');
    newlines + u64::from(tail)
}

/// A parsed application-log record, shared by the `laravel` and `jsonl` parsers so one report
/// works across ecosystems (semantics section 8).
#[derive(Debug, Clone, PartialEq)]
pub struct LogRecord {
    /// Event time, canonical `i64` microseconds UTC.
    pub ts: Timestamp,
    /// Severity, as the log wrote it. Always present for `laravel`.
    pub level: Option<String>,
    /// Logging channel (`production`, `local`, ...). Always present for `laravel`.
    pub channel: Option<String>,
    /// Message text.
    pub message: Option<String>,
    /// Nested structured context, walked by a dotted name (`context.outcome`).
    pub context: Option<Value>,
    /// For `jsonl`: every top-level field that was not mapped to one of the names above. Empty
    /// for `laravel`.
    pub fields: Map<String, Value>,
}
impl LogRecord {
    /// Applies the money policy to the record's resolvable fields (`context...` and any extra
    /// field). Returns `Ok(false)` if the record must be skipped.
    pub(crate) fn apply_money(
        &mut self,
        policy: &MoneyPolicy,
        stats: &mut ParseStats,
    ) -> Result<bool, Error> {
        if policy.is_empty() {
            return Ok(true);
        }
        let mut view = std::mem::take(&mut self.fields);
        if let Some(context) = self.context.take() {
            view.insert("context".to_owned(), context);
        }
        let outcome = policy.check(&mut view);
        self.context = view.remove("context");
        self.fields = view;
        match outcome? {
            crate::redact::MoneyCheck::Clean => Ok(true),
            crate::redact::MoneyCheck::Nulled(n) => {
                stats.money_nulled += u64::from(n);
                Ok(true)
            }
            crate::redact::MoneyCheck::Skip => {
                stats.money_skipped += 1;
                Ok(false)
            }
        }
    }
}

/// A line must be valid UTF-8 and free of NUL to be a text record.
pub(crate) fn text_line(line: &[u8]) -> Option<&str> {
    if line.contains(&0) {
        return None;
    }
    std::str::from_utf8(line).ok()
}

/// Reads an optional string member. Absent or null is `None`; any other type is a malformed
/// record, signalled by `Err(())`.
pub(crate) fn optional_string(
    map: &mut Map<String, Value>,
    key: &str,
) -> Result<Option<String>, ()> {
    match map.remove(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s)),
        Some(_) => Err(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Echo;
    impl LineParser for Echo {
        type Record = Vec<u8>;
        fn parse_line(&self, line: &[u8], _: &mut ParseStats) -> Result<Option<Vec<u8>>, Error> {
            Ok((!line.is_empty()).then(|| line.to_vec()))
        }
    }

    fn run(data: &[u8], max: u64) -> (Vec<Vec<u8>>, ParseStats) {
        let mut out = Vec::new();
        let stats = parse_bytes(data, &Echo, max, |r| out.push(r)).unwrap();
        (out, stats)
    }

    #[test]
    fn every_parser_builds_from_the_documented_default_sources() {
        let config = crate::config::Config::default();
        let get = |name: &str| &config.sources[&Ident::new(name).unwrap()];
        assert!(nginx::NginxParser::from_source(get("nginx")).is_ok());
        assert!(laravel::LaravelParser::from_source(get("app_log")).is_ok());
        assert!(
            jsonl::JsonlParser::from_source(get("app_log"), jsonl::JsonlFieldMap::default())
                .is_err(),
            "app_log is a laravel source, not jsonl"
        );
        // A source of the wrong parser kind is refused, never silently mis-parsed.
        assert!(nginx::NginxParser::from_source(get("app_log")).is_err());
        assert!(laravel::LaravelParser::from_source(get("nginx")).is_err());
    }

    #[test]
    fn splits_lines_and_strips_cr() {
        let (rows, stats) = run(b"a\r\nb\n\nc", 100);
        assert_eq!(rows, vec![b"a".to_vec(), b"b".to_vec(), b"c".to_vec()]);
        assert_eq!((stats.rows_scanned, stats.skipped_lines), (3, 1));
        assert_eq!(stats.lines_read(), count_lines(b"a\r\nb\n\nc"));
    }

    #[test]
    fn oversize_line_is_skipped_and_the_next_survives() {
        let mut data = vec![b'x'; 300_000];
        data.extend_from_slice(b"\nok\n");
        let (rows, stats) = run(&data, 1000);
        assert_eq!(rows, vec![b"ok".to_vec()]);
        assert_eq!(
            (
                stats.rows_scanned,
                stats.skipped_lines,
                stats.oversize_lines
            ),
            (1, 1, 1)
        );
    }

    #[test]
    fn boundary_is_inclusive() {
        let (rows, _) = run(b"abcd\nabcde\n", 4);
        assert_eq!(rows, vec![b"abcd".to_vec()]);
    }

    #[test]
    fn unterminated_overlong_tail_is_counted_once() {
        let data = vec![b'z'; 5000];
        let (rows, stats) = run(&data, 10);
        assert!(rows.is_empty());
        assert_eq!(
            (stats.skipped_lines, stats.lines_read()),
            (1, count_lines(&data))
        );
    }

    /// A reader that yields an endless run of one byte with no newline, then counts how much was
    /// pulled. Proves the cap holds against an unbounded line without allocating it.
    struct Endless {
        remaining: u64,
    }
    impl Read for Endless {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = (buf.len() as u64).min(self.remaining) as usize;
            buf[..n].fill(b'a');
            self.remaining -= n as u64;
            Ok(n)
        }
    }

    #[test]
    fn multi_gigabyte_unterminated_line_is_not_buffered() {
        // 512 MiB streamed through; if it were buffered this test would exhaust memory.
        let source = Ident::new("big").unwrap();
        let stats = parse_reader(
            &source,
            Endless {
                remaining: 512 * 1024 * 1024,
            },
            &Echo,
            1_048_576,
            |_| panic!("no record may be produced"),
        )
        .unwrap();
        assert_eq!((stats.rows_scanned, stats.skipped_lines), (0, 1));
    }
}
