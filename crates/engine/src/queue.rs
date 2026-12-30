//! One track after another, for autoplay. A deck waits for the end of another
//! and starts on that very sample. Nothing here follows a beat: the two decks
//! do not play together, except while a skipped track fades out.

use crate::Engine;

/// A deck that waits for the end of the file on another.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Queued {
    pub(crate) deck: usize,
    pub(crate) after: usize,
}

impl Engine {
    /// The deck that starts when the other one ends, if any.
    pub fn queued_deck(&self) -> Option<usize> {
        self.queued.map(|queued| queued.deck)
    }

    /// Start `deck` now, where it stands. It does not wait for a beat, take a
    /// tempo, or turn sync on, whatever the other deck does.
    pub fn start_alone(&mut self, deck: usize) {
        self.turn_sync_off();
        if let Some(side) = self.decks.get_mut(deck) {
            self.pending_plays[deck] = None;
            // A hold on CUE becomes a start, as with a press of play.
            side.apply(dj_protocol::Command::Play);
        }
    }

    /// `deck` waits for the deck that plays, or for the one that would when
    /// both are paused.
    pub(crate) fn queue_at_end(&mut self, deck: usize) {
        let there = |deck: usize| self.decks[deck].sample_rate().is_some();
        let plays = self.decks[deck].is_playing() && !self.decks[deck].is_previewing_cue();
        if !there(deck) || plays {
            return;
        }
        self.queued = self.other(deck).map(|after| Queued { deck, after });
    }

    /// The track of `deck` was replaced, so what waited for it, or on it, is gone.
    pub(crate) fn drop_queued(&mut self, deck: usize) {
        if self
            .queued
            .is_some_and(|queued| queued.deck == deck || queued.after == deck)
        {
            self.queued = None;
        }
    }

    /// Start the deck that waits once the other is at its end. It is asked by
    /// where that deck stands, not by the moment it stopped, so a deck queued
    /// just too late still starts.
    pub(crate) fn follow_queued(&mut self) {
        let Some(Queued { deck, after }) = self.queued else {
            return;
        };
        let waiting = &self.decks[deck];
        if waiting.is_playing() && !waiting.is_previewing_cue() {
            // Started by hand.
            self.queued = None;
        } else if self.decks[after].at_end() {
            self.queued = None;
            self.start_alone(deck);
        }
    }

    /// The deck fades out and stops. One that waits for it starts at once.
    pub(crate) fn fade_out(&mut self, deck: usize, seconds: f64) {
        let seconds = if seconds.is_finite() { seconds.max(0.0) } else { 0.0 };
        self.pending_plays[deck] = None;
        self.decks[deck].fade_out((seconds * f64::from(self.output_rate)) as u32);
        if let Some(queued) = self.queued.filter(|queued| queued.after == deck) {
            self.queued = None;
            self.start_alone(queued.deck);
        }
    }

    /// Output frames until the deck that is waited for ends, at most `room`.
    pub(crate) fn frames_until_queued(&self, room: usize) -> usize {
        self.queued.map_or(room, |queued| {
            self.decks[queued.after].frames_until_end(room, self.output_rate)
        })
    }
}
