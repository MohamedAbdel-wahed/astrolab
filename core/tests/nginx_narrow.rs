//! The narrow nginx parse against the full one, and both against a plain reference written here
//! from semantics section 8 (with `str::find` and chrono, none of the parser's own pieces).
use astrolab::{
    config::{Config, EndpointFallback, EndpointRule, IpStrategy},
    parsers::{
        LineParser, ParseStats,
        nginx::{CANONICAL_FIELDS, COMBINED_REQUEST_TIME, NarrowNginx, NginxParser},
    },
    redact::Redactor,
    spec::Ident,
};
use proptest::prelude::*;
use serde_json::{Map, Value, json};

const FORMATS: [&str; 5] = [
    COMBINED_REQUEST_TIME,
    r#"$remote_addr [$time_local] "$request" $status $upstream_response_time rt=$request_time"#,
    "[$time_local] $request",
    "x[$time_local]|$request|$status|",
    "$remote_user → $time_local ‖ $request ‖‖ $body_bytes_sent ‖ $http_referer",
];
const TEMPLATES: [&str; 3] = ["/users/:id", "/orders/:id/items/:item_id", "/"];

fn rules() -> Vec<EndpointRule> {
    TEMPLATES
        .iter()
        .map(|t| serde_json::from_value(json!({ "match": t })).unwrap())
        .collect()
}
fn fallback(path: bool) -> EndpointFallback {
    if path {
        EndpointFallback::Path
    } else {
        EndpointFallback::Other
    }
}
fn parser(format: &str, path: bool) -> NginxParser {
    NginxParser::with_format(format, rules(), fallback(path)).unwrap()
}
fn redacting(format: &str, strategy: IpStrategy) -> NginxParser {
    let mut config = Config::default();
    config.ingest.privacy.ip_strategy = strategy;
    parser(format, false).with_ip_redaction(Redactor::new(&config, "events", None).unwrap())
}
fn idents(names: &[&str]) -> Vec<Ident> {
    names.iter().map(|n| Ident::new(*n).unwrap()).collect()
}
fn full(parser: &NginxParser, line: &str) -> Option<(i64, Map<String, Value>)> {
    parser
        .parse_line(line.as_bytes(), &mut ParseStats::default())
        .unwrap()
        .map(|r| (r.time_local.micros(), r.to_json_map()))
}

// ------------------------------------------------------------------------------ the reference

fn time(text: &str) -> Option<i64> {
    let parsed = chrono::DateTime::parse_from_str(text, "%d/%b/%Y:%H:%M:%S %z").ok()?;
    let micros = parsed.timestamp_micros();
    astrolab::timestamp::Timestamp::from_micros(micros)
        .ok()
        .map(|_| micros)
}

fn endpoint(path: &str, raw: bool) -> String {
    let segments: Vec<&str> = match path.strip_prefix('/') {
        Some("") => Vec::new(),
        Some(rest) => rest.split('/').collect(),
        None => return unmatched(path, raw),
    };
    for template in TEMPLATES {
        let wanted: Vec<&str> = template.split('/').filter(|s| !s.is_empty()).collect();
        if wanted.len() == segments.len()
            && wanted
                .iter()
                .zip(&segments)
                .all(|(w, s)| w == s || (w.starts_with(':') && !s.is_empty()))
        {
            return template.to_owned();
        }
    }
    unmatched(path, raw)
}
fn unmatched(path: &str, raw: bool) -> String {
    if raw { path } else { "(other)" }.to_owned()
}

