//! Cooperative query cancellation and accounted query-owned state.
use super::Limits;
use crate::{Error, error::LimitName};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Instant,
};

/// A cancellation handle that may be shared with an in-process caller or watchdog.
#[derive(Clone, Debug, Default)]
pub struct CancellationToken(Arc<AtomicBool>);
impl CancellationToken {
    /// Requests cancellation at the next bounded batch boundary.
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }
    /// Whether cancellation was requested.
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

/// A process-local permit; dropping it releases the query slot on every exit path.
pub(crate) struct Permit;
static ACTIVE: AtomicU64 = AtomicU64::new(0);
impl Permit {
    pub(crate) fn acquire(max: u64) -> Result<Self, Error> {
        ACTIVE
            .try_update(Ordering::AcqRel, Ordering::Relaxed, |n| {
                (n < max).then_some(n + 1)
            })
            .map(|_| Self)
            .map_err(|_| Error::TooBusy)
    }
}
impl Drop for Permit {
    fn drop(&mut self) {
        ACTIVE.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Whether there is still a query to work for.
#[derive(Clone)]
pub(crate) struct Watch {
    start: Instant,
    timeout_ms: u64,
    token: CancellationToken,
    ended: Arc<AtomicBool>,
}
impl Watch {
    /// The query timed out, was cancelled, or has ended.
    pub fn stopped(&self) -> bool {
        self.ended.load(Ordering::Relaxed)
            || self.token.is_cancelled()
            || self.start.elapsed().as_millis() >= u128::from(self.timeout_ms)
    }
    /// Says that the query has ended, to every clone.
    pub fn end(&self) {
        self.ended.store(true, Ordering::Relaxed);
    }
}

/// A reader that stops being one when its query does: a line far over the limit is thrown away
/// without a record ever coming of it, so the reads themselves have to look.
pub(crate) struct Watched<R> {
    pub inner: R,
    pub watch: Watch,
}
impl<R: std::io::Read> std::io::Read for Watched<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.watch.stopped() {
            // Not `Interrupted`, which readers retry.
            return Err(std::io::Error::other("the query has ended"));
        }
        self.inner.read(buf)
    }
}

pub(crate) struct Budget {
    pub limits: Limits,
    start: Instant,
    token: CancellationToken,
    bytes: u64,
    pub peak_bytes: u64,
    distinct: u64,
    /// Scan on the query's thread only, reading parts whole: the errors are then those of a scan
    /// one row at a time.
    pub exact: bool,
    /// A part was read column by column, so an error is to be confirmed by an exact scan.
    pub approximate: bool,
    /// What is reserved only because other threads are ahead of the query's.
    pub ahead: u64,
    /// The memory limit was reached only because of `ahead`.
    pub ahead_mattered: bool,
}
impl Budget {
    pub fn new(limits: Limits, token: CancellationToken) -> Self {
        Self {
            limits,
            start: crate::clock::monotonic_start(),
            token,
            bytes: 0,
            peak_bytes: 0,
            distinct: 0,
            exact: false,
            approximate: false,
            ahead: 0,
            ahead_mattered: false,
        }
    }
    /// Counts the timeout from an earlier start.
    pub fn since(&mut self, start: Instant) {
        self.start = start;
    }
    pub fn check(&self) -> Result<(), Error> {
        if self.token.is_cancelled()
            || self.start.elapsed().as_millis() >= u128::from(self.limits.timeout_ms)
        {
            return Err(Error::Timeout);
        }
        Ok(())
    }
    /// A view of this query's deadline and token for a thread, or a read, without the budget.
    pub fn watch(&self) -> Watch {
        Watch {
            start: self.start,
            timeout_ms: self.limits.timeout_ms,
            token: self.token.clone(),
            ended: Arc::default(),
        }
    }
    pub fn elapsed_ms(&self) -> u64 {
        self.start
            .elapsed()
            .as_millis()
            .try_into()
            .unwrap_or(u64::MAX)
    }
    pub fn rows(&self, n: u64) -> Result<(), Error> {
        self.bound(n, self.limits.max_rows_scanned, LimitName::MaxRowsScanned)
    }
    pub fn groups(&self, n: usize) -> Result<(), Error> {
        self.bound(
            n as u64,
            self.limits.max_group_cardinality,
            LimitName::MaxGroupCardinality,
        )
    }
    pub fn results(&self, n: usize) -> Result<(), Error> {
        self.bound(
            n as u64,
            self.limits.max_result_rows,
            LimitName::MaxResultRows,
        )
    }
    pub fn bound(&self, n: u64, max: u64, limit: LimitName) -> Result<(), Error> {
        if n > max {
            Err(Error::LimitExceeded { limit, value: max })
        } else {
            Ok(())
        }
    }
    /// Reserve a conservative upper bound before growing query state, including container overhead.
    pub fn reserve(&mut self, n: u64) -> Result<(), Error> {
        let next = self.bytes.saturating_add(n);
        // Counted in bytes, reported in the unit the limit is configured in.
        let max_mb = self.limits.max_memory_mb;
        if next > max_mb.saturating_mul(1024 * 1024) {
            self.ahead_mattered =
                next.saturating_sub(self.ahead) <= max_mb.saturating_mul(1024 * 1024);
            return Err(Error::LimitExceeded {
                limit: LimitName::MaxMemoryMb,
                value: max_mb,
            });
        }
        self.bytes = next;
        self.peak_bytes = self.peak_bytes.max(next);
        Ok(())
    }
    pub fn release(&mut self, n: u64) {
        self.bytes = self.bytes.saturating_sub(n);
    }
    pub fn state(&mut self, bytes: u64) -> Result<(), Error> {
        self.bound(
            self.distinct.saturating_add(1),
            self.limits.max_distinct_states,
            LimitName::MaxDistinctStates,
        )?;
        self.reserve(bytes)?;
        self.distinct += 1;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn budget(max_memory_mb: u64) -> Budget {
        let limits = Limits {
            max_memory_mb,
            ..Limits::default()
        };
        Budget::new(limits, CancellationToken::default())
    }

    #[test]
    fn memory_is_allowed_up_to_the_limit_and_says_whether_the_threads_ahead_decided() {
        const LIMIT: u64 = 2 * 1024 * 1024;
        for (more, mattered) in [(1, true), (100, true), (101, false)] {
            let mut budget = budget(2);
            budget.ahead = 100;
            assert_eq!(budget.reserve(LIMIT), Ok(()));
            assert!(budget.reserve(more).is_err());
            assert_eq!(budget.ahead_mattered, mattered, "{more}");
        }
    }

    #[test]
    fn ending_a_watch_stops_every_clone_of_it() {
        let watch = budget(1).watch();
        let other = watch.clone();
        assert!(!other.stopped());
        watch.end();
        assert!(other.stopped());
    }

    #[test]
    fn the_timeout_and_the_duration_are_counted_from_the_start_given_to_since() {
        let mut budget = budget(1);
        budget.limits.timeout_ms = 60_000;
        let early = budget.start - std::time::Duration::from_secs(120);
        assert_eq!(budget.check(), Ok(()));
        budget.since(early);
        assert_eq!(budget.check(), Err(Error::Timeout));
        assert!(budget.watch().stopped());
        assert!((120_000..180_000).contains(&budget.elapsed_ms()));
    }
}
