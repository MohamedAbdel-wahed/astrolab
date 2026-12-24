//! One part of a page. Each asks on its own, so one that fails says so and the others still show.
use crate::Error;

#[derive(Debug)]
pub(crate) enum Panel<T> {
    Ok(T),
    Empty,
    Problem(Problem),
}

#[derive(Debug)]
pub(crate) struct Problem {
    pub title: &'static str,
    pub hint: &'static str,
    pub code: &'static str,
    /// Shown only where the application shows its errors anyway.
    pub detail: Option<String>,
}

impl<T> Panel<T> {
    /// `Ok(None)`: there is nothing to show.
    pub(crate) fn of(built: Result<Option<T>, Error>, debug: bool) -> Self {
        match built {
            Ok(Some(data)) => Self::Ok(data),
            Ok(None) => Self::Empty,
            Err(error) => Self::problem(error.code(), debug.then(|| error.to_string())),
        }
    }

    pub(crate) fn problem(code: &'static str, detail: Option<String>) -> Self {
        let (title, hint) = explain(code);
        Self::Problem(Problem {
            title,
            hint,
            code,
            detail,
        })
    }

    pub(crate) fn data(&self) -> Option<&T> {
        match self {
            Self::Ok(data) => Some(data),
            _ => None,
        }
    }
}

fn explain(code: &str) -> (&'static str, &'static str) {
    match code {
        "engine_unavailable" => (
            "The engine did not answer",
            "Run laravel astrolab:doctor. It names what is missing.",
        ),
        "io_error" | "path_refused" => (
            "The engine cannot read this data",
            "Check that the directory in your Astrolab configuration exists and that the application may read it.",
        ),
        "source_unknown" => (
            "The engine does not know this source",
            "Check the sources in your Astrolab configuration, in src/app.rs.",
        ),
        "timeout" => (
            "This took too long",
            "Choose a shorter range, run laravel astrolab:compact, or raise limits.timeout_ms.",
        ),
        "limit_exceeded" | "result_too_large" => (
            "There is too much data for this",
            "Choose a shorter range, or raise the limit in your Astrolab configuration.",
        ),
        "first_seen_unavailable" => (
            "Retention needs compacted data",
            "Run laravel astrolab:compact, then open this page again.",
        ),
        "newer_engine_required" => (
            "This needs a newer engine",
            "Update the laravel-astrolab crate and build the application again.",
        ),
        "too_busy" => ("The engine is busy", "Wait a moment and reload."),
        _ => (
            "The engine refused this",
            "Check the query in the report. The code below says why.",
        ),
    }
}
