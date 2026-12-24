//! The console commands the provider registers.
mod compact;
mod doctor;
mod install;
mod make_report;
mod prune;
mod update;

pub(crate) use compact::Compact;
pub(crate) use doctor::{Check, Doctor, checks, print};
pub(crate) use install::Install;
pub(crate) use make_report::MakeReport;
pub(crate) use prune::Prune;
pub(crate) use update::Update;

use std::{
    path::{Path, PathBuf},
    task::Poll,
};

use astrolab::limits::CancellationToken;
use laravel::console::{Console, Signal};

/// What a command stopped by a signal exits with.
const STOPPED: u8 = 130;

/// A token that `SIGINT` and `SIGTERM` cancel: the core then stops at its next safe point.
async fn stop_on_signals(console: &mut Console) -> CancellationToken {
    let token = CancellationToken::default();
    let stop = token.clone();
    if console
        .trap([Signal::Interrupt, Signal::Terminate], move |_| {
            stop.cancel();
        })
        .is_err()
    {
        console.warn("Signals cannot be trapped here: stopping the process stops the run.");
    }
    // A signal that is already waiting is delivered before any work starts.
    yield_once().await;
    token
}

async fn yield_once() {
    let mut yielded = false;
    std::future::poll_fn(|context| {
        if yielded {
            return Poll::Ready(());
        }
        yielded = true;
        context.waker().wake_by_ref();
        Poll::Pending
    })
    .await;
}

/// `storage.dir_mode` as permission bits.
fn parse_mode(text: &str) -> Option<u32> {
    u32::from_str_radix(text.trim_start_matches("0o"), 8)
        .ok()
        .filter(|mode| *mode <= 0o777)
}

/// Whether `path` is `root` or inside it once links are resolved. Either missing means no.
fn resolves_under(root: &Path, path: &Path) -> bool {
    let resolve = |path: &Path| -> Option<PathBuf> { std::fs::canonicalize(path).ok() };
    match (resolve(root), resolve(path)) {
        (Some(root), Some(path)) => path.starts_with(root),
        _ => false,
    }
}