fn reference(format: &str, raw: bool, line: &str) -> Option<(i64, Map<String, Value>)> {
    if line.contains('\0') {
        return None;
    }
    // (literal before, variable name) pairs, then the trailing literal.
    let mut rest_format = format;
    let mut parts = Vec::new();
    while let Some(at) = rest_format.find('$') {
        let literal = &rest_format[..at];
        let after = &rest_format[at + 1..];
        let end = after
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(after.len());
        parts.push((literal, &after[..end]));
        rest_format = &after[end..];
    }
    let mut values = std::collections::BTreeMap::new();
    let mut rest = line;
    for (i, (literal, name)) in parts.iter().enumerate() {
        rest = rest.strip_prefix(literal)?;
        let next = parts.get(i + 1).map_or(rest_format, |(l, _)| l);
        let len = if next.is_empty() {
            rest.len()
        } else {
            rest.find(next)?
        };
        values.insert(*name, &rest[..len]);
        rest = &rest[len..];
    }
    if !rest.strip_prefix(rest_format)?.is_empty() {
        return None;
    }
    let micros = time(values.get("time_local")?)?;
    let request = values.get("request")?;
    let (first, last) = (request.find(' ')?, request.rfind(' ')?);
    if last <= first {
        return None;
    }
    let (method, target, protocol) = (
        &request[..first],
        &request[first + 1..last],
        &request[last + 1..],
    );
    if method.is_empty()
        || method.len() > 32
        || !method
            .chars()
            .all(|c| c.is_ascii_uppercase() || c == '-' || c == '_')
        || target.is_empty()
        || !protocol.starts_with("HTTP/")
    {
        return None;
    }
    let int = |name: &str| -> Option<Value> {
        match values.get(name) {
            None | Some(&"-") => Some(Value::Null),
            Some(t) if !t.is_empty() && t.len() <= 18 && t.bytes().all(|b| b.is_ascii_digit()) => {
                Some(Value::from(t.parse::<i64>().ok()?))
            }
            Some(_) => None,
        }
    };
    let request_time = match values.get("request_time") {
        None | Some(&"-") => Value::Null,
        Some(t)
            if !t.is_empty()
                && t.len() <= 32
                && t.bytes().all(|b| b.is_ascii_digit() || b == b'.') =>
        {
            let v: f64 = t.parse().ok()?;
            if !v.is_finite() {
                return None;
            }
            Value::Number(serde_json::Number::from_f64(v)?)
        }
        Some(_) => return None,
    };
    let path = target.split('?').next().unwrap();
    let text = |name: &str| values.get(name).map_or(Value::Null, |v| json!(v));
    let ts = astrolab::timestamp::Timestamp::from_micros(micros).unwrap();
    let Value::Object(map) = json!({
        "remote_addr": text("remote_addr"),
        "remote_user": text("remote_user"),
        "time_local": ts.to_string(),
        "method": method,
        "target": target,
        "path": path,
        "protocol": protocol,
        "status": int("status")?,
        "body_bytes_sent": int("body_bytes_sent")?,
        "http_referer": text("http_referer"),
        "http_user_agent": text("http_user_agent"),
        "request_time": request_time,
        "endpoint": endpoint(path, raw),
    }) else {
        unreachable!()
    };
    Some((micros, map))
}

// ------------------------------------------------------------------------------ comparisons

/// What `narrow` gives must be what the full map holds under each wanted name.
fn check_narrow(
    narrow: &NarrowNginx,
    wanted: &[&str],
    line: &str,
    expected: Option<&(i64, Map<String, Value>)>,
    out: &mut [Value],
) {
    let before = out.to_vec();
    let got = narrow.parse(line, out).map(|ts| ts.micros());
    assert_eq!(got, expected.map(|e| e.0), "{line:?}");
    let Some((_, map)) = expected else {
        assert_eq!(out, before, "a skipped line writes nothing: {line:?}");
        return;
    };
    for (name, value) in wanted.iter().zip(out.iter()) {
        let want = map.get(*name).unwrap_or(&Value::Null);
        assert_eq!(value, want, "{name} of {line:?}");
    }
    // The indexed form says the same through the rule index.
    let mut indexed = vec![json!("untouched"); wanted.len()];
    let (ts, rule) = narrow.parse_indexed(line, &mut indexed).unwrap();
    assert_eq!(Some(ts.micros()), expected.map(|e| e.0));
    for (name, value) in wanted.iter().zip(&indexed) {
        match rule {
            Some(i) if *name == "endpoint" => {
                assert_eq!(value, "untouched");
                assert_eq!(&*narrow.rule_names()[i], map["endpoint"].as_str().unwrap());
            }
            _ => assert_eq!(value, map.get(*name).unwrap_or(&Value::Null), "{name}"),
        }
    }
    if let Some(i) = rule {
        assert!(wanted.contains(&"endpoint"), "{i}");
    }
}

