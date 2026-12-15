//! Two or more decks summed into one stereo buffer.
//!
//! The master deck is rendered first, then everyone following it. Sync seeks
//! once, when it is engaged, and after that only bends the follower by a few
//! percent. A cue the master has not reached yet can start another deck.

use crate::command::{Command, CueSlot};
use crate::deck::Deck;
use crate::grid::{matched_tempo, phase_error, wrap_phase, BeatGrid, Playhead, Quantize};

/// Most frames rendered between two sync updates. The per-deck buffers are this long.
const CHUNK: usize = 256;
/// Largest speed change sync will apply while already locked, as a fraction.
const MAX_BEND: f64 = 0.03;
/// Phase error, in beats, that is left alone so the fader does not hunt.
const BEND_DEADZONE: f64 = 0.01;
/// Speed change per beat of phase error, before the `MAX_BEND` cap.
const BEND_GAIN: f64 = 0.25;

/// The mix. Decks are numbered from 0 so a later client can open deck 3
/// without a new engine.
pub struct Engine {
    decks: Vec<Deck>,
    buffers: Vec<Vec<[f32; 2]>>,
    gains: Vec<f32>,
    /// 0 is all deck 0, 1 is all deck 1. Ignored when there is only one deck.
    crossfader: f32,
    /// Headphone cue mix. 0 is channel cues, 1 is the gated master.
    cue_mix: f32,
    /// Headphone master-cue button. Gates the master sum into the cue mix.
    master_cue: bool,
    /// Per deck, whether that deck is in the channel-cue sum.
    headphone_cue: Vec<bool>,
    output_rate: u32,
    quantize: Quantize,
    master: Option<usize>,
    /// Deck waiting for the master's next cue.
    armed: Option<usize>,
    /// The master cue that will launch `armed`. Empty while none is ahead.
    armed_at: Option<f64>,
    /// Per deck, the master source frame at which a late play press starts it.
    /// One slot per deck, sized up front, so a press never allocates.
    pending_plays: Vec<Option<f64>>,
}

impl Engine {
    /// Two decks, key lock on, crossfader in the centre.
    pub fn new(output_rate: u32) -> Self {
        Self::with_decks(2, output_rate)
    }

    /// `count` decks, at least one, each with key lock on. `output_rate` is
    /// the sound card's rate; every file is resampled to it while playing.
    pub fn with_decks(count: usize, output_rate: u32) -> Self {
        let count = count.max(1);
        let mut decks = Vec::with_capacity(count);
        for _ in 0..count {
            let mut deck = Deck::new();
            deck.set_key_lock(true);
            decks.push(deck);
        }
        Self {
            buffers: (0..count).map(|_| vec![[0.0; 2]; CHUNK]).collect(),
            gains: vec![1.0; count],
            decks,
            crossfader: 0.5,
            cue_mix: 0.0,
            master_cue: false,
            headphone_cue: vec![false; count],
            output_rate,
            quantize: Quantize::default(),
            master: None,
            armed: None,
            armed_at: None,
            pending_plays: vec![None; count],
        }
    }

    pub fn deck(&self, index: usize) -> Option<&Deck> {
        self.decks.get(index)
    }

    pub fn deck_mut(&mut self, index: usize) -> Option<&mut Deck> {
        self.decks.get_mut(index)
    }

    pub fn deck_count(&self) -> usize {
        self.decks.len()
    }

    /// Channel fader for deck `index`. `0` is silence and `1` is unity.
    /// Negative values stop at 0; an unknown deck is ignored.
    pub fn set_gain(&mut self, index: usize, gain: f32) {
        if let Some(slot) = self.gains.get_mut(index) {
            *slot = gain.max(0.0);
        }
    }

    /// Channel fader for deck `index`, or unity for a deck that does not exist.
    pub fn gain(&self, index: usize) -> f32 {
        self.gains.get(index).copied().unwrap_or(1.0)
    }

    /// `0` is all deck 0, `1` is all deck 1. A value that is not a number is ignored.
    pub fn set_crossfader(&mut self, position: f32) {
        if position.is_finite() {
            self.crossfader = position.clamp(0.0, 1.0);
        }
    }

    pub fn crossfader(&self) -> f32 {
        self.crossfader
    }

