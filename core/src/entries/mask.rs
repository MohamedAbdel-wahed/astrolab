//! Hides what looks like a secret before it leaves the engine. Pattern matching: it does not know
//! every secret. Everything is found as byte ranges first, in time linear in the text.
use serde_json::Value;
use std::borrow::Cow;

pub(super) const HIDDEN: &str = "[hidden]";

/// Parts of a name, without `_`, `-`, `.` or spaces, that make its value a secret.
const NAMES: [&str; 11] = [
    "password",
    "passwd",
    "pwd",
    "secret",
    "token",
    "apikey",
    "accesskey",
    "privatekey",
    "authorization",
    "cookie",
    "cvv",
];

type Spans = Vec<(usize, usize)>;

fn plain(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    out.extend(
        name.chars()
            .filter(|c| !matches!(c, '_' | '-' | '.' | ' '))
            .map(|c| c.to_ascii_lowercase()),
    );
    out
}

fn secret_name(plain: &str) -> bool {
    NAMES.iter().any(|n| plain.contains(n))
}

/// Masks a structured value: by the name of a member at every depth, then strings as text.
pub(super) fn value(v: &mut Value) {
    match v {
        Value::String(s) => {
            if let Cow::Owned(masked) = text(s) {
                *s = masked;
            }
        }
        Value::Array(items) => items.iter_mut().for_each(value),
        Value::Object(members) => {
            for (name, member) in members.iter_mut() {
                if secret_name(&plain(name)) && !member.is_null() && !member.is_boolean() {
                    *member = Value::String(HIDDEN.into());
                } else {
                    value(member);
                }
            }
        }
        _ => {}
    }
}

/// Masks free text.
pub(super) fn text(s: &str) -> Cow<'_, str> {
    let mut spans = Spans::new();
    named(s, &mut spans);
    schemes(s, &mut spans);
    urls(s, &mut spans);
    shapes(s, &mut spans);
    keys(s, &mut spans);
    if spans.is_empty() {
        return Cow::Borrowed(s);
    }
    spans.sort_unstable();
    let mut out = String::with_capacity(s.len());
    let (mut done, mut i) = (0, 0);
    while let Some(&(start, mut end)) = spans.get(i) {
        i += 1;
        while let Some(&(next, further)) = spans.get(i)
            && next <= end
        {
            end = end.max(further);
            i += 1;
        }
        // Every span begins and ends beside an ASCII byte, so on character boundaries.
        out.push_str(s.get(done..start).unwrap_or(""));
        out.push_str(HIDDEN);
        done = end;
    }
    out.push_str(s.get(done..).unwrap_or(""));
    Cow::Owned(out)
}

fn run(b: &[u8], from: usize, inside: impl Fn(u8) -> bool) -> usize {
    from + b
        .get(from..)
        .map_or(0, |r| r.iter().take_while(|&&c| inside(c)).count())
}

fn name_byte(c: u8) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.')
}

/// `name=value`, `name: value`, `"name":"value"`, `'name' => 'value'`.
fn named(s: &str, spans: &mut Spans) {
    let b = s.as_bytes();
    // Most text names nothing of the kind: one look at all of it says so.
    if !secret_name(&plain(s)) {
        return;
    }
    let mut i = 0;
    // The last name, for the two words of `api key`.
    let mut before: (usize, String) = (0, String::new());
    while i < b.len() {
        if !name_byte(b[i]) {
            i += 1;
            continue;
        }
        let end = run(b, i, name_byte);
        let raw = s.get(i..end).unwrap_or("");
        let name = plain(raw);
        let two_words = name.starts_with("key")
            && s.get(before.0..i) == Some(" ")
            && ["api", "access", "private"]
                .iter()
                .any(|w| before.1.ends_with(w));
        let secret = (secret_name(&name) || two_words)
            // A file and line, or a class before its message, is no name of a value.
            && !raw.to_ascii_lowercase().contains(".php")
            && !name.ends_with("exception");
        let whole = if two_words {
            format!("{}{name}", before.1)
        } else {
            name.clone()
        };
        before = (end, name);
        i = end;
        if secret && let Some((from, to)) = value_after(b, end, &whole) {
            spans.push((from, to));
            i = to.max(end);
        }
    }
}

