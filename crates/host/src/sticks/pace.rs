//! How far a run is, and how long it still takes.
//!
//! Tracks are weighed by their size: one file can be twenty times another. The
//! work besides the copy comes on top, and that is much the same for each. A
//! track that is already there is only read, so it weighs a part of its size.

use std::time::Duration;

/// Before this the speed says little.
const FIRST: Duration = Duration::from_secs(3);
/// Reading a track to compare it, against copying it.
const KNOWN: u64 = 8;
/// Decoding a track and drawing its waves takes about as long as a USB stick
/// takes for this much.
const WORK: u64 = 4 << 20;
/// So a file that is missing or empty still counts as a step.
const LEAST: u64 = 64 << 10;

#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Pace {
    /// The tracks that are not finished, in order. The first is the one at work.
    ahead: std::collections::VecDeque<Step>,
    done: u64,
    /// Copied of the track at work.
    copied: u64,
}

#[derive(Debug, Clone, PartialEq)]
struct Step {
    size: u64,
    known: bool,
}

impl Step {
    fn weight(&self) -> u64 {
        match self.size {
            0 => LEAST,
            size if self.known => (size / KNOWN).max(LEAST),
            size => size + WORK,
        }
    }
}

impl Pace {
    /// The size of every track, and whether it looks to be there already.
    pub(super) fn new(tracks: impl IntoIterator<Item = (u64, bool)>) -> Self {
        Self {
            ahead: tracks.into_iter().map(|(size, known)| Step { size, known }).collect(),
            ..Self::default()
        }
    }

    /// Whether the track at work turned out to be there already.
    pub(super) fn known(&mut self, known: bool) {
        if let Some(step) = self.ahead.front_mut() {
            step.known = known;
        }
    }

    pub(super) fn copied(&mut self, bytes: u64) {
        self.copied += bytes;
    }

    /// The track at work is finished, also when it was left out.
    pub(super) fn next(&mut self) {
        self.copied = 0;
        if let Some(step) = self.ahead.pop_front() {
            self.done += step.weight();
        }
    }

    fn sofar(&self) -> u64 {
        self.done + self.ahead.front().map_or(0, |step| self.copied.min(step.weight()))
    }

    fn total(&self) -> u64 {
        self.done + self.ahead.iter().map(Step::weight).sum::<u64>()
    }

    /// From 0 to 1.
    pub(super) fn part(&self) -> f64 {
        match self.total() {
            0 => 0.0,
            total => self.sofar() as f64 / total as f64,
        }
    }

    /// Seconds, at the speed so far. Nothing while that is not known.
    pub(super) fn left(&self, spent: Duration) -> Option<u64> {
        let part = self.part();
        (spent >= FIRST && part > 0.0)
            .then(|| (spent.as_secs_f64() * (1.0 - part) / part).round() as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: u64 = 1 << 20;

    #[test]
    fn a_large_file_counts_for_more() {
        let mut pace = Pace::new([(6 * MB, false), (86 * MB, false)]);
        assert_eq!(pace.part(), 0.0);
        pace.next();
        assert_eq!(pace.part(), 0.1);
        pace.copied(45 * MB);
        assert_eq!(pace.part(), 0.55);
        assert_eq!(pace.left(Duration::from_secs(55)), Some(45));
        pace.next();
        assert_eq!((pace.part(), pace.left(Duration::from_secs(90))), (1.0, Some(0)));
    }

    #[test]
    fn a_track_that_is_there_takes_little() {
        let mut pace = Pace::new([(80 * MB, true), (86 * MB, false)]);
        pace.next();
        assert_eq!(pace.part(), 0.1);

        // One that looked new and was not makes the work smaller.
        let mut pace = Pace::new([(80 * MB, false), (86 * MB, false)]);
        pace.known(true);
        pace.next();
        assert_eq!(pace.part(), 0.1);
    }

    #[test]
    fn nothing_is_promised_too_early() {
        let mut pace = Pace::new([(10 * MB, false), (0, false)]);
        assert_eq!(pace.left(Duration::from_secs(60)), None, "nothing is done yet");
        pace.copied(5 * MB);
        assert_eq!(pace.left(Duration::from_secs(1)), None);
        // More than the file had when it was measured does not run over.
        pace.copied(50 * MB);
        assert!(pace.part() < 1.0);
        assert_eq!(Pace::default().part(), 0.0);
    }
}