// ------------------------------------------------------------------------------ generators

fn pick(values: &'static [&'static str]) -> impl Strategy<Value = &'static str> {
    proptest::sample::select(values)
}

const TIMES: &[&str] = &[
    "03/Dec/2026:10:02:00 +0200",
    "31/Dec/2026:23:59:59 -0730",
    "01/Jan/1969:00:00:00 +0000",
    "29/Feb/2024:12:00:00 +0000",
    "29/Feb/2026:12:00:00 +0000",
    "32/Dec/2026:10:02:00 +0000",
    "00/Dec/2026:10:02:00 +0000",
    "31/Apr/2026:10:02:00 +0000",
    "03/dec/2026:10:02:00 +0000",
    "03/DEC/2026:10:02:00 +0000",
    "03/December/2026:10:02:00 +0000",
    "3/Dec/2026:10:02:00 +0000",
    " 3/Dec/2026:10:02:00 +0000",
    "03/Dec/2026:24:00:00 +0000",
    "03/Dec/2026:23:60:00 +0000",
    "03/Dec/2026:23:59:60 +0000",
    "31/Dec/2016:23:59:60 +0000",
    "03/Dec/2026:10:02:61 +0000",
    "03/Dec/2026:10:02:00 +2400",
    "03/Dec/2026:10:02:00 +2359",
    "03/Dec/2026:10:02:00 -2359",
    "03/Dec/2026:10:02:00 +9999",
    "03/Dec/2026:10:02:00 +0060",
    "03/Dec/2026:10:02:00 -0000",
    "03/Dec/2026:10:02:00 +02:00",
    "03/Dec/2026:10:02:00  +0200",
    "03/Dec/2026:10:02:00+0200",
    "03/Dec/2026:10:02:00 Z",
    "03/Dec/2026:10:02:00 UTC",
    "03/Dec/2026:10:02:00 +02",
    "03/Dec/2026:10:02:00 +0200 ",
    " 03/Dec/2026:10:02:00 +0200",
    "03/Dec/ 2026:10:02:00 +0200",
    "03/Dec/26:10:02:00 +0200",
    "03/Dec/+2026:10:02:00 +0200",
    "03/Dec/-001:10:02:00 +0200",
    "03/Dec/12026:10:02:00 +0200",
    "01/Jan/0000:00:00:00 +0000",
    "01/Jan/0000:00:00:00 +0100",
    "31/Dec/9999:23:59:59 -0100",
    "31/Dec/9999:23:59:59 +0000",
    "",
    "-",
];

