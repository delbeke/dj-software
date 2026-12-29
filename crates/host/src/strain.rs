//! Whether the callback keeps up with the sound card.
//!
//! The card takes a period of sound at a time, 10 ms on Windows, out of a
//! buffer that holds a little more than two. A callback that is a period late
//! is not heard, because the buffer covers it. One that is later than all the
//! buffer holds leaves a gap. Tried with planned stalls in December 2026: 15 ms
//! left no trace and 25 ms did.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// How long the share of the time in use is averaged over.
const SMOOTH: Duration = Duration::from_millis(500);

/// What the callback found, for the other threads.
#[derive(Default)]
pub(crate) struct Strain {
    late: AtomicU64,
    /// An `f32`: the share of its time the callback needs, 1 for all of it.
    load: AtomicU32,
}

impl Strain {
    /// Buffers that came too late since the start.
    pub(crate) fn late(&self) -> u64 {
        self.late.load(Ordering::Relaxed)
    }

    pub(crate) fn load(&self) -> f32 {
        f32::from_bits(self.load.load(Ordering::Relaxed))
    }
}

/// The callback's own side. One per stream, because the first buffer of a
/// stream tells how much the card holds.
#[derive(Default)]
pub(crate) struct Pace {
    /// Frames the card holds, and what it takes at a time.
    holds: usize,
    period: usize,
    asked: Option<Instant>,
    load: f32,
}

impl Pace {
    /// A buffer of `frames` was asked for at `asked` and ready at `done`.
    pub(crate) fn note(
        &mut self,
        strain: &Strain,
        asked: Instant,
        done: Instant,
        frames: usize,
        rate: u32,
    ) {
        let Some(before) = self.asked.replace(asked) else {
            self.holds = frames;
            return;
        };
        if frames == 0 || rate == 0 {
            return;
        }
        self.period = if self.period == 0 { frames } else { self.period.min(frames) };
        let seconds = |frames: usize| frames as f64 / f64::from(rate);
        // The buffer was full after the last call. The card takes whole
        // periods, and misses the first one that is not all there.
        let covered = (self.holds / self.period + 1) * self.period;
        if done.saturating_duration_since(before).as_secs_f64() > seconds(covered) {
            strain.late.fetch_add(1, Ordering::Relaxed);
        }
        let length = seconds(frames);
        let busy = done.saturating_duration_since(asked).as_secs_f64() / length;
        let part = (length / SMOOTH.as_secs_f64()).min(1.0) as f32;
        self.load += (busy as f32 - self.load) * part;
        strain.load.store(self.load.to_bits(), Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    /// A card like the one it was measured on. Each step is when the callback
    /// is asked, how long it takes, both in ms, and the frames it fills.
    fn run(steps: &[(u64, u64, usize)]) -> Strain {
        let strain = Strain::default();
        let mut pace = Pace::default();
        let start = Instant::now();
        for &(at, takes, frames) in steps {
            let asked = start + Duration::from_millis(at);
            pace.note(&strain, asked, asked + Duration::from_millis(takes), frames, RATE);
        }
        strain
    }

    #[test]
    fn a_late_buffer_counts_only_once_the_card_ran_dry() {
        let steady: Vec<_> = (0..100)
            .map(|n| (n * 10, 1, if n == 0 { 1_056 } else { 480 }))
            .collect();
        assert_eq!(run(&steady).late(), 0);
        let stalled = |takes| run(&[(0, 0, 1_056), (10, 1, 480), (20, takes, 480), (21 + takes, 1, 576)]).late();
        assert_eq!(stalled(15), 0, "the buffer covers it");
        assert_eq!(stalled(25), 1);
        // The thread was not woken in time, though it is quick itself.
        assert_eq!(run(&[(0, 0, 1_056), (10, 1, 480), (55, 1, 1_056), (60, 1, 480)]).late(), 1);
    }

    #[test]
    fn the_load_is_the_share_of_the_time_in_use() {
        let busy: Vec<_> = (0..500).map(|n| (n * 10, 8, 480)).collect();
        let load = run(&busy).load();
        assert!((load - 0.8).abs() < 0.01, "{load}");
        // One slow buffer that does no harm is not a load.
        let mut quiet: Vec<_> = (0..500).map(|n| (n * 10, 1, 480)).collect();
        quiet[499].1 = 9;
        assert!(run(&quiet).load() < 0.15);
    }
}
