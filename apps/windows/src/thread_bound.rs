//! A value only the thread that made it may use.
//!
//! COM lets an object be called, and let go for the last time, from any
//! thread, so `windows-core` takes only objects that are `Send` and `Sync`.
//! TSF calls a text service on the thread that made it, and what one keeps
//! is made for that; but it runs inside other people's applications, which
//! nothing keeps from calling it elsewhere. Asserting that they do not would
//! make such a call undefined behaviour, so the thread is checked instead.

use std::mem::ManuallyDrop;
use std::thread::{self, ThreadId};

pub(crate) struct ThreadBound<T> {
    value: ManuallyDrop<T>,
    thread: ThreadId,
}

// SAFETY: another thread gets no reference to the value, from `get` or by
// dropping it.
unsafe impl<T> Send for ThreadBound<T> {}
unsafe impl<T> Sync for ThreadBound<T> {}

impl<T> ThreadBound<T> {
    pub(crate) fn new(value: T) -> Self {
        Self {
            value: ManuallyDrop::new(value),
            thread: thread::current().id(),
        }
    }

    /// The value, or `None` on another thread than the one that made it.
    pub(crate) fn get(&self) -> Option<&T> {
        self.is_here().then(|| &*self.value)
    }

    fn is_here(&self) -> bool {
        thread::current().id() == self.thread
    }
}

impl<T> Drop for ThreadBound<T> {
    /// On another thread the value is left behind: dropping it there would
    /// use it there.
    fn drop(&mut self) {
        if self.is_here() {
            // SAFETY: dropped once, as `self` is.
            unsafe { ManuallyDrop::drop(&mut self.value) };
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    struct Counted(Arc<AtomicUsize>);

    impl Drop for Counted {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn the_thread_that_made_the_value_uses_it() {
        let bound = ThreadBound::new(Rc::new(Cell::new(1)));
        bound.get().expect("the same thread").set(2);
        assert_eq!(bound.get().map(|value| value.get()), Some(2));
    }

    #[test]
    fn another_thread_gets_nothing() {
        let bound = ThreadBound::new(Rc::new(1));
        thread::scope(|scope| {
            scope.spawn(|| assert!(bound.get().is_none()));
        });
        assert!(bound.get().is_some());
    }

    #[test]
    fn the_value_is_dropped_on_its_thread() {
        let drops = Arc::new(AtomicUsize::new(0));
        drop(ThreadBound::new(Counted(drops.clone())));
        assert_eq!(drops.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_value_let_go_on_another_thread_is_not_dropped() {
        let drops = Arc::new(AtomicUsize::new(0));
        let bound = ThreadBound::new(Counted(drops.clone()));
        thread::spawn(move || drop(bound))
            .join()
            .expect("dropping elsewhere does not panic");
        assert_eq!(drops.load(Ordering::SeqCst), 0);
    }
}
