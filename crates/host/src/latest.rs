//! The newest value of something the audio callback publishes.
//!
//! There are three places for it. The callback writes in one, readers look at
//! another, and the third holds the newest finished value. Each side swaps its
//! own place for the third, so a reader never sees half of a value. Readers
//! take turns on a lock, and the callback never touches that lock.

use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Mutex, PoisonError};

/// Set beside the place in `newest` until a reader has taken it.
const FRESH: u8 = 0b100;
/// `writing` while a publish is on its way.
const TAKEN: u8 = u8::MAX;

pub struct Latest<T> {
    places: [UnsafeCell<T>; 3],
    /// The place the next publish writes in.
    writing: AtomicU8,
    /// The place with the newest finished value.
    newest: AtomicU8,
    /// The place readers look at.
    reading: Mutex<u8>,
}

// SAFETY: `writing`, `newest`, and `reading` hold three different places, and
// a swap only trades them. `publish` has a place to itself from the swap that
// takes it out of `writing`, and `read` has its own while it holds the lock.
unsafe impl<T: Send> Sync for Latest<T> {}

impl<T: Copy> Latest<T> {
    pub fn new(value: T) -> Self {
        Self {
            places: std::array::from_fn(|_| UnsafeCell::new(value)),
            writing: AtomicU8::new(0),
            newest: AtomicU8::new(1),
            reading: Mutex::new(2),
        }
    }

    /// Make `value` the newest. This neither waits nor allocates. Only one
    /// callback runs at a time. A second one that publishes in the same moment
    /// is left out.
    pub fn publish(&self, value: T) {
        let place = self.writing.swap(TAKEN, Ordering::Acquire);
        if place == TAKEN {
            return;
        }
        // SAFETY: see the `Sync` impl. A `Copy` value has nothing to drop.
        unsafe { *self.places[usize::from(place)].get() = value };
        let before = self.newest.swap(place | FRESH, Ordering::AcqRel);
        self.writing.store(before & !FRESH, Ordering::Release);
    }

    /// Look at the newest value. `look` must not read this again.
    pub fn read<R>(&self, look: impl FnOnce(&T) -> R) -> R {
        // A `look` that panicked changed nothing, so the lock is still good.
        let mut place = self.reading.lock().unwrap_or_else(PoisonError::into_inner);
        if self.newest.load(Ordering::Relaxed) & FRESH != 0 {
            *place = self.newest.swap(*place, Ordering::AcqRel) & !FRESH;
        }
        // SAFETY: see the `Sync` impl.
        look(unsafe { &*self.places[usize::from(*place)].get() })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;
    use std::thread;

    use super::*;

    #[test]
    fn a_reader_gets_the_newest_value_and_keeps_it() {
        let latest = Latest::new(0);
        assert_eq!(latest.read(|value| *value), 0);
        for value in 1..10 {
            latest.publish(value);
            if value % 3 == 0 {
                assert_eq!(latest.read(|value| *value), value);
                assert_eq!(latest.read(|value| *value), value);
            }
        }
    }

    #[test]
    fn no_reader_sees_half_a_value_or_an_older_one() {
        let latest = Latest::new([0u64; 200]);
        let done = AtomicBool::new(false);
        thread::scope(|scope| {
            for _ in 0..2 {
                scope.spawn(|| {
                    let mut last = 0;
                    while !done.load(Ordering::Acquire) {
                        let seen = latest.read(|value| *value);
                        assert!(seen.iter().all(|word| *word == seen[0]), "a torn value");
                        assert!(seen[0] >= last, "{} after {last}", seen[0]);
                        last = seen[0];
                    }
                });
            }
            for value in 1..=100_000 {
                latest.publish([value; 200]);
            }
            done.store(true, Ordering::Release);
        });
        assert_eq!(latest.read(|value| value[0]), 100_000);
    }
}