    /// Headphone cue mix. `0` is channel cues only and `1` is the gated master.
    /// The channel-cue sum is every deck whose headphone cue is on. With none
    /// on, that side is silence. The master-cue button gates the master sum,
    /// so this fraction reaches the headphones only while that button is on.
    /// A value that is not a number is ignored.
    pub fn set_cue_mix(&mut self, position: f32) {
        if position.is_finite() {
            self.cue_mix = position.clamp(0.0, 1.0);
        }
    }

    /// Headphone cue mix. `0` is channel cues, `1` is the gated master.
    pub fn cue_mix(&self) -> f32 {
        self.cue_mix
    }

    /// Headphone master-cue button. On gates the master sum into the cue mix.
    /// Off leaves that side silent at every cue-mix position. Channel cues
    /// still follow one minus the cue mix.
    pub fn set_master_cue(&mut self, enabled: bool) {
        self.master_cue = enabled;
    }

    /// Whether the master-cue button is gating the master sum into the headphones.
    pub fn master_cue(&self) -> bool {
        self.master_cue
    }

    /// Headphone cue for deck `index`. On adds that deck to the channel-cue
    /// sum. An unknown deck is ignored.
    pub fn set_headphone_cue(&mut self, index: usize, enabled: bool) {
        if let Some(slot) = self.headphone_cue.get_mut(index) {
            *slot = enabled;
        }
    }

    /// Whether deck `index` is in the channel-cue sum. An unknown deck is off.
    pub fn headphone_cue(&self, index: usize) -> bool {
        self.headphone_cue.get(index).copied().unwrap_or(false)
    }

    /// Choose the sync leader. An index past the last deck clears it.
    ///
    /// While another deck is armed, the cue that will fire is read again from
    /// the new leader. Choosing the armed deck itself drops the arm. Clearing
    /// the leader leaves the arm waiting, with no cue until a leader returns.
    pub fn set_master(&mut self, index: Option<usize>) {
        let master = index.filter(|index| *index < self.decks.len());
        if master == self.master {
            return;
        }
        self.master = master;
        self.retarget_armed_cue();
    }

    /// The sync leader. Sync and start-on-next-cue pick one when it is empty.
    pub fn master(&self) -> Option<usize> {
        self.master
    }

    /// Set the snap settings on the engine and on every deck.
    pub fn set_quantize(&mut self, quantize: Quantize) {
        self.quantize = quantize;
        for deck in &mut self.decks {
            deck.set_quantize(quantize);
        }
    }

    /// Arm `deck` to start from its main cue when the master reaches the next
    /// stored cue. Main, hot, and memory cues all count. The arm waits if
    /// nothing is ahead; it does not wrap.
    pub fn arm_start_on_next_cue(&mut self, deck: usize) -> bool {
        if deck >= self.decks.len() {
            return false;
        }
        let Some(master) = self.resolve_master(deck) else {
            return false;
        };
        self.master = Some(master);
        self.armed = Some(deck);
        self.armed_at = self.decks[master].next_cue_after(self.decks[master].position_frames());
        true
    }

    /// The deck waiting for the master's next cue, until it launches.
    pub fn armed_deck(&self) -> Option<usize> {
        self.armed
    }

    /// Drop the deck waiting for the leader's next cue. The leader stays.
    pub fn clear_start_on_next_cue(&mut self) {
        self.armed = None;
        self.armed_at = None;
    }

    /// The cue that will start the armed deck: which deck holds it, and its
    /// source frame. Empty when nothing is armed, the leader is unset, or no
    /// stored cue is ahead.
    pub fn firing_cue(&self) -> Option<(usize, f64)> {
        let frame = self.armed_at?;
        let deck = self.master?;
        Some((deck, frame))
    }

