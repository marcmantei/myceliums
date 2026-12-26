//! How long a thread has computed.

use std::time::{Duration, Instant};

/// Measures the processor time of the thread that started it. The time in
/// which other threads ran, or the thread waited for the disk, does not count.
/// Where the platform has no such clock, all the time that passed does.
pub(super) struct ThreadTimer {
    started: Instant,
    computed_before: Option<Duration>,
}

impl ThreadTimer {
    pub(super) fn start() -> Self {
        Self {
            started: Instant::now(),
            computed_before: processor_time(),
        }
    }

    /// Whether the thread has computed for longer than `budget`. Asks on the
    /// thread that started the timer.
    pub(super) fn exceeds(&self, budget: Duration) -> bool {
        // A thread computes at most as long as time passes, which is the
        // cheaper clock.
        self.started.elapsed() > budget
            && match (self.computed_before, processor_time()) {
                (Some(before), Some(now)) => now.saturating_sub(before) > budget,
                _ => true,
            }
    }
}

/// The processor time this thread has used since it began.
#[cfg(unix)]
fn processor_time() -> Option<Duration> {
    let mut time = std::mem::MaybeUninit::<libc::timespec>::uninit();
    // SAFETY: clock_gettime writes a timespec to the valid pointer; it is read
    // only when the call says that it did.
    unsafe {
        (libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, time.as_mut_ptr()) == 0).then(|| {
            let time = time.assume_init();
            Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
        })
    }
}

#[cfg(not(unix))]
fn processor_time() -> Option<Duration> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(unix)]
    fn waiting_does_not_count() {
        let timer = ThreadTimer::start();
        std::thread::sleep(Duration::from_millis(60));
        assert!(!timer.exceeds(Duration::from_millis(20)));
    }

    #[test]
    fn computing_counts() {
        let budget = Duration::from_millis(20);
        let timer = ThreadTimer::start();
        while !timer.exceeds(budget) {
            assert!(timer.started.elapsed() < Duration::from_secs(60));
        }
        assert!(timer.started.elapsed() > budget);
    }
}
