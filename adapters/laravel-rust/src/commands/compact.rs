//! `astrolab:compact`: the core's compaction, on a blocking thread.
use std::task::Poll;

use astrolab::{
    compact::{CompactReport, run},
    limits::CancellationToken,
};
use laravel::{
    console::{Console, Signal, clap},
    container::Inject,
};

use crate::{Astrolab, Error};

/// What a command stopped by a signal exits with.
const STOPPED: u8 = 130;

/// Move raw events into Parquet parts
#[derive(clap::Parser)]
#[command(name = "astrolab:compact")]
pub(crate) struct Compact;

#[laravel::console::command]
impl Compact {
    async fn handle(self, console: &mut Console, astrolab: Inject<Astrolab>) -> u8 {
        // The core stops at its next safe point; what it had committed stays.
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

        let config = astrolab.shared_config();
        let task = laravel::task::spawn_blocking(move || run(&config, &token));
        let outcome = match task.await {
            Ok(outcome) => outcome.map_err(Error::from),
            Err(_) => Err(Error::Internal),
        };
        match outcome {
            Ok(report) => {
                for line in lines(&report) {
                    console.info(line);
                }
                0
            }
            // Only the token ends a compaction this way: it has no time limit of its own.
            Err(Error::Timeout) => {
                console.warn(
                    "Compaction was stopped before it finished; what it had committed stays. \
                     Run astrolab:compact again to finish.",
                );
                STOPPED
            }
            Err(error) => {
                console.error(format!("compact failed [{}]: {error}", error.code()));
                1
            }
        }
    }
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

/// The report in plain words.
fn lines(report: &CompactReport) -> Vec<String> {
    let mut lines = vec![if report.raw_files == 0 {
        "Nothing to compact.".to_owned()
    } else {
        format!(
            "Compacted {} rows from {} raw file(s) into {} Parquet part(s).",
            report.rows, report.raw_files, report.parts_written
        )
    }];
    for (count, what) in [
        (
            report.skipped_lines,
            "line(s) were not events and were skipped",
        ),
        (
            report.orphans_removed,
            "leftover file(s) of an interrupted run were removed",
        ),
        (
            report.restarted_files,
            "raw file(s) had been rotated or truncated and were read from the start",
        ),
    ] {
        if count > 0 {
            lines.push(format!("{count} {what}."));
        }
    }
    lines
}
