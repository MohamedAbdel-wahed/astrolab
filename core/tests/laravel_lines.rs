//! Which lines the Laravel log parser accepts, and what it takes for the context.
use astrolab::parsers::{
    LineParser, LogRecord, MoneyPolicy, ParseStats,
    laravel::{LaravelParser, MAX_CONTEXT_CANDIDATES},
};
use serde_json::json;

fn parse(rest: &str) -> Option<LogRecord> {
    let line = format!("[2026-12-04 09:30:17] {rest}");
    LaravelParser::new("UTC", MoneyPolicy::none())
        .unwrap()
        .parse_line(line.as_bytes(), &mut ParseStats::default())
        .unwrap()
}

#[test]
fn the_level_colon_is_followed_by_a_space_or_nothing() {
    assert!(parse("local.INFO:nospace").is_none());
    assert_eq!(parse("local.INFO:").unwrap().message.as_deref(), Some(""));
}

#[test]
fn channel_and_level_are_checked() {
    let long_channel = "c".repeat(64);
    let long_level = "L".repeat(16);
    assert!(parse(&format!("{long_channel}.{long_level}: m")).is_some());
    for head in [
        ".INFO".to_owned(),
        format!("c{long_channel}.INFO"),
        "a b.INFO".to_owned(),
        "local.".to_owned(),
        format!("local.L{long_level}"),
        "local.INF0".to_owned(),
    ] {
        assert!(parse(&format!("{head}: m")).is_none(), "{head}");
    }
}

#[test]
fn only_a_brace_or_bracket_starts_the_context() {
    let record = parse("local.INFO: took 5").unwrap();
    assert_eq!(record.message.as_deref(), Some("took 5"));
    assert_eq!(record.context, None);
    let record = parse(r#"local.INFO: took {"ms":5}"#).unwrap();
    assert_eq!(record.message.as_deref(), Some("took"));
    assert_eq!(record.context, Some(json!({"ms":5})));
    // ...and only at the start of the message or after a space.
    let record = parse(r#"local.INFO: {"ms":5}"#).unwrap();
    assert_eq!(record.context, Some(json!({"ms":5})));
    let record = parse(r#"local.INFO: took{"ms":5}"#).unwrap();
    assert_eq!(record.context, None);
}

#[test]
fn an_empty_context_is_none_and_a_filled_one_is_kept() {
    assert_eq!(parse("local.INFO: m {} []").unwrap().context, None);
    assert_eq!(parse("local.INFO: m [] []").unwrap().context, None);
    assert_eq!(
        parse("local.INFO: m [1]").unwrap().context,
        Some(json!([1]))
    );
}

#[test]
fn the_search_for_a_context_stops_after_the_documented_number_of_candidates() {
    let context = r#"{"a":1}"#;
    let last = format!(
        "local.INFO: {}{context}",
        "{ ".repeat(MAX_CONTEXT_CANDIDATES - 1)
    );
    assert_eq!(parse(&last).unwrap().context, Some(json!({"a":1})));
    let beyond = format!(
        "local.INFO: {}{context}",
        "{ ".repeat(MAX_CONTEXT_CANDIDATES)
    );
    assert_eq!(parse(&beyond).unwrap().context, None);
}