    /// Apply a command from the audio thread, at the start of a buffer.
    /// The crossfader, the master cue, the cue mix, and clearing the arm
    /// ignore `deck`. [`Command::SetMaster`] takes `deck` as the leader, and
    /// a deck past the last one clears it. A headphone cue and a channel
    /// fader use `deck`. A command for a deck that does not exist is dropped.
    /// Sync, play, cue jumps, and the arm go through the engine because they
    /// need the master.
    pub fn apply(&mut self, deck: usize, command: Command) {
        if let Command::SetCrossfader(position) = command {
            self.set_crossfader(position);
            return;
        }
        if let Command::SetMasterCue(enabled) = command {
            self.set_master_cue(enabled);
            return;
        }
        if let Command::SetHeadphoneCue(enabled) = command {
            self.set_headphone_cue(deck, enabled);
            return;
        }
        if let Command::SetCueMix(position) = command {
            self.set_cue_mix(position);
            return;
        }
        if let Command::SetGain(gain) = command {
            self.set_gain(deck, gain);
            return;
        }
        if let Command::SetMaster = command {
            self.set_master((deck < self.decks.len()).then_some(deck));
            return;
        }
        if let Command::ArmStartOnNextCue = command {
            let _ = self.arm_start_on_next_cue(deck);
            return;
        }
        if let Command::ClearStartOnNextCue = command {
            self.clear_start_on_next_cue();
            return;
        }
        if deck >= self.decks.len() {
            return;
        }
        match command {
            Command::Sync => self.engage_sync(deck),
            Command::SetGrid(grid) => self.edit_grid(deck, grid),
            // Play during a cue hold keeps the deck going when CUE comes up.
            // The deck is already moving, so there is no start to delay.
            Command::Play | Command::Pause if self.decks[deck].is_previewing_cue() => {
                self.decks[deck].apply(command);
            }
            Command::CuePress
                if self.decks[deck].is_playing() && !self.decks[deck].is_previewing_cue() =>
            {
                self.apply(deck, Command::ReturnToCue);
            }
            Command::CuePress => {
                self.pending_plays[deck] = None;
                self.decks[deck].apply(command);
            }
            Command::Play => {
                if let Some(at) = self.delayed_play_at(deck) {
                    self.pending_plays[deck] = Some(at);
                } else {
                    self.decks[deck].apply(Command::Play);
                }
            }
            Command::Pause => {
                self.pending_plays[deck] = None;
                self.decks[deck].apply(Command::Pause);
            }
            Command::JumpCue(slot) => self.jump_cue(deck, slot),
            Command::ReturnToCue => {
                if self.decks[deck].cue(CueSlot::Main).is_none() {
                    return;
                }
                self.pending_plays[deck] = None;
                self.return_to_cue(deck);
            }
            Command::SetQuantize(quantize) => self.set_quantize(quantize),
            Command::SetCueSnap(seconds) => {
                for deck in &mut self.decks {
                    deck.apply(Command::SetCueSnap(seconds));
                }
            }
            other => self.decks[deck].apply(other),
        }
    }

    /// Fill `output` with the master sum. The master is rendered before the
    /// decks that follow it, and a cue crossed in this buffer can start an
    /// armed deck on that same sample.
    pub fn process(&mut self, output: &mut [[f32; 2]]) {
        let mut cue = [[0.0f32; 2]; CHUNK];
        let mut offset = 0;
        while offset < output.len() {
            let count = (output.len() - offset).min(CHUNK);
            self.process_buses(&mut output[offset..offset + count], &mut cue[..count]);
            offset += count;
        }
    }

    /// Fill `master` with the master sum and `cue` with the channel-cue sum.
    /// Both buffers receive the same frames, stopping at the shorter one.
    /// `cue` is every deck whose headphone cue is on, after that deck's EQ and
    /// filter and before its channel fader and the crossfader.
    pub fn process_buses(&mut self, master: &mut [[f32; 2]], cue: &mut [[f32; 2]]) {
        let mut offset = 0;
        let len = master.len().min(cue.len());
        while offset < len {
            self.refresh_armed_cue();
            self.fire_master_events();
            let room = (len - offset).min(CHUNK);
            let mut take = self.frames_until_master_event(room);
            if take == 0 {
                self.fire_master_events();
                take = self.frames_until_master_event(room);
                if take == 0 {
                    take = room;
                }
            }
            self.render_chunk(
                &mut master[offset..offset + take],
                &mut cue[offset..offset + take],
            );
            offset += take;
        }
    }

    fn render_chunk(&mut self, master: &mut [[f32; 2]], cue: &mut [[f32; 2]]) {
        self.update_bends();
        let count = master.len();
        let rate = self.output_rate;
        if let Some(master_deck) = self.master {
            if master_deck < self.decks.len() {
                self.decks[master_deck].process(&mut self.buffers[master_deck][..count], rate);
            }
        }
        for index in 0..self.decks.len() {
            if Some(index) == self.master {
                continue;
            }
            self.decks[index].process(&mut self.buffers[index][..count], rate);
        }
        self.mix(master, cue);
    }

