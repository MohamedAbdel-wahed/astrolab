//! RUSTSEC-2026-0650: a `$serde_json::private::RawValue` key reset serde_json's nesting limit, so
//! one small untrusted document could overflow the stack and abort the process. The engine parses
//! daemon frames and log lines into `Value` with `raw_value` enabled, which is the affected setup.

/// The advisory's document: each layer hides 120 levels of nesting inside an escaped string.
fn payload(layers: usize) -> String {
    let mut nested = "1".to_string();
    for _ in 0..layers {
        let text = format!("{}{nested}{}", "[".repeat(120), "]".repeat(120))
            .replace('\\', "\\u005c")
            .replace('"', "\\u0022");
        nested = format!(r#"{{"$serde_json::private::RawValue":"{text}"}}"#);
    }
    nested
}

/// A regression aborts this test binary rather than failing an assertion: an overflow is not a panic.
#[test]
fn hidden_nesting_cannot_overflow_the_stack() {
    let _ = serde_json::from_str::<serde_json::Value>(&payload(400));
}
