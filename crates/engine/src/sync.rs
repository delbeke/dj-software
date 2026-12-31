//! Beat sync and the master deck.
//!
//! Sync is one state for the whole mixer. The deck that adapts is the one
//! whose button is pressed, or the one that is loaded or started; a deck that
//! already plays is left alone. The master says which deck leads the mix. It
//! does not decide who adapts.

use dj_protocol::{Command, SyncMode};
use crate::engine::Engine;
use crate::grid::{beat_period, octave_ratio, phase_error, wrap_phase, Playhead};

/// Largest speed change sync will apply while already locked, as a fraction.
const MAX_BEND: f64 = 0.03;
/// Phase error, in beats, that is left alone so the fader does not hunt.
const BEND_DEADZONE: f64 = 0.01;
/// Speed change per beat of phase error, before the `MAX_BEND` cap.
const BEND_GAIN: f64 = 0.25;
/// A pitch bend that moves the beat further than this, in beats, is meant.
/// Less is a brush of the wheel, and sync pulls it back.
const MEANT_BEND: f64 = 0.02;
/// Closer than this, in BPM, two decks play the same tempo. The screen shows
/// two decimals.
const SAME_BPM: f64 = 0.005;
/// A start this close to the beat, in beats, needs no seek and no wait.
const ON_THE_BEAT: f64 = 0.002;
/// How much louder another deck has to be before it takes over as the master:
/// about 2 dB, and a little more so a closed fader cannot win.
const LOUDER: f32 = 1.25;
const LOUDER_FLOOR: f32 = 0.02;

/// Sync and master state of the engine. Sized up front, so nothing allocates.
#[derive(Debug)]
pub(crate) struct Sync {
    mode: SyncMode,
    /// The deck the others are corrected towards: the one that was there when
    /// another adapted.
    anchor: Option<usize>,
    /// Per deck, how many of its beats fall in one shared beat. Two decks at
    /// 70 and 140 differ by a factor of 2.
    beats: Vec<f64>,
    /// Per deck, the phase in beats that sync leaves alone. A grid edit sets
    /// it, so the beat that is heard does not move when the lines do.
    offsets: Vec<f64>,
    /// The deck that was clearly louder already when the DJ chose the master by
    /// hand. It has to fall back and pass it again before it takes over.
    passed_over: Option<usize>,
    /// The master played in the last buffer, so its stop is noticed.
    master_played: bool,
}

impl Sync {
    pub fn new(decks: usize) -> Self {
        Self {
            mode: SyncMode::default(),
            anchor: None,
            beats: vec![1.0; decks],
            offsets: vec![0.0; decks],
            passed_over: None,
            master_played: false,
        }
    }
}

impl Engine {
    pub fn sync_mode(&self) -> SyncMode {
        self.sync.mode
    }

    /// Call after another file, its grid, and its cues are on `deck`. Semi
    /// returns to on, and the new track takes the tempo of the other deck.
    pub fn loaded(&mut self, deck: usize) {
        if deck >= self.decks.len() {
            return;
        }
        self.pending_plays[deck] = None;
        self.follow_tempo(deck);
        // The arm was for the track that was there.
        if self.armed_deck() == Some(deck) {
            self.clear_start_on_next_cue();
        }
        if self.master == Some(deck) {
            self.sync.passed_over = None;
        }
        self.drop_queued(deck);
        if self.sync.anchor == Some(deck) {
            self.sync.anchor = None;
        }
        self.sync.offsets[deck] = 0.0;
        if self.sync.mode == SyncMode::Off {
            return;
        }
        self.sync.mode = SyncMode::On;
        if let Some(other) = self.other(deck) {
            self.engage(deck, other);
        }
    }