fn value(name: &str) -> BoxedStrategy<String> {
    let own = |s: &'static str| s.to_owned();
    match name {
        "time_local" => pick(TIMES).prop_map(own).boxed(),
        "request" => (
            pick(&["GET", "POST", "M-SEARCH", "A_B", "get", "", "G T"]),
            pick(&[
                "/",
                "/users/42",
                "/users/42?a=1?b",
                "/users/",
                "/users",
                "/orders/1/items/2",
                "/orders//items/2",
                "/x y",
                "*",
                "?q",
                "/é/ü",
                "",
            ]),
            pick(&["HTTP/1.1", "HTTP/2.0", "HTTP/", "HTP/1.1", ""]),
        )
            .prop_map(|(m, t, p)| format!("{m} {t} {p}"))
            .boxed(),
        "status" | "body_bytes_sent" => pick(&[
            "200",
            "404",
            "0",
            "-",
            "007",
            "999999999999999999",
            "1000000000000000000",
            "-1",
            "2x",
            "",
        ])
        .prop_map(own)
        .boxed(),
        "request_time" => pick(&[
            "0.600", "0", "-", "1.", ".5", "1.2.3", "inf", "1e3", "-0.1", "", ".",
        ])
        .prop_map(own)
        .boxed(),
        _ => pick(&[
            "-",
            "alice",
            "192.0.2.12",
            "2001:db8::1",
            "Mozilla/5.0 (X11; Linux)",
            "a \"b\" c",
            "é→‖",
            "",
        ])
        .prop_map(own)
        .boxed(),
    }
}

/// A line made from `format`, with hostile values in places.
fn line_for(format: &'static str) -> BoxedStrategy<String> {
    let mut line = Just(String::new()).boxed();
    let mut rest = format;
    while let Some(at) = rest.find('$') {
        let literal = rest[..at].to_owned();
        let after = &rest[at + 1..];
        let end = after
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(after.len());
        line = (line, value(&after[..end]))
            .prop_map(move |(l, v)| format!("{l}{literal}{v}"))
            .boxed();
        rest = &after[end..];
    }
    let tail = rest.to_owned();
    line.prop_map(move |l| format!("{l}{tail}")).boxed()
}

/// Edits at character positions: delete, insert, replace, truncate.
fn mutated(format: &'static str) -> BoxedStrategy<String> {
    let edit = (
        0..4u8,
        any::<prop::sample::Index>(),
        pick(&[
            " ", "\"", "[", "]", "0", "9", "+", "-", ":", "/", "?", "|", "→", "é", "\0",
        ]),
    );
    (line_for(format), proptest::collection::vec(edit, 0..3))
        .prop_map(|(line, edits)| {
            let mut chars: Vec<String> = line.chars().map(String::from).collect();
            for (kind, at, with) in edits {
                if chars.is_empty() {
                    break;
                }
                let at = at.index(chars.len());
                match kind {
                    0 => drop(chars.remove(at)),
                    1 => chars.insert(at, with.to_owned()),
                    2 => chars[at] = with.to_owned(),
                    _ => chars.truncate(at),
                }
            }
            chars.concat()
        })
        .boxed()
}

