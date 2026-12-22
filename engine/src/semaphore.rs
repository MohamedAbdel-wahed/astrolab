//! A counting semaphore with a bounded acquire, for `limits.max_concurrent_queries`.
//!
//! Waiters block on a condition variable and are woken one at a time by a release, so a burst of
//! callers does not stampede: with the slots full, each waits at most `timeout` and then gets
//! `too_busy`. The semaphore is taken **before planning**, so a refused query has read nothing.
use std::{
    sync::{Arc, Condvar, Mutex, MutexGuard},
    time::{Duration, Instant},
};

/// The slots were all taken for the whole acquire window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Busy;

/// A fixed number of slots.
#[derive(Debug)]
pub struct Semaphore {
    capacity: u64,
    in_use: Mutex<u64>,
    released: Condvar,
}

/// A held slot; dropping it frees the slot on every exit path, panics included.
#[derive(Debug)]
pub struct Permit {
    semaphore: Arc<Semaphore>,
}

impl Semaphore {
    /// A semaphore with `capacity` slots.
    pub fn new(capacity: u64) -> Arc<Self> {
        Arc::new(Self {
            capacity,
            in_use: Mutex::new(0),
            released: Condvar::new(),
        })
    }

    fn lock(&self) -> MutexGuard<'_, u64> {
        // A poisoned counter is still a correct counter: every critical section is one add/sub.
        self.in_use.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Takes a slot, waiting at most `timeout` for one to free up.
    pub fn acquire(self: &Arc<Self>, timeout: Duration) -> Result<Permit, Busy> {
        let deadline = Instant::now() + timeout;
        let mut used = self.lock();
        while *used >= self.capacity {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return Err(Busy);
            };
            if remaining.is_zero() {
                return Err(Busy);
            }
            let (guard, _) = self
                .released
                .wait_timeout(used, remaining)
                .unwrap_or_else(|e| e.into_inner());
            used = guard;
        }
        *used += 1;
        Ok(Permit {
            semaphore: Arc::clone(self),
        })
    }

    /// Slots currently held.
    pub fn in_use(&self) -> u64 {
        *self.lock()
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        let mut used = self.semaphore.lock();
        *used = used.saturating_sub(1);
        drop(used);
        self.semaphore.released.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_past_capacity_and_recovers_on_release() {
        let sem = Semaphore::new(2);
        let a = sem.acquire(Duration::ZERO).unwrap();
        let _b = sem.acquire(Duration::ZERO).unwrap();
        assert_eq!(sem.acquire(Duration::from_millis(10)).unwrap_err(), Busy);
        assert_eq!(sem.in_use(), 2);
        drop(a);
        assert_eq!(sem.in_use(), 1);
        let _c = sem.acquire(Duration::ZERO).unwrap();
    }

    #[test]
    fn a_waiter_is_woken_by_a_release() {
        let sem = Semaphore::new(1);
        let held = sem.acquire(Duration::ZERO).unwrap();
        let waiter = {
            let sem = Arc::clone(&sem);
            std::thread::spawn(move || sem.acquire(Duration::from_secs(5)).is_ok())
        };
        std::thread::sleep(Duration::from_millis(50));
        drop(held);
        assert!(waiter.join().unwrap());
    }
}
