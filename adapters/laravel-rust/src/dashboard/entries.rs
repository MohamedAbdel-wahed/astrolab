//! The one place the dashboard asks the core about single log entries, and how a refusal reaches
//! a panel.
use serde_json::Value;

use crate::{Astrolab, Error};

/// A refusal, as a panel shows it.
#[derive(Debug, Clone)]
pub(crate) struct Failed {
    pub code: &'static str,
    pub message: String,
}

impl From<Error> for Failed {
    fn from(error: Error) -> Self {
        Self {
            code: error.code(),
            message: error.to_string(),
        }
    }
}

pub(crate) async fn read(astrolab: &Astrolab, request: Value) -> Result<Value, Failed> {
    #[cfg(test)]
    if let Some(answer) = tests::answer(&request) {
        return answer;
    }
    let answer = astrolab.read_entries(request).await?;
    // Strings, numbers and lists: it cannot fail.
    serde_json::to_value(answer).map_err(|_| Error::Internal.into())
}

/// Stands in for the core where a test needs an answer that no log file gives.
#[cfg(test)]
pub(crate) mod tests {
    use std::{cell::RefCell, sync::Arc};

    use serde_json::Value;

    use super::Failed;

    type Answer = Arc<dyn Fn(&Value) -> Result<Value, Failed>>;

    thread_local! {
        static STUB: RefCell<Option<Answer>> = const { RefCell::new(None) };
        static ASKED: RefCell<Vec<Value>> = const { RefCell::new(Vec::new()) };
    }

    /// Answers this thread's questions; a test and its application share one thread.
    pub(crate) fn stub(answer: impl Fn(&Value) -> Result<Value, Failed> + 'static) {
        STUB.with(|stub| *stub.borrow_mut() = Some(Arc::new(answer)));
        ASKED.with(|asked| asked.borrow_mut().clear());
    }

    /// The questions since the last [`stub`].
    pub(crate) fn asked() -> Vec<Value> {
        ASKED.with(|asked| asked.borrow().clone())
    }

    pub(super) fn answer(request: &Value) -> Option<Result<Value, Failed>> {
        let answer = STUB.with(|stub| stub.borrow().clone())?;
        ASKED.with(|asked| asked.borrow_mut().push(request.clone()));
        Some(answer(request))
    }
}