    /// The deck `deck` is compared with: one that plays before one that does
    /// not, and then the anchor. Nothing when no other deck has a file.
    pub(crate) fn other(&self, deck: usize) -> Option<usize> {
        (0..self.decks.len())
            .filter(|index| *index != deck && self.decks[*index].sample_rate().is_some())
            .max_by_key(|index| {
                (
                    self.decks[*index].is_playing(),
                    self.sync.anchor == Some(*index),
                    self.master == Some(*index),
                    std::cmp::Reverse(*index),
                )
            })
    }

    /// The other deck when it plays. A hold on CUE is only a listen, and
    /// nothing lines up with it.
    fn other_playing(&self, deck: usize) -> Option<usize> {
        self.other(deck).filter(|other| {
            let other = &self.decks[*other];
            other.is_playing() && !other.is_previewing_cue()
        })
    }

    /// Beats of `deck` per beat of `other`, while the two are linked.
    fn ratio(&self, deck: usize, other: usize) -> f64 {
        self.sync.beats[deck] / self.sync.beats[other]
    }

    /// Both decks have a grid and their tempos fit. Sync holds nothing
    /// otherwise, for example before a track is analysed.
    fn linked(&self, deck: usize, other: usize) -> bool {
        let (Some(own), Some(theirs)) = (self.heard_bpm(deck), self.heard_bpm(other)) else {
            return false;
        };
        (own - theirs * self.ratio(deck, other)).abs() < SAME_BPM
    }

    /// `deck` takes the tempo of `other` and forgets any offset between them.
    /// It does not seek. False when either has no grid.
    fn engage(&mut self, deck: usize, other: usize) -> bool {
        self.sync.anchor = Some(other);
        let (Some(heard), Some(grid)) = (self.heard_bpm(other), self.decks[deck].grid()) else {
            return false;
        };
        if grid.bpm <= 0.0 {
            return false;
        }
        if !self.linked(deck, other) {
            let ratio = octave_ratio(heard, grid.bpm);
            self.sync.beats[deck] = self.sync.beats[other] * ratio;
        }
        let ratio = self.ratio(deck, other);
        self.decks[deck].move_tempo(heard * ratio / grid.bpm);
        self.sync.offsets[deck] = self.sync.offsets[other] * ratio;
        true
    }

    /// The beat sync button.
    pub(crate) fn press_sync(&mut self, deck: usize) {
        if self.sync.mode != SyncMode::Off {
            self.turn_sync_off();
            return;
        }
        self.sync.mode = SyncMode::On;
        if let Some(other) = self.other(deck) {
            self.engage(deck, other);
            if self.decks[deck].is_playing() && self.decks[other].is_playing() {
                self.land(deck, other);
            }
        }
    }

    /// Sync off for both decks. Both tempos stay as they are.
    pub fn turn_sync_off(&mut self) {
        self.sync.mode = SyncMode::Off;
        self.sync.offsets.fill(0.0);
        for deck in &mut self.decks {
            deck.set_rate_bend(1.0);
        }
    }

    /// How far `other` is ahead of `deck` if `deck` were at `position`, in
    /// beats of `deck`, on the grids alone.
    fn grid_error(&self, deck: usize, position: f64, other: usize) -> Option<f64> {
        let playhead = |deck: usize, position: f64| {
            let side = &self.decks[deck];
            let grid = side.grid_at(position)?;
            Some(Playhead {
                position,
                // Where the track has another tempo, sync takes the deck to
                // the BPM it has now.
                tempo: self.heard_bpm(deck)? / grid.bpm,
                sample_rate: side.sample_rate()?,
                grid,
            })
        };
        let leader = playhead(other, self.decks[other].position_frames())?;
        Some(phase_error(leader, playhead(deck, position)?))
    }

    /// The same distance, past the offset a grid edit told sync to keep, and
    /// `later` beats of `deck` from now. Nothing when the tempos do not fit.
    fn error(&self, deck: usize, position: f64, other: usize, later: f64) -> Option<f64> {
        if !self.linked(deck, other) {
            return None;
        }
        let ratio = self.ratio(deck, other);
        let keep = self.sync.offsets[deck] - self.sync.offsets[other] * ratio;
        let error = self.grid_error(deck, position, other)?;
        Some(wrap_phase(error + later - keep, beat_period(ratio)))
    }