    fn mix(&self, master: &mut [[f32; 2]], cue: &mut [[f32; 2]]) {
        debug_assert_eq!(master.len(), cue.len());
        let angle = self.crossfader * std::f32::consts::FRAC_PI_2;
        let deck0 = angle.cos();
        let deck1 = angle.sin();
        let crossed = self.decks.len() >= 2;
        for (index, frame) in master.iter_mut().enumerate() {
            let mut mixed = [0.0f32; 2];
            let mut cued = [0.0f32; 2];
            for deck in 0..self.decks.len() {
                let sample = self.buffers[deck][index];
                let mut gain = self.gains[deck];
                if crossed && deck == 0 {
                    gain *= deck0;
                } else if crossed && deck == 1 {
                    gain *= deck1;
                }
                mixed[0] += sample[0] * gain;
                mixed[1] += sample[1] * gain;
                if self.headphone_cue[deck] {
                    cued[0] += sample[0];
                    cued[1] += sample[1];
                }
            }
            *frame = mixed;
            cue[index] = cued;
        }
    }

    fn update_bends(&mut self) {
        let master = self.master;
        for index in 0..self.decks.len() {
            if !self.decks[index].is_following() || self.decks[index].is_nudging() {
                // A held nudge is the whole rate change. Sync does not add a bend on top.
                self.decks[index].set_rate_bend(1.0);
                continue;
            }
            let Some(master) = master else {
                self.decks[index].set_rate_bend(1.0);
                continue;
            };
            if master == index || self.loop_blocks_bend(index) {
                self.decks[index].set_rate_bend(1.0);
                continue;
            }
            let error = self.follower_error(index, master);
            let correction = if error.abs() < BEND_DEADZONE {
                0.0
            } else {
                (error * BEND_GAIN).clamp(-MAX_BEND, MAX_BEND)
            };
            self.decks[index].set_rate_bend(1.0 + correction);
        }
    }

    fn loop_blocks_bend(&self, deck: usize) -> bool {
        let Some((start, end)) = self.decks[deck].loop_region() else {
            return false;
        };
        let Some(grid) = self.decks[deck].grid() else {
            return false;
        };
        let Some(rate) = self.decks[deck].sample_rate() else {
            return false;
        };
        end - start < grid.beat_frames(rate)
    }

    /// Phase error of `deck` against the master, or 0 when either has no grid.
    fn follower_error(&self, deck: usize, master: usize) -> f64 {
        let position = self.decks[deck].position_frames();
        self.phase_error_at(deck, position, master).unwrap_or(0.0)
    }

    /// How far the master is ahead of `deck` if `deck` were at `position`, in
    /// `deck`'s beats, past the offset a grid edit told sync to keep. Nothing
    /// when either deck lacks a grid or a file.
    fn phase_error_at(&self, deck: usize, position: f64, master: usize) -> Option<f64> {
        let error = self.grid_error_at(deck, position, master)?;
        Some(wrap_phase(error - self.decks[deck].sync_offset()))
    }

    /// The same distance measured on the grids alone.
    fn grid_error_at(&self, deck: usize, position: f64, master: usize) -> Option<f64> {
        let leader = &self.decks[master];
        let follower = &self.decks[deck];
        let leader_grid = leader.grid()?;
        let follower_grid = follower.grid()?;
        Some(phase_error(
            Playhead {
                grid: &leader_grid,
                position: leader.position_frames(),
                tempo: leader.tempo(),
                sample_rate: leader.sample_rate()?,
            },
            Playhead {
                grid: &follower_grid,
                position,
                tempo: follower.tempo(),
                sample_rate: follower.sample_rate()?,
            },
        ))
    }

    /// Replace a grid by hand without moving what is heard.
    ///
    /// Sync compares grids, so moving the lines looks like a phase error and
    /// the deck would bend to close it. Every deck that sync holds on either
    /// side of this grid takes the difference as the offset to keep.
    fn edit_grid(&mut self, deck: usize, grid: Option<BeatGrid>) {
        let before = self.decks[deck].grid().map(|grid| grid.bpm);
        self.shift_offsets(deck, -1.0);
        self.decks[deck].set_grid(grid);
        let after = self.decks[deck].grid().map(|grid| grid.bpm);
        if before != after {
            self.rematch(deck);
        }
        self.shift_offsets(deck, 1.0);
    }

