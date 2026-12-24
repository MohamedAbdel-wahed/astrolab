//! The one place the dashboard asks the core about single log entries. The request and the answer
//! are those of `docs/log-entries.md`.
use serde_json::Value;

use crate::Astrolab;

/// A refusal, as a panel shows it.
#[derive(Debug, Clone)]
pub(crate) struct Failed {
    pub code: &'static str,
    pub message: String,
}

pub(crate) async fn read(astrolab: &Astrolab, request: Value) -> Result<Value, Failed> {
    #[cfg(test)]
    if let Some(answer) = tests::answer(&request) {
        return answer;
    }
    // CONNECT HERE: this version of the core has no `entries`. When it has, run
    // `astrolab::entries::run` on the request's bytes on a blocking thread, with
    // `astrolab.shared_config()`, and give back the answer as a `Value`.
    let _ = (astrolab, request);
    Err(Failed {
        code: "newer_engine_required",
        message: "this core has no entries operation".to_owned(),
    })
}

/// Stands in for the core: the tests say what it answers.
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
