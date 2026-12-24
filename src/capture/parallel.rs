//! Doing several things at once, each on a thread of its own.

use std::sync::{Mutex, PoisonError};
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

/// Like [`each`], for work that takes the items.
pub(super) fn each_owned<T: Send, R: Send>(items: Vec<T>, work: impl Fn(T) -> R + Sync) -> Vec<R> {
    let items: Vec<_> = items
        .into_iter()
        .map(|item| Mutex::new(Some(item)))
        .collect();
    each(&items, |item| {
        let item = item.lock().unwrap_or_else(PoisonError::into_inner).take();
        work(item.expect("each item is taken once"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_order() {
        let doubled = each(&[3, 1, 2], |number| number * 2);
        assert_eq!(doubled, [6, 2, 4]);
        let texts = vec!["b".to_owned(), "a".to_owned()];
        assert_eq!(each_owned(texts, |text| text + "!"), ["b!", "a!"]);
        assert!(each(&[] as &[u8], |number| *number).is_empty());
    }
}