    /// Source frames in one beat of `deck` at `position`.
    fn beat_of(&self, deck: usize, position: f64) -> Option<f64> {
        let deck = &self.decks[deck];
        Some(deck.grid_at(position)?.beat_frames(deck.sample_rate()?))
    }

    /// Notice the decks that came to another tempo of their track.
    pub(crate) fn follow_tempos(&mut self) {
        for deck in 0..self.decks.len() {
            self.follow_tempo(deck);
        }
    }

    /// Take the grid of the stretch `deck` is in now. While sync links two
    /// decks, one of them changes speed so that both keep one BPM: the deck
    /// that adapted to the other, or was just moved by hand, and never one
    /// that is heard next to one that is not.
    ///
    /// Not under a hand on the platter, which can cross a change many times.
    fn follow_tempo(&mut self, deck: usize) {
        if self.decks[deck].is_scratching() {
            self.decks[deck].note_jump();
            return;
        }
        let jumped = self.decks[deck].take_jump();
        let Some((stretch, line)) = self.decks[deck].next_stretch() else {
            return;
        };
        let mates = self.mates(deck).unwrap_or(0);
        let step = self.decks[deck].grid().map_or(1.0, |before| line.bpm / before.bpm);
        self.decks[deck].enter_stretch(stretch, line);
        let heard = |deck: &crate::Deck| deck.is_playing() && !deck.is_previewing_cue();
        for other in (0..self.decks.len().min(32)).filter(|other| mates & (1 << other) != 0) {
            let own = match (heard(&self.decks[deck]), heard(&self.decks[other])) {
                (true, false) => false,
                (false, true) => true,
                _ => jumped || self.sync.anchor != Some(deck),
            };
            let (moves, stays) = if own { (deck, other) } else { (other, deck) };
            self.decks[moves].scale_tempo(if own { 1.0 / step } else { step });
            // Past a drift it is another tempo, and half or double time can
            // be nearer now.
            if (step - 1.0).abs() > MAX_BEND {
                self.rematch_octave(moves, stays);
            }
            if own {
                // The next deck is compared with the tempo it has now.
                break;
            }
        }
    }

    fn rematch_octave(&mut self, moves: usize, stays: usize) {
        let (Some(heard), Some(grid)) = (self.heard_bpm(stays), self.decks[moves].grid()) else {
            return;
        };
        let before = self.ratio(moves, stays);
        let ratio = octave_ratio(heard, grid.bpm);
        if ratio != before {
            self.sync.beats[moves] = self.sync.beats[stays] * ratio;
            self.sync.offsets[moves] = self.sync.offsets[stays] * ratio;
            self.decks[moves].scale_tempo(ratio / before);
        }
    }

    /// Put `deck` on the nearest beat of `other`, at most half a beat away.
    fn land(&mut self, deck: usize, other: usize) {
        let position = self.decks[deck].position_frames();
        let error = self.error(deck, position, other, 0.0);
        let (Some(error), Some(beat)) = (error, self.beat_of(deck, position)) else {
            return;
        };
        // A seek resets the stretcher and drops a waiting cue jump, so do not
        // seek when there is nothing to move.
        if error.abs() > ON_THE_BEAT {
            self.decks[deck].seek_frames(position + error * beat);
        }
    }

    /// A hand moved the playhead of a playing deck. While sync is on it goes
    /// back onto the beat, and it is the one that is corrected from now on.
    pub(crate) fn realign(&mut self, deck: usize) {
        self.follow_tempo(deck);
        if self.sync.mode != SyncMode::On || !self.decks[deck].is_playing() {
            return;
        }
        if let Some(other) = self.other_playing(deck) {
            if self.engage(deck, other) {
                self.land(deck, other);
            }
        }
    }