fn value_after(b: &[u8], name_end: usize, name: &str) -> Option<(usize, usize)> {
    let space = |c: u8| c == b' ' || c == b'\t';
    let mut p = run(b, name_end, |c| matches!(c, b'\\' | b'"' | b'\'' | b']'));
    p = run(b, p, space);
    p += match (b.get(p), b.get(p + 1)) {
        (Some(b'='), Some(b'>')) => 2,
        // Comparisons and `Class::member` are not values.
        (Some(b'='), Some(b'=')) | (Some(b':'), Some(b':')) => return None,
        (Some(b'=' | b':'), _) => 1,
        _ => return None,
    };
    p = run(b, p, space);
    let slashes = run(b, p, |c| c == b'\\') - p;
    let quote = *b.get(p + slashes)?;
    if quote == b'"' || quote == b'\'' {
        let from = p + slashes + 1;
        let mut behind = 0;
        let mut q = from;
        while q < b.len() {
            if b[q] == b'\\' {
                behind += 1;
            } else {
                // The closing quote is escaped as the opening one was.
                if b[q] == quote && (behind == slashes || (slashes == 0 && behind % 2 == 0)) {
                    break;
                }
                behind = 0;
            }
            q += 1;
        }
        let to = if q < b.len() { q - slashes } else { q };
        return (to > from).then_some((from, to));
    }
    let to = if quote == b'{' || quote == b'[' {
        if b.get(p..).is_some_and(|r| r.starts_with(HIDDEN.as_bytes())) {
            return None;
        }
        let mut depth = 0usize;
        let mut q = p;
        while q < b.len() {
            match b[q] {
                b'{' | b'[' => depth += 1,
                b'}' | b']' => depth = depth.saturating_sub(1),
                _ => {}
            }
            q += 1;
            if depth == 0 {
                break;
            }
        }
        q
    } else if name.contains("cookie") || name.contains("authorization") {
        // These headers have spaces in their values.
        run(b, p, |c| !matches!(c, b'\n' | b'\r' | b'"' | b'\''))
    } else {
        run(b, p, |c| {
            !c.is_ascii_whitespace() && !b",;&)}]\"'<>".contains(&c)
        })
    };
    let found = b.get(p..to)?;
    (!found.is_empty() && !matches!(found, b"null" | b"true" | b"false")).then_some((p, to))
}

/// `Bearer x` and `Basic x`, where x does not read as a word.
fn schemes(s: &str, spans: &mut Spans) {
    let b = s.as_bytes();
    let lower = s.to_ascii_lowercase();
    for scheme in ["bearer ", "basic "] {
        for (at, _) in lower.match_indices(scheme) {
            let from = run(b, at + scheme.len(), |c| c == b' ');
            let mut to = run(b, from, |c| {
                c.is_ascii_alphanumeric() || b"._~+/=-|".contains(&c)
            });
            while to > from && b.get(to - 1) == Some(&b'.') {
                to -= 1;
            }
            let token = b.get(from..to).unwrap_or(&[]);
            let random = token.len() >= 8
                && (token.iter().any(|&c| c.is_ascii_digit() || c == b'=')
                    || (token.iter().skip(1).any(u8::is_ascii_uppercase)
                        && token.iter().any(u8::is_ascii_lowercase)));
            if random {
                spans.push((from, to));
            }
        }
    }
}

/// The password of `scheme://user:password@host`.
fn urls(s: &str, spans: &mut Spans) {
    let b = s.as_bytes();
    for (at, mark) in s.match_indices("://") {
        let from = at + mark.len();
        let to = run(b, from, |c| {
            !c.is_ascii_whitespace() && !b"/?#\"'<>".contains(&c)
        });
        let authority = b.get(from..to).unwrap_or(&[]);
        if let Some(end) = memchr::memrchr(b'@', authority)
            && let Some(colon) = memchr::memchr(b':', authority.get(..end).unwrap_or(&[]))
            && colon + 1 < end
        {
            spans.push((from + colon + 1, from + end));
        }
    }
}

/// Keys that are known by their look: AWS, GitHub, Slack, Stripe and JWT.
fn shapes(s: &str, spans: &mut Spans) {
    let b = s.as_bytes();
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c == b'-';
    const PREFIXES: [(&str, usize); 17] = [
        ("AKIA", 20),
        ("ASIA", 20),
        ("ghp_", 24),
        ("gho_", 24),
        ("ghu_", 24),
        ("ghs_", 24),
        ("ghr_", 24),
        ("github_pat_", 30),
        ("xoxa-", 15),
        ("xoxb-", 15),
        ("xoxp-", 15),
        ("xoxs-", 15),
        ("sk_live_", 18),
        ("sk_test_", 18),
        ("rk_live_", 18),
        ("rk_test_", 18),
        ("whsec_", 18),
    ];
    for (prefix, least) in PREFIXES {
        let mut done = 0;
        for (at, _) in s.match_indices(prefix) {
            if at < done || (at > 0 && b[at - 1].is_ascii_alphanumeric()) {
                continue;
            }
            done = run(b, at, word);
            if done - at >= least {
                spans.push((at, done));
            }
        }
    }
    let mut done = 0;
    for (at, _) in s.match_indices("eyJ") {
        if at < done || (at > 0 && b[at - 1].is_ascii_alphanumeric()) {
            continue;
        }
        done = run(b, at, word);
        if b.get(done) == Some(&b'.') && b.get(done + 1..done + 4) == Some(b"eyJ") {
            let second = run(b, done + 1, word);
            if b.get(second) == Some(&b'.') {
                done = run(b, second + 1, word);
                spans.push((at, done));
            }
        }
    }
}

/// PEM private keys, to their end or to the end of the text.
fn keys(s: &str, spans: &mut Spans) {
    const END: &str = "-----END ";
    let mut done = 0;
    for (at, begin) in s.match_indices("-----BEGIN ") {
        if at < done {
            continue;
        }
        let label = s.get(at + begin.len()..).unwrap_or("");
        let Some(dashes) = label.find("-----") else {
            continue;
        };
        if !label.get(..dashes).unwrap_or("").ends_with("PRIVATE KEY") {
            continue;
        }
        let body = at + begin.len() + dashes + 5;
        done = s
            .get(body..)
            .and_then(|rest| {
                let end = rest.find(END)? + END.len();
                let close = rest.get(end..)?.find("-----")? + 5;
                Some(body + end + close)
            })
            .unwrap_or(s.len());
        spans.push((at, done));
    }
}
