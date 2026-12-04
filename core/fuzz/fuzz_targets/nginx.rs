//! Fuzz target: the nginx parser must never panic on arbitrary bytes and must keep
//! `rows_scanned + skipped_lines == lines read` (docs/security-and-limits.md section 12).
//! The first two input bytes choose `max_record_bytes` so the size-cap boundary is explored too.
#![no_main]
use astrolab::parsers::{count_lines, nginx::NginxParser, parse_bytes};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|input: &[u8]| {
    let (cap, data) = match input {
        [a, b, rest @ ..] => (u64::from(u16::from_le_bytes([*a, *b])), rest),
        _ => (1_048_576, input),
    };
    let parser = NginxParser::new(Vec::new(), astrolab::config::EndpointFallback::Other)
        .expect("default format compiles");
    let stats = match parse_bytes(data, &parser, cap, |_| {}) {
        Ok(stats) => stats,
        Err(_) => return, // only the fail-loudly money policy can error, and none is configured
    };
    assert_eq!(stats.rows_scanned + stats.skipped_lines, count_lines(data));
    assert!(stats.oversize_lines <= stats.skipped_lines);
});
