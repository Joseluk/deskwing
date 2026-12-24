//! Doing several things at once, each on a thread of its own.

use std::thread;

/// Calls `work` with every item at the same time, and returns the results in the same order.
pub(super) fn each<T: Sync, R: Send>(items: &[T], work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let [first, rest @ ..] = items else {
        return Vec::new();
    };
    thread::scope(|scope| {
        let work = &work;
        let others: Vec<_> = rest
            .iter()
            .map(|item| scope.spawn(move || work(item)))
            .collect();
        // This thread would only wait, so it takes one.
        let mut results = vec![work(first)];
        results.extend(others.into_iter().map(|other| match other.join() {
            Ok(result) => result,
            Err(panic) => std::panic::resume_unwind(panic),
        }));
        results
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_order() {
        let doubled = each(&[3, 1, 2], |number| number * 2);
        assert_eq!(doubled, [6, 2, 4]);
        assert!(each(&[] as &[u8], |number| *number).is_empty());
    }
}