    /// True when sync decides when a press of play on `deck` starts it, and
    /// quantize does not.
    pub(crate) fn sync_places_start(&self, deck: usize) -> bool {
        self.sync.mode == SyncMode::On
            && self.decks[deck].grid().is_some()
            && self
                .other_playing(deck)
                .is_some_and(|other| self.decks[other].grid().is_some())
    }

    /// Output frames until `deck` should start, so that it lands on the beat
    /// of the deck that plays. Nothing when that beat has just been: then it
    /// starts at once, that much further into the track.
    pub(crate) fn wait_for_beat(&mut self, deck: usize) -> Option<f64> {
        let other = self.other_playing(deck)?;
        if !self.engage(deck, other) {
            return None;
        }
        let position = self.decks[deck].position_frames();
        let error = self.error(deck, position, other, 0.0)?;
        let seconds = -error * 60.0 / self.heard_bpm(deck)?;
        (error < -ON_THE_BEAT && seconds.is_finite())
            .then_some(seconds * f64::from(self.output_rate))
    }

    /// Start `deck` now. With sync on it lands on the beat of the deck that
    /// plays. With sync off and the same tempo, the two are linked.
    pub(crate) fn start(&mut self, deck: usize) {
        if let Some(other) = self.other_playing(deck) {
            match self.sync.mode {
                SyncMode::On => {
                    if self.engage(deck, other) {
                        self.land(deck, other);
                    }
                }
                SyncMode::Off if self.same_tempo(deck, other) => {
                    self.engage(deck, other);
                    self.sync.mode = SyncMode::Semi;
                }
                SyncMode::Off | SyncMode::Semi => {}
            }
        }
        self.decks[deck].play();
    }

    /// Half and double time count as the same tempo.
    fn same_tempo(&self, deck: usize, other: usize) -> bool {
        let (Some(own), Some(theirs)) = (self.heard_bpm(deck), self.heard_bpm(other)) else {
            return false;
        };
        own > 0.0
            && [0.5, 1.0, 2.0]
                .iter()
                .any(|ratio| (own - theirs * ratio).abs() < SAME_BPM)
    }

    /// Start `deck` from `start` on the beat of `other`, with sync on.
    pub(crate) fn launch(&mut self, deck: usize, start: f64, other: usize) {
        self.decks[deck].seek_frames(start);
        self.follow_tempo(deck);
        self.sync.mode = SyncMode::On;
        if self.engage(deck, other) {
            self.land(deck, other);
        }
        self.decks[deck].play();
    }

    /// Where a cue jump lands, so that a playing deck stays on the beat. A
    /// late press waits for its own beat first, and `wait` is how many frames.
    pub(crate) fn in_phase(&self, deck: usize, target: f64, wait: f64) -> f64 {
        let on = self.sync.mode == SyncMode::On && self.quantize.master_phase;
        if !on || !self.decks[deck].is_playing() {
            return target;
        }
        let position = self.decks[deck].position_frames();
        let (Some(other), Some(now), Some(there)) = (
            self.other_playing(deck),
            self.beat_of(deck, position),
            self.beat_of(deck, target),
        ) else {
            return target;
        };
        self.error(deck, target, other, wait / now)
            .map_or(target, |error| target + error * there)
    }

    /// Apply a fader move or a glide to `deck`, and take the other deck along
    /// while sync is on or semi.
    pub(crate) fn change_tempo(&mut self, deck: usize, command: Command) {
        let mates = self.mates(deck);
        if let (Command::GlideTempo { to, beats }, Some(other)) =
            (command, self.other_playing(deck))
        {
            // The deck that is heard makes the move, so it is not a jump.
            let along = mates.is_some_and(|mates| mates & (1 << other) != 0);
            if along && !self.decks[deck].is_playing() {
                if let (Some(own), Some(theirs)) =
                    (self.decks[deck].grid(), self.decks[other].grid())
                {
                    let to = own.bpm * to * self.ratio(other, deck) / theirs.bpm;
                    self.decks[other].apply(Command::GlideTempo { to, beats });
                    return;
                }
            }
        }
        self.decks[deck].apply(command);
        self.pull(deck, mates);
    }