fn case() -> impl Strategy<Value = (usize, String, Vec<&'static str>, bool)> {
    let mut names = CANONICAL_FIELDS.to_vec();
    names.push("nope");
    (
        0..FORMATS.len(),
        proptest::collection::vec(proptest::sample::select(names), 0..6),
        any::<bool>(),
    )
        .prop_flat_map(|(format, wanted, raw)| {
            (
                Just(format),
                prop_oneof![3 => mutated(FORMATS[format]), 1 => "\\PC{0,80}"],
                Just(wanted),
                Just(raw),
            )
        })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(6000))]

    #[test]
    fn full_and_narrow_agree_with_the_reference((format, line, wanted, raw) in case()) {
        let parser = parser(FORMATS[format], raw);
        let expected = reference(FORMATS[format], raw, &line);
        prop_assert_eq!(full(&parser, &line), expected.clone(), "{}", line);
        let narrow = parser.narrow(&idents(&wanted));
        let mut out = vec![json!(7); wanted.len()];
        check_narrow(&narrow, &wanted, &line, expected.as_ref(), &mut out);
    }

    /// One narrow parser and one `out` over many lines: nothing leaks from line to line.
    #[test]
    fn reusing_the_slots_leaks_nothing(
        lines in proptest::collection::vec(mutated(COMBINED_REQUEST_TIME), 1..20),
        redact in prop_oneof![Just(None), Just(Some(IpStrategy::Truncate)), Just(Some(IpStrategy::Redact))],
    ) {
        let parser = match redact {
            Some(strategy) => redacting(COMBINED_REQUEST_TIME, strategy),
            None => parser(COMBINED_REQUEST_TIME, false),
        };
        let wanted = CANONICAL_FIELDS;
        let narrow = parser.narrow(&idents(&wanted));
        let mut out = vec![Value::Null; wanted.len()];
        for line in &lines {
            check_narrow(&narrow, &wanted, line, full(&parser, line).as_ref(), &mut out);
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(20000))]

    /// The fixed shape with every field in and out of range, against chrono.
    #[test]
    fn times_of_the_usual_shape_read_like_chrono(
        day in 0..40u32,
        month in pick(&["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec", "Foo"]),
        year in prop_oneof![0..3u32, 1968..2030u32, 9997..10000u32],
        clock in (0..26u32, 0..62u32, 0..62u32),
        offset in (pick(&["+", "-", " "]), 0..26u32, 0..62u32),
    ) {
        let text = format!(
            "{day:02}/{month}/{year:04}:{:02}:{:02}:{:02} {}{:02}{:02}",
            clock.0, clock.1, clock.2, offset.0, offset.1, offset.2,
        );
        let line = format!("[{text}] GET / HTTP/1.1");
        let got = full(&parser("[$time_local] $request", false), &line).map(|r| r.0);
        prop_assert_eq!(got, time(&text), "{}", text);
    }
}

const LINE: &str = r#"192.0.2.12 - alice [03/Dec/2026:10:02:00 +0200] "GET /users/42?x=1 HTTP/1.1" 200 514 "-" "Mozilla/5.0 (X11)" 0.600"#;

#[test]
fn a_format_needs_a_time_and_a_request_and_no_variable_twice() {
    for format in [
        "$remote_addr $request",
        "[$time_local] $status",
        "[$time_local] $request $status $status",
        "$time_local|$time_local|$request",
    ] {
        assert!(
            NginxParser::with_format(format, Vec::new(), EndpointFallback::Path).is_err(),
            "{format}"
        );
    }
    // A variable the parser does not read may repeat.
    parser("[$time_local] $request $a $a", false);
}

#[test]
fn a_request_method_is_short_and_in_capitals() {
    let parser = parser("[$time_local] $request", false);
    let longest = "M".repeat(32);
    let over = "M".repeat(33);
    for (method, read) in [
        ("M-S_X", true),
        (longest.as_str(), true),
        (over.as_str(), false),
        ("get", false),
        ("G3T", false),
    ] {
        let line = format!("[03/Dec/2026:10:02:00 +0000] {method} / HTTP/1.1");
        assert_eq!(full(&parser, &line).is_some(), read, "{method}");
    }
}

/// One wrong byte at every place of a time of the usual shape.
#[test]
fn a_time_with_one_wrong_byte_is_read_like_chrono() {
    let parser = parser("[$time_local] $request", false);
    let good = "14/Dec/2026:18:27:39 +0245";
    for at in 0..good.len() {
        for wrong in ['0', '9', ':', '/', ' ', '-', 'A', '~'] {
            let mut text = good.to_owned();
            text.replace_range(at..=at, &wrong.to_string());
            let line = format!("[{text}] GET / HTTP/1.1");
            assert_eq!(full(&parser, &line).map(|r| r.0), time(&text), "{text:?}");
        }
    }
}

#[test]
fn a_request_time_is_a_plain_short_decimal() {
    let parser = parser("[$time_local] $request|$request_time", false);
    let longest = "1".repeat(32);
    let over = "1".repeat(33);
    for (text, read) in [
        ("0.5", true),
        (longest.as_str(), true),
        (over.as_str(), false),
        ("1e3", false),
        ("+1", false),
        ("", false),
        ("1.2.3", false),
    ] {
        let line = format!("[03/Dec/2026:10:02:00 +0000] GET / HTTP/1.1|{text}");
        assert_eq!(full(&parser, &line).is_some(), read, "{text}");
    }
}