    /// A deck sync holds, with `edited` on either side of it.
    fn held_against(&self, index: usize, edited: usize) -> Option<usize> {
        let master = self.master.filter(|master| *master != index)?;
        let touched = index == edited || master == edited;
        (touched && self.decks[index].is_following()).then_some(master)
    }

    fn shift_offsets(&mut self, edited: usize, sign: f64) {
        for index in 0..self.decks.len() {
            let Some(master) = self.held_against(index, edited) else {
                continue;
            };
            let position = self.decks[index].position_frames();
            let error = self.grid_error_at(index, position, master).unwrap_or(0.0);
            let offset = self.decks[index].sync_offset() + sign * error;
            self.decks[index].set_sync_offset(offset);
        }
    }

    /// A corrected BPM corrects the match as well. A step sync could not have
    /// bent through is a different tempo, not a correction: the deck keeps
    /// its speed and sync lets go.
    fn rematch(&mut self, edited: usize) {
        for index in 0..self.decks.len() {
            let Some(master) = self.held_against(index, edited) else {
                continue;
            };
            let (Some(leader), Some(follower)) =
                (self.decks[master].grid(), self.decks[index].grid())
            else {
                continue;
            };
            let now = self.decks[index].tempo();
            let wanted = matched_tempo(leader.bpm, self.decks[master].tempo(), follower.bpm);
            if (wanted - now).abs() <= now * MAX_BEND {
                self.decks[index].move_tempo(wanted);
            } else {
                self.decks[index].set_following(false);
            }
        }
    }

    fn engage_sync(&mut self, deck: usize) {
        let Some(master) = self.resolve_master(deck) else {
            return;
        };
        self.master = Some(master);
        self.decks[deck].set_sync_offset(0.0);
        self.match_tempo(deck, master);
        self.align_phase(deck, master);
        self.decks[deck].set_following(true);
    }

    fn match_tempo(&mut self, deck: usize, master: usize) {
        let Some(leader) = self.decks[master].grid() else {
            return;
        };
        let Some(follower) = self.decks[deck].grid() else {
            return;
        };
        let tempo =
            matched_tempo(leader.bpm, self.decks[master].tempo(), follower.bpm);
        self.decks[deck].move_tempo(tempo);
    }

    fn align_phase(&mut self, deck: usize, master: usize) {
        let error = self.follower_error(deck, master);
        // A seek resets the stretcher and drops a waiting cue jump, so do not
        // seek when there is nothing to move, for example when a grid is missing.
        if error == 0.0 {
            return;
        }
        let Some(grid) = self.decks[deck].grid() else {
            return;
        };
        let Some(rate) = self.decks[deck].sample_rate() else {
            return;
        };
        let target = self.decks[deck].position_frames() + error * grid.beat_frames(rate);
        self.decks[deck].seek_frames(target);
    }

    fn jump_cue(&mut self, deck: usize, slot: CueSlot) {
        let Some(mut target) = self.decks[deck].cue(slot) else {
            return;
        };
        target = self.slide_onto_master(deck, target);
        let snap = self.decks[deck].quantize().cue_jump;
        self.decks[deck].call_cue(slot, target, snap);
    }

    fn return_to_cue(&mut self, deck: usize) {
        let Some(mut target) = self.decks[deck].cue(CueSlot::Main) else {
            return;
        };
        target = self.slide_onto_master(deck, target);
        let snap = self.decks[deck].quantize().cue_jump;
        self.decks[deck].jump_then_pause(target, snap);
    }

    /// Move a landing by at most half a division so it shares the master's phase.
    fn slide_onto_master(&self, deck: usize, target: f64) -> f64 {
        if !self.quantize.use_master_phase || !self.decks[deck].is_following() {
            return target;
        }
        let Some(master) = self.master else {
            return target;
        };
        if master == deck {
            return target;
        }
        let Some(grid) = self.decks[deck].grid() else {
            return target;
        };
        let Some(rate) = self.decks[deck].sample_rate() else {
            return target;
        };
        let Some((prev, next)) = grid.neighbours(target, rate, self.quantize.division) else {
            return target;
        };
        let half = (next - prev) * 0.5;
        let Some(error) = self.phase_error_at(deck, target, master) else {
            return target;
        };
        let delta = (error * grid.beat_frames(rate)).clamp(-half, half);
        target + delta
    }