    /// The other decks whose tempo fits `deck` now, one bit each. Nothing
    /// when sync is off. Read before a change and handed to `pull` after it.
    pub(crate) fn mates(&self, deck: usize) -> Option<u32> {
        if self.sync.mode == SyncMode::Off {
            return None;
        }
        let mask = (0..self.decks.len().min(32))
            .filter(|other| *other != deck && self.linked(deck, *other))
            .fold(0u32, |mask, other| mask | (1 << other));
        (mask != 0).then_some(mask)
    }

    /// Give those decks the tempo `deck` has now.
    pub(crate) fn pull(&mut self, deck: usize, mates: Option<u32>) {
        let (Some(mates), Some(heard)) = (mates, self.heard_bpm(deck)) else {
            return;
        };
        for other in (0..self.decks.len().min(32)).filter(|other| mates & (1 << other) != 0) {
            let Some(grid) = self.decks[other].grid() else {
                continue;
            };
            let tempo = heard * self.ratio(other, deck) / grid.bpm;
            if (tempo - self.decks[other].tempo()).abs() > 1e-12 {
                self.decks[other].move_tempo(tempo);
            }
        }
    }

    /// Replace a grid by hand without moving what is heard.
    ///
    /// Sync compares grids, so moving the lines looks like a phase error and
    /// the deck would bend to close it. While both decks play, the difference
    /// is kept as an offset. A paused deck starts on its new beat anyway.
    pub(crate) fn edit_grid(&mut self, deck: usize, edit: impl FnOnce(&mut crate::Deck)) {
        let other = match self.sync.mode {
            SyncMode::Off => None,
            SyncMode::Semi | SyncMode::On => self.other(deck),
        };
        let Some(other) = other else {
            edit(&mut self.decks[deck]);
            return;
        };
        if !self.decks[deck].is_playing() || !self.decks[other].is_playing() {
            edit(&mut self.decks[deck]);
            if self.decks[deck].is_playing() {
                self.engage(other, deck);
            } else {
                self.engage(deck, other);
            }
            return;
        }
        let was_linked = self.linked(deck, other);
        let before = self.decks[deck].grid().map(|grid| grid.bpm);
        let position = self.decks[deck].position_frames();
        let old = self.grid_error(deck, position, other);
        edit(&mut self.decks[deck]);
        let (Some(grid), Some(_)) = (self.decks[deck].grid(), self.decks[other].grid()) else {
            return;
        };
        if !was_linked {
            // The first grid arrives while both play. Nothing may jump, so
            // sync only holds what already fits.
            if self.same_tempo(deck, other) {
                self.engage(deck, other);
                self.sync.mode = SyncMode::Semi;
            } else {
                self.turn_sync_off();
            }
            return;
        }
        if before != Some(grid.bpm) && !self.rematch(deck, other) {
            self.turn_sync_off();
            return;
        }
        if let (Some(old), Some(new)) = (old, self.grid_error(deck, position, other)) {
            self.sync.offsets[deck] += new - old;
        }
    }

    /// A corrected BPM corrects the match as well. A step sync could not have
    /// bent through is a different tempo, not a correction: false, and every
    /// deck keeps its speed.
    fn rematch(&mut self, edited: usize, other: usize) -> bool {
        let (moves, stays) = if self.sync.anchor == Some(edited) {
            (other, edited)
        } else {
            (edited, other)
        };
        let (Some(heard), Some(grid)) = (self.heard_bpm(stays), self.decks[moves].grid()) else {
            return false;
        };
        let now = self.decks[moves].tempo();
        let ratio = octave_ratio(heard, grid.bpm);
        let wanted = heard * ratio / grid.bpm;
        if (wanted - now).abs() > now * MAX_BEND {
            return false;
        }
        self.sync.beats[moves] = self.sync.beats[stays] * ratio;
        self.decks[moves].move_tempo(wanted);
        true
    }