#[test]
fn a_rule_matches_its_own_words_only() {
    let parser = parser(COMBINED_REQUEST_TIME, false);
    assert_eq!(parser.endpoint_for("/users/1"), "/users/:id");
    for path in ["/accounts/1", "/orders/1/things/2", "/things/1/items/2"] {
        assert_eq!(parser.endpoint_for(path), "(other)", "{path}");
    }
}

#[test]
fn every_listed_time_is_accepted_or_refused_like_chrono() {
    let parser = parser("[$time_local] $request", false);
    let mut accepted = 0;
    for text in TIMES {
        let line = format!("[{text}] GET / HTTP/1.1");
        let got = full(&parser, &line).map(|r| r.0);
        assert_eq!(got, time(text), "{text:?}");
        accepted += usize::from(got.is_some());
    }
    assert!(accepted > 10 && accepted < TIMES.len() - 10, "{accepted}");
}

#[test]
fn the_narrow_parse_allocates_nothing_for_strings_and_endpoints() {
    let parser = parser(COMBINED_REQUEST_TIME, false);
    let strings = [
        "remote_addr",
        "remote_user",
        "method",
        "target",
        "path",
        "protocol",
        "endpoint",
    ];
    for wanted in [&strings[..], &["endpoint"], &[]] {
        let narrow = parser.narrow(&idents(wanted));
        let mut out = vec![Value::Null; wanted.len()];
        narrow.parse(LINE, &mut out).unwrap();
        let info = allocation_counter::measure(|| {
            for _ in 0..100 {
                narrow.parse(LINE, &mut out).unwrap();
                narrow.parse_indexed(LINE, &mut out).unwrap();
            }
        });
        assert_eq!(info.count_total, 0, "{wanted:?}");
    }
}

/// `cargo test --release -p laravel-astrolab-core --test nginx_narrow -- --ignored --nocapture`
#[test]
#[ignore = "a measurement, not a check"]
fn ns_per_line() {
    let parser = parser(COMBINED_REQUEST_TIME, false);
    let lines: Vec<String> = (0..1000)
        .map(|i| {
            format!(
                r#"10.0.{}.{} - - [03/Dec/2026:10:{:02}:{:02} +0000] "GET /users/{i}?page=2 HTTP/1.1" 200 {} "https://example.test/a" "Mozilla/5.0 (X11; Linux x86_64) Gecko/20100101 Firefox/133.0" 0.{:03}"#,
                i % 250,
                i % 199,
                i % 60,
                (i * 7) % 60,
                i * 13 % 9000,
                i % 1000
            )
        })
        .collect();
    let report = |label: &str, mut one: Box<dyn FnMut(&str)>| {
        let mut best = f64::MAX;
        for _ in 0..3 {
            let start = std::time::Instant::now();
            for _ in 0..1000 {
                for line in &lines {
                    one(std::hint::black_box(line));
                }
            }
            best = best.min(start.elapsed().as_nanos() as f64 / 1_000_000.0);
        }
        println!("{label}: {best:.0} ns/line");
    };
    let p = parser.clone();
    report(
        "parse_line",
        Box::new(move |l| {
            std::hint::black_box(
                p.parse_line(l.as_bytes(), &mut ParseStats::default())
                    .unwrap(),
            );
        }),
    );
    for wanted in [
        &[][..],
        &["endpoint"],
        &["endpoint", "request_time"],
        &["path", "status"],
    ] {
        let narrow = parser.narrow(&idents(wanted));
        let mut out = vec![Value::Null; wanted.len()];
        report(
            &format!("narrow {wanted:?}"),
            Box::new(move |l| {
                std::hint::black_box(narrow.parse_indexed(l, &mut out));
            }),
        );
    }
}