    fn delayed_play_at(&self, deck: usize) -> Option<f64> {
        if !self.quantize.play_start || self.decks[deck].is_playing() {
            return None;
        }
        let master = self.master.filter(|master| *master != deck)?;
        let leader = &self.decks[master];
        if !leader.is_playing() {
            return None;
        }
        let grid = leader.grid()?;
        let rate = leader.sample_rate()?;
        if !grid.in_second_half(leader.position_frames(), rate, self.quantize.division) {
            return None;
        }
        grid.neighbours(leader.position_frames(), rate, self.quantize.division)
            .map(|(_, next)| next)
    }

    fn resolve_master(&self, deck: usize) -> Option<usize> {
        if let Some(master) = self.master {
            if master != deck && master < self.decks.len() {
                return Some(master);
            }
        }
        (0..self.decks.len()).find(|index| *index != deck)
    }

    fn retarget_armed_cue(&mut self) {
        if self.armed.is_none() {
            return;
        }
        if self.master.is_some() && self.master == self.armed {
            self.armed = None;
            self.armed_at = None;
            return;
        }
        self.armed_at = None;
        self.refresh_armed_cue();
    }

    fn refresh_armed_cue(&mut self) {
        if self.armed.is_none() || self.armed_at.is_some() {
            return;
        }
        let Some(master) = self.master else {
            return;
        };
        let position = self.decks[master].position_frames();
        self.armed_at = self.decks[master].next_cue_after(position);
    }

    fn frames_until_master_event(&self, room: usize) -> usize {
        let Some(at) = self.next_event_at() else {
            return room;
        };
        let Some(master) = self.master else {
            return room;
        };
        let deck = &self.decks[master];
        if !deck.is_playing() {
            return room;
        }
        let step = deck.playback_step(self.output_rate);
        if step <= 1e-12 {
            return room;
        }
        let dist = at - deck.position_frames();
        if dist <= 0.0 {
            return 0;
        }
        let frames = (dist / step).ceil() as usize;
        frames.clamp(1, room)
    }

    fn next_event_at(&self) -> Option<f64> {
        let master = self.master?;
        let position = self.decks[master].position_frames();
        let mut at = None;
        if self.armed.is_some() {
            if let Some(cue) = self.armed_at {
                if cue > position + 1e-9 {
                    at = Some(cue);
                }
            }
        }
        for &play_at in self.pending_plays.iter().flatten() {
            if play_at > position + 1e-9 {
                at = Some(at.map_or(play_at, |current: f64| current.min(play_at)));
            }
        }
        at
    }

    fn fire_master_events(&mut self) {
        let Some(master) = self.master else {
            return;
        };
        let position = self.decks[master].position_frames();
        if let (Some(deck), Some(at)) = (self.armed, self.armed_at) {
            if position + 1e-6 >= at {
                self.armed = None;
                self.armed_at = None;
                self.launch_aligned(deck, master);
            }
        }
        for (deck, pending) in self.decks.iter_mut().zip(&mut self.pending_plays) {
            if pending.is_some_and(|at| position + 1e-6 >= at) {
                *pending = None;
                deck.play();
            }
        }
    }

    fn launch_aligned(&mut self, deck: usize, master: usize) {
        if deck >= self.decks.len() || deck == master {
            return;
        }
        let start = self.decks[deck].cue(CueSlot::Main).unwrap_or(0.0);
        self.decks[deck].seek_frames(start);
        self.decks[deck].set_sync_offset(0.0);
        self.match_tempo(deck, master);
        self.align_phase(deck, master);
        self.decks[deck].set_following(true);
        self.decks[deck].play();
    }

    /// Heard BPM of a deck, or nothing when it has no grid.
    pub fn heard_bpm(&self, index: usize) -> Option<f64> {
        let deck = self.decks.get(index)?;
        Some(deck.grid()?.bpm * deck.tempo())
    }
}
