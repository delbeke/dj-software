//! How a loaded file reaches the audio callback.
//!
//! Loads on one deck can overlap: a second track is asked for while the first
//! still opens. The newest one wins. Everything that decides so runs under a
//! lock on the threads that load. The callback never takes that lock. It swaps
//! one pointer and gets the file that waits, or nothing.

use std::marker::PhantomData;
use std::sync::atomic::{AtomicPtr, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// One load on one deck. It stays current until the next one is accepted.
#[derive(Debug, Clone)]
pub struct LoadTicket {
    newest: Arc<AtomicU64>,
    id: u64,
}

impl LoadTicket {
    pub fn current(&self) -> bool {
        self.newest.load(Ordering::Acquire) == self.id
    }
}

/// The place where a file waits for the callback of one deck.
pub struct Handover<T> {
    newest: Arc<AtomicU64>,
    /// Held to accept and to offer, so a load cannot be replaced between the
    /// check that it is current and the moment it waits here.
    loading: Mutex<()>,
    waiting: AtomicPtr<T>,
    /// A `T` moves from one thread to another. An `AtomicPtr` does not ask for
    /// `T: Send`, and a mutex does.
    _moves: PhantomData<Mutex<T>>,
}

impl<T> Handover<T> {
    pub fn new() -> Self {
        Self {
            newest: Arc::new(AtomicU64::new(0)),
            loading: Mutex::new(()),
            waiting: AtomicPtr::new(std::ptr::null_mut()),
            _moves: PhantomData,
        }
    }

    /// Start a load. Earlier ones are no longer current, and one that still
    /// waits here is dropped. A file the callback already took is not touched.
    pub fn accept(&self) -> LoadTicket {
        let _loading = self.lock();
        let id = self.newest.fetch_add(1, Ordering::AcqRel) + 1;
        drop(self.take());
        LoadTicket {
            newest: Arc::clone(&self.newest),
            id,
        }
    }

    /// Leave `value` for the callback, unless its load has been replaced.
    pub fn offer(&self, ticket: &LoadTicket, value: T) {
        debug_assert!(Arc::ptr_eq(&ticket.newest, &self.newest), "another deck's ticket");
        let value = Box::new(value);
        let _loading = self.lock();
        if ticket.current() {
            drop(self.swap(Box::into_raw(value)));
        }
    }

    /// Take what waits. One swap, so the callback can call it. The box is the
    /// caller's to free, and the callback has to hand it on for that.
    pub fn take(&self) -> Option<Box<T>> {
        self.swap(std::ptr::null_mut())
    }

    fn swap(&self, next: *mut T) -> Option<Box<T>> {
        let previous = self.waiting.swap(next, Ordering::AcqRel);
        // SAFETY: only `offer` stores a pointer that is not null, from
        // `Box::into_raw`, and the swap took the only copy of it.
        (!previous.is_null()).then(|| unsafe { Box::from_raw(previous) })
    }

    fn lock(&self) -> MutexGuard<'_, ()> {
        // The lock guards no data, so a panic elsewhere left nothing half done.
        self.loading.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl<T> Drop for Handover<T> {
    fn drop(&mut self) {
        drop(self.take());
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize};
    use std::thread;

    use super::*;

    struct Counted<'a>(u64, &'a AtomicUsize);

    impl Drop for Counted<'_> {
        fn drop(&mut self) {
            self.1.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[test]
    fn only_the_newest_load_waits() {
        let freed = AtomicUsize::new(0);
        let slot = Handover::new();
        let first = slot.accept();
        let second = slot.accept();
        assert!(!first.current() && second.current());
        slot.offer(&second, Counted(2, &freed));
        slot.offer(&first, Counted(1, &freed));
        assert_eq!(freed.load(Ordering::Relaxed), 1, "the older one is dropped");
        assert_eq!(slot.take().map(|load| load.0), Some(2));
        assert!(slot.take().is_none());

        slot.offer(&second, Counted(3, &freed));
        slot.accept();
        assert!(slot.take().is_none(), "a new load clears what waits");
        assert_eq!(freed.load(Ordering::Relaxed), 3);
        let last = slot.accept();
        slot.offer(&last, Counted(4, &freed));
        drop(slot);
        assert_eq!(freed.load(Ordering::Relaxed), 4, "nothing leaks");
    }

    #[test]
    fn loads_that_race_arrive_in_order_and_the_last_one_arrives() {
        const EACH: usize = 5_000;
        let freed = AtomicUsize::new(0);
        let slot = Handover::new();
        let done = AtomicBool::new(false);
        let taken = thread::scope(|scope| {
            let loading: Vec<_> = (0..3)
                .map(|_| {
                    scope.spawn(|| {
                        for _ in 0..EACH {
                            let ticket = slot.accept();
                            slot.offer(&ticket, Counted(ticket.id, &freed));
                        }
                    })
                })
                .collect();
            let callback = scope.spawn(|| {
                let mut taken = Vec::new();
                loop {
                    // Read before the take, so the last offer is not missed.
                    let last = done.load(Ordering::Acquire);
                    taken.extend(slot.take().map(|load| load.0));
                    if last {
                        return taken;
                    }
                }
            });
            for thread in loading {
                thread.join().unwrap();
            }
            done.store(true, Ordering::Release);
            callback.join().unwrap()
        });
        assert!(taken.windows(2).all(|pair| pair[0] < pair[1]), "an older load came later");
        assert_eq!(taken.last(), Some(&(3 * EACH as u64)));
        assert_eq!(freed.load(Ordering::Relaxed), 3 * EACH, "each one is freed once");
    }
}
