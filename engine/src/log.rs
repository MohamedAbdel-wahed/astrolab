//! The operator log. Lines carry fixed text, stable codes and numbers -- never a request
//! payload or an error's free text. Path refusals include the full discovered name in this
//! filesystem trust domain, JSON-escaped so control bytes cannot forge lines. Other dynamic
//! text is passed through [`sanitize`] first.
use std::{io::Write, sync::Arc};

/// Where log lines go. The daemon uses stderr; tests capture into a buffer.
pub type Sink = Arc<dyn Fn(&str) + Send + Sync>;

/// A sink writing one line per call to stderr.
pub fn stderr_sink() -> Sink {
    Arc::new(|line: &str| {
        let mut err = std::io::stderr().lock();
        let _ = writeln!(err, "astrolab: {line}");
    })
}

/// A sink that discards everything.
pub fn null_sink() -> Sink {
    Arc::new(|_| {})
}

/// Keeps discovered names in the operator log, outside the caller-facing error.
pub(crate) fn with_path_refusal_log<T>(sink: Sink, run: impl FnOnce() -> T) -> T {
    astrolab_core::paths::with_refusal_observer(
        Arc::new(move |source, file, reason| {
            sink(
                &serde_json::json!({
                    "code": "path_refused", "source": source, "file": file, "reason": reason,
                })
                .to_string(),
            );
        }),
        run,
    )
}

/// Replaces every byte outside printable ASCII with `?` and cuts to 200 characters.
pub fn sanitize(text: &str) -> String {
    text.chars()
        .take(200)
        .map(|c| {
            if c.is_ascii_graphic() || c == ' ' {
                c
            } else {
                '?'
            }
        })
        .collect()
}
