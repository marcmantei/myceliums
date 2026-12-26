//! The threads that searches run on.
//!
//! An analysis in the same process parses on rayon's shared pool, and a
//! search queued there would wait until it is done.

use std::sync::OnceLock;

use rayon::prelude::*;

/// `f` of every item, in the order of `items`. `init` makes what `f` reuses
/// from one item to the next, such as a buffer.
pub(crate) fn map_init<'t, T, B, R>(
    items: &'t [T],
    init: impl Fn() -> B + Sync + Send,
    f: impl Fn(&mut B, &'t T) -> R + Sync + Send,
) -> Vec<R>
where
    T: Sync,
    R: Send,
{
    static THREADS: OnceLock<Option<rayon::ThreadPool>> = OnceLock::new();
    let threads = THREADS.get_or_init(|| {
        rayon::ThreadPoolBuilder::new()
            .thread_name(|i| format!("search-{i}"))
            .build()
            .ok()
    });
    match threads {
        Some(threads) => threads.install(|| items.par_iter().map_init(init, f).collect()),
        // No threads to be had: slower, same result.
        None => {
            let mut reused = init();
            items.iter().map(|item| f(&mut reused, item)).collect()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn results_are_in_the_order_of_the_items() {
        let items: Vec<usize> = (0..10_000).collect();
        let doubled = map_init(&items, || 2, |factor, item| item * *factor);
        assert!(doubled.iter().enumerate().all(|(i, d)| *d == 2 * i));
    }

    /// During an analysis every thread of rayon's shared pool is parsing.
    #[test]
    fn a_search_does_not_wait_for_the_shared_threads() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{mpsc, Arc, RwLock};
        use std::time::Duration;

        let gate = Arc::new(RwLock::new(()));
        let closed = gate.write().unwrap();
        let busy = Arc::new(AtomicUsize::new(0));
        for _ in 0..rayon::current_num_threads() {
            let (gate, busy) = (Arc::clone(&gate), Arc::clone(&busy));
            rayon::spawn(move || {
                busy.fetch_add(1, Ordering::SeqCst);
                drop(gate.read());
            });
        }
        while busy.load(Ordering::SeqCst) < rayon::current_num_threads() {
            std::thread::sleep(Duration::from_millis(1));
        }

        let (done, answer) = mpsc::channel();
        std::thread::spawn(move || {
            // Enough items that the work is split between threads.
            let found = map_init(&[1; 1_000], || (), |(), one| *one);
            let _ = done.send(found.len());
        });
        let found = answer.recv_timeout(Duration::from_secs(10));
        drop(closed);
        assert_eq!(found, Ok(1_000), "the search waited for the shared threads");
    }
}