    /// Bend every deck a little towards the anchor, and notice a hand that
    /// moves the beat.
    pub(crate) fn update_bends(&mut self) {
        for index in 0..self.decks.len() {
            let mut bend = 1.0;
            if let Some((error, by_hand)) = self.held_error(index) {
                if by_hand {
                    // A nudge is the whole rate change.
                    if error.abs() > MEANT_BEND {
                        self.sync.mode = SyncMode::Semi;
                    }
                } else if error.abs() >= BEND_DEADZONE {
                    bend += (error * BEND_GAIN).clamp(-MAX_BEND, MAX_BEND);
                }
            }
            self.decks[index].set_rate_bend(bend);
        }
    }

    /// The phase error sync is responsible for, and whether a hand is bending
    /// either deck. Nothing while either is paused, scratched, held on its
    /// cue, or in a loop that breaks the beat.
    fn held_error(&self, deck: usize) -> Option<(f64, bool)> {
        if self.sync.mode != SyncMode::On {
            return None;
        }
        let anchor = self.sync.anchor.filter(|anchor| *anchor != deck)?;
        for index in [deck, anchor] {
            let side = &self.decks[index];
            let free = side.is_playing() && !side.is_scratching() && !side.is_previewing_cue();
            if !free || self.loop_breaks_beat(index) {
                return None;
            }
        }
        let error = self.error(deck, self.decks[deck].position_frames(), anchor, 0.0)?;
        let by_hand = self.decks[deck].is_nudging() || self.decks[anchor].is_nudging();
        Some((error, by_hand))
    }

    /// A loop that is not a whole number of beats moves the beat every lap.
    fn loop_breaks_beat(&self, deck: usize) -> bool {
        let Some((start, end)) = self.decks[deck].loop_region() else {
            return false;
        };
        let Some(beats) = self.decks[deck].beats_between(start, end) else {
            return false;
        };
        beats < 0.99 || (beats - beats.round()).abs() > 0.01
    }

    /// The deck that should lead instead of `master`: one that plays while
    /// `master` does not, or one that is clearly louder.
    fn challenger(&self, master: Option<usize>) -> Option<usize> {
        let mut best = master.filter(|deck| self.decks[*deck].is_playing());
        for deck in (0..self.decks.len()).filter(|deck| self.decks[*deck].is_playing()) {
            let wins = best.is_none_or(|best| {
                deck != best && self.level(deck) > self.level(best) * LOUDER + LOUDER_FLOOR
            });
            if wins {
                best = Some(deck);
            }
        }
        best.filter(|best| Some(*best) != master)
    }

    /// The DJ chose the master. It is a change, not a lock: a deck that leads
    /// already does not take it straight back, but the next change counts.
    pub(crate) fn master_chosen(&mut self) {
        self.sync.passed_over = self.master.and(self.challenger(self.master));
        self.sync.master_played = self.master_plays();
    }

    fn master_plays(&self) -> bool {
        self.master
            .is_some_and(|deck| self.decks[deck].is_playing())
    }

    /// Keep the master, or hand it to the deck that leads now. With nothing
    /// playing the last one stays.
    pub(crate) fn elect_master(&mut self) {
        let plays = self.master_plays();
        if self.sync.master_played && !plays {
            self.sync.passed_over = None;
        }
        self.sync.master_played = plays;
        let challenger = self.challenger(self.master);
        if challenger == self.sync.passed_over {
            return;
        }
        self.sync.passed_over = None;
        if challenger.is_some() {
            self.change_master(challenger);
            self.sync.master_played = true;
        }
    }
}
