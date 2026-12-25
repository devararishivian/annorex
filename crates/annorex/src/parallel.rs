//! Independent calls at the same time. One `rex` call starts a process and takes some 20 ms, so calls that
//! do not need each other must not wait for each other.

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

/// The most calls of one [`map`] at the same time.
pub const LIMIT: usize = 8;

/// The results of `a` and `b`, which run at the same time.
pub fn both<A, B: Send>(a: impl FnOnce() -> A, b: impl FnOnce() -> B + Send) -> (A, B) {
    std::thread::scope(|scope| {
        let b = scope.spawn(b);
        let a = a();
        (a, b.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic)))
    })
}

/// `f` of each item, in the order of `items`. A maximum of [`LIMIT`] calls run at the same time.
pub fn map<'a, T: Sync, U: Send>(items: &'a [T], f: impl Fn(&'a T) -> U + Sync) -> Vec<U> {
    if items.len() < 2 {
        return items.iter().map(f).collect();
    }
    let next = AtomicUsize::new(0);
    let done = Mutex::new(Vec::with_capacity(items.len()));
    std::thread::scope(|scope| {
        for _ in 0..items.len().min(LIMIT) {
            scope.spawn(|| {
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(item) = items.get(index) else { return };
                    let result = f(item);
                    done.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push((index, result));
                }
            });
        }
    });
    let mut done = done.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner);
    done.sort_by_key(|(index, _)| *index);
    done.into_iter().map(|(_, result)| result).collect()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn map_keeps_the_order_and_the_limit() {
        let (running, most) = (AtomicUsize::new(0), AtomicUsize::new(0));
        let items: Vec<u64> = (0..40).collect();
        let result = map(&items, |item| {
            most.fetch_max(running.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
            // The first items take the longest, so they end after later ones.
            std::thread::sleep(Duration::from_millis(5 - item % 5));
            running.fetch_sub(1, Ordering::SeqCst);
            item * 2
        });
        assert_eq!(result, items.iter().map(|item| item * 2).collect::<Vec<_>>());
        let most = most.into_inner();
        assert!((2..=LIMIT).contains(&most), "{most} at the same time");
    }

    #[test]
    fn map_of_nothing_is_nothing() {
        assert_eq!(map(&[] as &[u8], |item| *item), Vec::<u8>::new());
    }

    #[test]
    fn both_runs_the_two_calls_at_the_same_time() {
        // Each side waits for the other one, so calls one after the other would never end.
        let barrier = std::sync::Barrier::new(2);
        assert_eq!(both(|| (barrier.wait(), 1).1, || (barrier.wait(), "b").1), (1, "b"));
    }
}
