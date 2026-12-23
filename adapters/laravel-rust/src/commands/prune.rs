//! `astrolab:prune`: the core's prune, on a blocking thread.
use astrolab::compact::prune::{PruneReport, run};
use laravel::{
    console::{Console, clap},
    container::Inject,
};

use super::{STOPPED, stop_on_signals};
use crate::{Astrolab, Error};

/// Delete data past the configured retention
#[derive(clap::Parser)]
#[command(name = "astrolab:prune")]
pub(crate) struct Prune {
    /// Report what would be deleted and change nothing
    #[arg(long)]
    dry_run: bool,
}

#[laravel::console::command]
impl Prune {
    async fn handle(self, console: &mut Console, astrolab: Inject<Astrolab>) -> u8 {
        let token = stop_on_signals(console).await;

        let config = astrolab.shared_config();
        let clock = astrolab.shared_clock();
        let dry_run = self.dry_run;
        let task =
            laravel::task::spawn_blocking(move || run(&config, clock.as_ref(), &token, dry_run));
        let outcome = match task.await {
            Ok(outcome) => outcome.map_err(Error::from),
            Err(_) => Err(Error::Internal),
        };
        match outcome {
            Ok(report) => {
                for line in lines(&report, dry_run) {
                    console.info(line);
                }
                0
            }
            Err(Error::Timeout) => {
                console.warn(if dry_run {
                    "Prune was stopped before it finished. This was a dry run: nothing was deleted."
                } else {
                    "Prune was stopped before it finished; what it had deleted stays deleted. \
                     Run astrolab:prune again to finish."
                });
                STOPPED
            }
            Err(error) => {
                console.error(format!("prune failed [{}]: {error}", error.code()));
                1
            }
        }
    }
}

/// The report in plain words.
fn lines(report: &PruneReport, dry_run: bool) -> Vec<String> {
    let mut lines = Vec::new();
    if dry_run {
        lines.push("Dry run: nothing was deleted.".to_owned());
    }
    if report.raw_deleted == 0 && report.parts_deleted == 0 {
        lines.push("Nothing to prune.".to_owned());
    } else {
        let (deleted, freeing) = if dry_run {
            ("Would delete", "which would free")
        } else {
            ("Deleted", "freeing")
        };
        lines.push(format!(
            "{deleted} {} raw file(s) and {} Parquet part(s), {freeing} {} bytes.",
            report.raw_deleted, report.parts_deleted, report.bytes_freed
        ));
    }
    if report.days_expired > 0 {
        lines.push(format!(
            "{} day(s) are past Parquet retention and {} no parts left.",
            report.days_expired,
            if dry_run { "would have" } else { "have" }
        ));
    }
    if report.raw_kept > 0 {
        lines.push(format!(
            "{} raw file(s) past retention were kept: not fully compacted or verifiable, or in \
             use. Run astrolab:compact, then prune again.",
            report.raw_kept
        ));
    }
    lines
}
