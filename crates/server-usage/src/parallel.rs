//! The usage scan's reads, spread over a few threads.

use std::sync::atomic::{AtomicUsize, Ordering};

/// The most threads a scan reads with, however many cores there are: past this, more threads
/// mostly wait on the disk.
const MAX_WORKERS: usize = 8;

/// How many threads a scan reads with: half the cores, so the server's async workers, the
/// agents it runs and the user's own apps keep the other half while a first read parses
/// gigabytes, and at most [`MAX_WORKERS`].
pub(crate) fn workers() -> usize {
    std::thread::available_parallelism()
        .map_or(1, |cores| cores.get() / 2)
        .clamp(1, MAX_WORKERS)
}

/// `work` done on each item by up to `workers` threads, the calling one among them, with the
/// results in the items' order whichever thread finished first. Items are taken in order, so
/// the longest work goes first when the caller puts it first.
pub(crate) fn map<T: Sync, R: Send>(
    workers: usize,
    items: &[T],
    work: impl Fn(&T) -> R + Sync,
) -> Vec<R> {
    let workers = workers.min(items.len());
    if workers <= 1 {
        return items.iter().map(work).collect();
    }
    let next = AtomicUsize::new(0);
    let run = || {
        let mut done = Vec::new();
        loop {
            let index = next.fetch_add(1, Ordering::Relaxed);
            let Some(item) = items.get(index) else { break };
            done.push((index, work(item)));
        }
        done
    };
    let mut results = std::thread::scope(|scope| {
        // A thread the system will not start leaves its share to the others.
        let helpers: Vec<_> = (1..workers)
            .filter_map(|_| {
                std::thread::Builder::new()
                    .name("usage-scan".into())
                    .spawn_scoped(scope, run)
                    .ok()
            })
            .collect();
        let mut results = run();
        for helper in helpers {
            match helper.join() {
                Ok(done) => results.extend(done),
                Err(panic) => std::panic::resume_unwind(panic),
            }
        }
        results
    });
    results.sort_unstable_by_key(|(index, _)| *index);
    results.into_iter().map(|(_, result)| result).collect()
}
