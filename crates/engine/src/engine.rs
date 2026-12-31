//! Two or more decks summed into one stereo buffer.
//!
//! Sync and the choice of the master deck are in `sync.rs`. A cue the master
//! has not reached yet can start another deck.

use dj_protocol::{ColorFx, Command, CueSlot, FxTarget, Quantize};
use crate::deck::Deck;
use crate::echo::Echo;
use crate::eq::Glide;
use crate::limiter::Limiter;
use crate::queue::Queued;
use crate::sync::Sync;

/// Most frames rendered between two sync updates. The per-deck buffers are this long.
const CHUNK: usize = 256;
/// How long switching the crossfader on or off takes.
const CROSSFADER_SWITCH_SECONDS: f64 = 0.01;
/// How long a turn of TRIM or a new auto gain takes to be heard in full, so it
/// does not crackle.
const TRIM_SECONDS: f64 = 0.01;
/// How long a move of a channel fader or the crossfader takes to be heard in full.
const FADER_SECONDS: f64 = 0.01;

/// How slowly a level meter falls, about 29 dB in a second. It rises at once.
const METER_SECONDS: f64 = 0.3;

/// The gains in front of the channel fader: the track's own, which the deck
/// applies before its EQ, and the TRIM knob after it.
struct Strip {
    /// Brings this track to the common loudness.
    auto: f32,
    /// `auto`, or 1 while auto gain is off. Only moves while the deck is stopped.
    applied: f32,
    trim: f32,
    /// `trim`, as heard.
    heard: Glide,
    /// The peak after both gains, EQ, and filter, falling slowly.
    level: f32,
}

impl Strip {
    fn new() -> Self {
        Self {
            auto: 1.0,
            applied: 1.0,
            trim: 1.0,
            heard: Glide::at(1.0),
            level: 0.0,
        }
    }
}

/// The mix. Decks are numbered from 0 so a later client can open deck 3
/// without a new engine.
pub struct Engine {
    pub(crate) decks: Vec<Deck>,
    buffers: Vec<Vec<[f32; 2]>>,
    /// The channel faders. A move glides, so it does not click.
    gains: Vec<Glide>,
    strips: Vec<Strip>,
    auto_gain_on: bool,
    /// 0 is all deck 0, 1 is all deck 1. Ignored when there is only one deck.
    crossfader: Glide,
    /// Whether the crossfader is in the mix.
    crossfader_on: bool,
    /// 1 while the crossfader is in the mix and 0 while it is not. The switch
    /// glides, so it does not click.
    crossfader_in: Glide,
    /// Headphone cue mix. 0 is channel cues, 1 is the gated master.
    cue_mix: f32,
    /// Headphone master-cue button. Gates the master sum into the cue mix.
    master_cue: bool,
    /// Per deck, whether that deck is in the channel-cue sum.
    headphone_cue: Vec<bool>,
    /// What the channel knobs play. One choice for all decks.
    color_fx: ColorFx,
    color_fx_on: bool,
    /// The one effect, on a channel or on the mix.
    echo: Echo,
    /// The main output, then the headphones.
    limiters: [Limiter; 2],
    pub(crate) output_rate: u32,
    pub(crate) quantize: Quantize,
    pub(crate) sync: Sync,
    /// The deck that leads the mix.
    pub(crate) master: Option<usize>,
    /// Deck waiting for the master's next cue.
    armed: Option<usize>,
    /// The master cue that will launch `armed`. Empty while none is ahead.
    armed_at: Option<f64>,
    /// Deck waiting for the end of the other one. See `queue.rs`.
    pub(crate) queued: Option<Queued>,
    /// Per deck, the output frames left until a play press that came before
    /// the beat starts it. Counted on the output, so a loop or a pause on the
    /// other deck cannot hold it up. One slot per deck, so a press never
    /// allocates.
    pub(crate) pending_plays: Vec<Option<f64>>,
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
        for index in 0..count {
            let mut deck = Deck::new();
            deck.set_key_lock(true);
            deck.seed_noise(index as u32);
            decks.push(deck);
        }
        Self {
            buffers: (0..count).map(|_| vec![[0.0; 2]; CHUNK]).collect(),
            gains: (0..count).map(|_| Glide::at(1.0)).collect(),
            strips: (0..count).map(|_| Strip::new()).collect(),
            auto_gain_on: true,
            decks,
            crossfader: Glide::at(0.5),
            crossfader_on: true,
            crossfader_in: Glide::at(1.0),
            cue_mix: 0.0,
            master_cue: false,
            headphone_cue: vec![false; count],
            color_fx: ColorFx::default(),
            color_fx_on: true,
            echo: Echo::new(count, output_rate),
            limiters: [Limiter::new(output_rate), Limiter::new(output_rate)],
            output_rate,
            quantize: Quantize::default(),
            sync: Sync::new(count),
            master: None,
            armed: None,
            armed_at: None,
            queued: None,
            pending_plays: vec![None; count],
        }
    }

    /// Go on at another sound card's rate. The decks, the mixer, and the
    /// settings of the effect stay; repeats that still sound are dropped.
    /// Allocates, so it belongs between two sound cards and not on the callback.
    pub fn set_output_rate(&mut self, rate: u32) {
        if rate == self.output_rate {
            return;
        }
        let scale = f64::from(rate) / f64::from(self.output_rate.max(1));
        for left in self.pending_plays.iter_mut().flatten() {
            *left *= scale;
        }
        for gain in &mut self.gains {
            *gain = Glide::at(gain.target);
        }
        self.crossfader = Glide::at(self.crossfader.target);
        self.crossfader_in = Glide::at(self.crossfader_in.target);
        self.echo = self.echo.at_rate(rate);
        self.limiters = [Limiter::new(rate), Limiter::new(rate)];
        self.output_rate = rate;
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
    /// Negative values stop at 0; an unknown deck, and a value that is not a
    /// number, are ignored. It applies at once. [`Command::SetGain`] glides.
    pub fn set_gain(&mut self, index: usize, gain: f32) {
        if let Some(slot) = self.gains.get_mut(index).filter(|_| gain.is_finite()) {
            *slot = Glide::at(gain.max(0.0));
        }
    }

    fn move_gain(&mut self, index: usize, gain: f32) {
        let frames = self.fader_frames();
        if let Some(slot) = self.gains.get_mut(index).filter(|_| gain.is_finite()) {
            slot.aim(gain.max(0.0), frames);
        }
    }

    fn fader_frames(&self) -> u32 {
        (f64::from(self.output_rate) * FADER_SECONDS) as u32
    }

    /// Channel fader for deck `index`, or unity for a deck that does not exist.
    pub fn gain(&self, index: usize) -> f32 {
        self.gains.get(index).map_or(1.0, |gain| gain.target)
    }

    /// See [`Command::SetTrim`].
    pub fn set_trim(&mut self, index: usize, trim: f32) {
        if let Some(strip) = self.strips.get_mut(index).filter(|_| trim.is_finite()) {
            strip.trim = trim.max(0.0);
        }
    }

    /// The TRIM knob of deck `index`, or unity for a deck that does not exist.
    pub fn trim(&self, index: usize) -> f32 {
        self.strips.get(index).map_or(1.0, |strip| strip.trim)
    }

    /// The gain that brings the track on deck `index` to the common loudness.
    /// Call it when a file goes on the deck: it applies at once, also when
    /// the deck plays, because the old track is gone.
    pub fn set_auto_gain(&mut self, index: usize, gain: f32) {
        let on = self.auto_gain_on;
        if let Some(strip) = self.strips.get_mut(index).filter(|_| gain.is_finite()) {
            strip.auto = gain.max(0.0);
            strip.applied = if on { strip.auto } else { 1.0 };
            self.decks[index].set_track_gain(strip.applied);
        }
    }

    /// The auto gain heard on deck `index` now, without TRIM.
    pub fn auto_gain(&self, index: usize) -> f32 {
        self.strips.get(index).map_or(1.0, |strip| strip.applied)
    }

    /// See [`Command::SetAutoGainOn`].
    pub fn set_auto_gain_on(&mut self, on: bool) {
        self.auto_gain_on = on;
    }

    pub fn auto_gain_on(&self) -> bool {
        self.auto_gain_on
    }

    /// The level meter of deck `index`: its peak before the channel fader, with
    /// auto gain, TRIM, EQ, and filter in it. `1` is full scale.
    pub fn channel_level(&self, index: usize) -> f32 {
        self.strips.get(index).map_or(0.0, |strip| strip.level)
    }

    /// How far the limiter turned the main output down, as a gain: 1 is not at
    /// all. It falls back over a second, so a screen can follow it.
    pub fn limiting(&self) -> f32 {
        self.limiters[0].meter()
    }

    /// `0` is all deck 0, `1` is all deck 1. A value that is not a number is ignored.
    /// It applies at once. [`Command::SetCrossfader`] glides.
    pub fn set_crossfader(&mut self, position: f32) {
        if position.is_finite() {
            self.crossfader = Glide::at(position.clamp(0.0, 1.0));
        }
    }

    fn move_crossfader(&mut self, position: f32) {
        let frames = self.fader_frames();
        if position.is_finite() {
            self.crossfader.aim(position.clamp(0.0, 1.0), frames);
        }
    }

    /// Where the crossfader stands, also while it is switched off.
    pub fn crossfader(&self) -> f32 {
        self.crossfader.target
    }

    /// See [`Command::SetCrossfaderOn`].
    pub fn set_crossfader_on(&mut self, on: bool) {
        self.crossfader_on = on;
        let frames = (f64::from(self.output_rate) * CROSSFADER_SWITCH_SECONDS) as u32;
        self.crossfader_in.aim(if on { 1.0 } else { 0.0 }, frames);
    }

    pub fn crossfader_on(&self) -> bool {
        self.crossfader_on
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

    /// What the channel knobs play.
    pub fn color_fx(&self) -> ColorFx {
        self.color_fx
    }

    /// Whether the channel knobs do anything.
    pub fn color_fx_on(&self) -> bool {
        self.color_fx_on
    }

    /// Whether the effect is switched on. Its last repeats can still sound
    /// when it is not.
    pub fn fx(&self) -> bool {
        self.echo.on
    }

    /// Effect depth. `0` is the original, `1` the repeats.
    pub fn fx_depth(&self) -> f32 {
        self.echo.depth
    }

    /// Effect length, one of [`crate::FX_BEATS`].
    pub fn fx_beats(&self) -> f64 {
        self.echo.beats()
    }

    pub fn fx_target(&self) -> FxTarget {
        self.echo.target
    }

    /// Choose the master by hand. The engine goes on from there, and hands it
    /// over when that deck stops or another one becomes clearly louder. An
    /// index past the last deck, or nothing, clears the master, and the next
    /// buffer chooses one.
    ///
    /// While another deck is armed, the cue that will fire is read again from
    /// the new master. Choosing the armed deck itself drops the arm. Clearing
    /// the master leaves the arm waiting, with no cue until one returns.
    pub fn set_master(&mut self, index: Option<usize>) {
        let master = index.filter(|index| *index < self.decks.len());
        self.change_master(master);
        self.master_chosen();
    }

    pub(crate) fn change_master(&mut self, master: Option<usize>) {
        if master != self.master {
            self.master = master;
            self.retarget_armed_cue();
        }
    }

    /// The deck that leads the mix, for start-on-next-cue and for anything
    /// that follows the beat. Empty until a deck plays or one is chosen.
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
    /// nothing is ahead; it does not wrap. A deck that plays is not armed, and
    /// starting an armed deck by hand drops the arm.
    pub fn arm_start_on_next_cue(&mut self, deck: usize) -> bool {
        if self.decks.get(deck).is_none_or(Deck::is_playing) {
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
    /// ignore `deck`. [`Command::SetMaster`] takes `deck` as the master, and
    /// a deck past the last one clears it. A headphone cue and a channel
    /// fader use `deck`. A command for a deck that does not exist is dropped.
    /// Sync, play, cue jumps, and the arm go through the engine because they
    /// need the master.
    pub fn apply(&mut self, deck: usize, command: Command) {
        self.carry_out(deck, command);
        // It may have moved a playhead to where a track has another tempo.
        self.follow_tempos();
    }

    fn carry_out(&mut self, deck: usize, command: Command) {
        match command {
            Command::SetCrossfader(position) => self.move_crossfader(position),
            Command::SetCrossfaderOn(on) => self.set_crossfader_on(on),
            Command::SetMasterCue(enabled) => self.set_master_cue(enabled),
            Command::SetHeadphoneCue(enabled) => self.set_headphone_cue(deck, enabled),
            Command::SetCueMix(position) => self.set_cue_mix(position),
            Command::SetGain(gain) => self.move_gain(deck, gain),
            Command::SetTrim(trim) => self.set_trim(deck, trim),
            Command::SetAutoGainOn(on) => self.set_auto_gain_on(on),
            Command::SetFx(on) => self.echo.on = on,
            Command::SetFxDepth(depth) => self.echo.set_depth(depth),
            Command::SetFxFeedback(feedback) => self.echo.set_feedback(feedback),
            Command::StepFxBeats(steps) => self.echo.step_beats(steps),
            Command::SetFxTarget(target) => {
                let exists = match target {
                    FxTarget::Deck(deck) => usize::from(deck) < self.decks.len(),
                    FxTarget::Master => true,
                };
                if exists {
                    self.echo.target = target;
                }
            }
            Command::SetColorFx(color) => {
                self.color_fx = color;
                self.decks.iter_mut().for_each(|deck| deck.apply(command));
            }
            Command::SetColorFxOn(on) => {
                self.color_fx_on = on;
                self.decks.iter_mut().for_each(|deck| deck.apply(command));
            }
            Command::SetNoiseLevel(_) => {
                self.decks.iter_mut().for_each(|deck| deck.apply(command));
            }
            Command::SetMaster => self.set_master((deck < self.decks.len()).then_some(deck)),
            Command::ArmStartOnNextCue => {
                let _ = self.arm_start_on_next_cue(deck);
            }
            Command::ClearStartOnNextCue => self.clear_start_on_next_cue(),
            Command::ClearQueue => self.queued = None,
            // Everything below is for a deck that exists.
            _ if deck >= self.decks.len() => {}
            Command::QueueAtEnd => self.queue_at_end(deck),
            Command::FadeOut(seconds) => self.fade_out(deck, seconds),
            Command::Sync => self.press_sync(deck),
            Command::SetTempo(_) | Command::GlideTempo { .. } => self.change_tempo(deck, command),
            Command::StopGlide => {
                // The glide may run on the other deck. See `change_tempo`.
                let mates = self.mates(deck).unwrap_or(0);
                for (index, side) in self.decks.iter_mut().enumerate().take(32) {
                    if index == deck || mates & (1 << index) != 0 {
                        side.apply(Command::StopGlide);
                    }
                }
            }
            Command::SeekFrames(_) | Command::ScratchRelease => {
                self.decks[deck].apply(command);
                self.realign(deck);
            }
            Command::SetGrid(grid) => self.edit_grid(deck, |deck| deck.set_grid(grid)),
            Command::FollowTempos => self.edit_grid(deck, Deck::use_tempos),
            // Play during a cue hold keeps the deck going when CUE comes up.
            // The deck is already moving, so there is no start to delay.
            Command::Play | Command::Pause if self.decks[deck].is_previewing_cue() => {
                self.decks[deck].apply(command);
                self.realign(deck);
            }
            Command::CuePress
                if self.decks[deck].is_playing() && !self.decks[deck].is_previewing_cue() =>
            {
                self.carry_out(deck, Command::ReturnToCue);
            }
            Command::CuePress => {
                self.pending_plays[deck] = None;
                self.decks[deck].apply(command);
            }
            Command::Play => {
                if self.decks[deck].is_playing() {
                    return;
                }
                let wait = if self.sync_places_start(deck) {
                    self.wait_for_beat(deck)
                } else {
                    self.wait_for_division(deck)
                };
                self.pending_plays[deck] = wait;
                if wait.is_none() {
                    self.start(deck);
                }
            }
            Command::Pause => {
                self.pending_plays[deck] = None;
                self.decks[deck].apply(Command::Pause);
            }
            Command::JumpCue(slot) => self.jump_cue(deck, slot),
            Command::PressCue(slot) if self.decks[deck].cue(slot).is_some() => {
                self.jump_cue(deck, slot);
            }
            Command::ReturnToCue => {
                if self.decks[deck].cue(CueSlot::Main).is_none() {
                    return;
                }
                // The deck stops exactly on its cue. The next start finds the beat.
                self.pending_plays[deck] = None;
                self.decks[deck].return_to_cue();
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

    /// Fill `output` with the master sum. A cue crossed in this buffer can
    /// start an armed deck on that same sample.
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
            self.follow_queued();
            self.follow_tempos();
            self.elect_master();
            self.refresh_armed_cue();
            self.fire_events();
            let room = (len - offset).min(CHUNK);
            let mut take = self.frames_until_event(room);
            if take == 0 {
                self.fire_events();
                take = self.frames_until_event(room);
                if take == 0 {
                    take = room;
                }
            }
            let before = self.master_position();
            self.render_chunk(
                &mut master[offset..offset + take],
                &mut cue[offset..offset + take],
            );
            self.launch_armed(before, take);
            for left in self.pending_plays.iter_mut().flatten() {
                *left -= take as f64;
            }
            offset += take;
        }
    }

    /// [`Engine::process_buses`] for a sound card: both buses go through a
    /// limiter, so neither can clip. They come out 3 ms later, together.
    pub fn process_limited(&mut self, master: &mut [[f32; 2]], cue: &mut [[f32; 2]]) {
        let count = master.len().min(cue.len());
        self.process_buses(&mut master[..count], &mut cue[..count]);
        self.limiters[0].process(&mut master[..count]);
        self.limiters[1].process(&mut cue[..count]);
    }

    fn render_chunk(&mut self, master: &mut [[f32; 2]], cue: &mut [[f32; 2]]) {
        self.update_bends();
        let count = master.len();
        let rate = self.output_rate;
        let glide = (f64::from(rate) * TRIM_SECONDS) as u32;
        for (strip, deck) in self.strips.iter_mut().zip(&mut self.decks) {
            if !deck.is_playing() {
                strip.applied = if self.auto_gain_on { strip.auto } else { 1.0 };
            }
            deck.aim_track_gain(strip.applied, glide);
            strip.heard.aim(strip.trim, glide);
        }
        for index in 0..self.decks.len() {
            let mates = if self.decks[index].is_gliding() {
                self.mates(index)
            } else {
                None
            };
            self.decks[index].process(&mut self.buffers[index][..count], rate);
            // A glide moved the tempo, and the other deck goes along.
            self.pull(index, mates);
        }
        self.mix(master, cue);
        for strip in &mut self.strips {
            // Silence, before the fall gets too small to calculate quickly.
            if strip.level < 1e-6 {
                strip.level = 0.0;
            }
        }
    }

    /// What a crossfader at `at` leaves of deck 0 and of deck 1, with this
    /// much of it in the mix.
    fn crossfade(&self, at: f32, present: f32) -> (f32, f32) {
        if self.decks.len() < 2 {
            return (1.0, 1.0);
        }
        let position = 0.5 + (at - 0.5) * present;
        let angle = position * std::f32::consts::FRAC_PI_2;
        (angle.cos(), angle.sin())
    }

    /// How loud `deck` is in the mix: its TRIM, its fader, and its side of the
    /// crossfader. Auto gain is left out: it is what makes two tracks equal.
    pub(crate) fn level(&self, deck: usize) -> f32 {
        let (deck0, deck1) = self.crossfade(self.crossfader.target, self.crossfader_in.target);
        self.gain(deck)
            * self.trim(deck)
            * match deck {
                0 => deck0,
                1 => deck1,
                _ => 1.0,
            }
    }

    /// The tempo the effect counts its beats in: the deck it is on, or the
    /// master deck. A deck without a grid leaves it to the other one.
    fn fx_bpm(&self) -> Option<f64> {
        let first = match self.echo.target {
            FxTarget::Deck(deck) => Some(usize::from(deck)),
            FxTarget::Master => None,
        };
        first
            .into_iter()
            .chain(self.master)
            .chain(0..self.decks.len())
            .find_map(|deck| self.heard_bpm(deck))
    }

    fn mix(&mut self, master: &mut [[f32; 2]], cue: &mut [[f32; 2]]) {
        debug_assert_eq!(master.len(), cue.len());
        let bpm = self.fx_bpm();
        let echoing = self.echo.aim(bpm);
        let fall = (-1.0 / (f64::from(self.output_rate) * METER_SECONDS)).exp() as f32;
        let (mut deck0, mut deck1) = self.crossfade(self.crossfader.now, self.crossfader_in.now);
        for (index, frame) in master.iter_mut().enumerate() {
            if self.crossfader.now != self.crossfader.target
                || self.crossfader_in.now != self.crossfader_in.target
            {
                let (at, present) = (self.crossfader.next(), self.crossfader_in.next());
                (deck0, deck1) = self.crossfade(at, present);
            }
            let mut mixed = [0.0f32; 2];
            let mut cued = [0.0f32; 2];
            let mut feed = [0.0f32; 2];
            for deck in 0..self.decks.len() {
                let strip = &mut self.strips[deck];
                let trim = strip.heard.next();
                let sample = self.buffers[deck][index].map(|sample| sample * trim);
                strip.level = (strip.level * fall)
                    .max(sample[0].abs())
                    .max(sample[1].abs());
                let mut gain = self.gains[deck].next();
                if deck == 0 {
                    gain *= deck0;
                } else if deck == 1 {
                    gain *= deck1;
                }
                let mut heard = [sample[0] * gain, sample[1] * gain];
                if echoing {
                    heard = self.echo.insert(deck, heard, &mut feed);
                }
                mixed[0] += heard[0];
                mixed[1] += heard[1];
                if self.headphone_cue[deck] {
                    cued[0] += sample[0];
                    cued[1] += sample[1];
                }
            }
            *frame = if echoing {
                self.echo.finish(mixed, feed)
            } else {
                mixed
            };
            cue[index] = cued;
        }
    }

    fn jump_cue(&mut self, deck: usize, slot: CueSlot) {
        let Some(target) = self.decks[deck].cue(slot) else {
            return;
        };
        let snap = self.decks[deck].quantize().cue_jump;
        let target = self.in_phase(deck, target, self.decks[deck].wait_frames(snap));
        self.decks[deck].call_cue(slot, target);
    }

    /// Without sync, a play press in the second half of the master's division
    /// waits for the next one. The wait is in output frames.
    fn wait_for_division(&self, deck: usize) -> Option<f64> {
        if !self.quantize.play_start {
            return None;
        }
        let master = self.master.filter(|master| *master != deck)?;
        let leader = &self.decks[master];
        if !leader.is_playing() {
            return None;
        }
        let position = leader.position_frames();
        if !leader.in_second_half(position, self.quantize.division) {
            return None;
        }
        let (_, next) = leader.neighbours(position, self.quantize.division)?;
        let wait = (next - position) / leader.playback_step(self.output_rate);
        (wait.is_finite() && wait > 0.0).then_some(wait)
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
        self.refresh_armed_cue();
    }

    /// Read the cue that will fire again. The master may have jumped or taken
    /// another file, and its cues may have moved, since the last chunk.
    fn refresh_armed_cue(&mut self) {
        let Some(armed) = self.armed else {
            return;
        };
        // Started by hand. A launch now would throw a playing deck back.
        let deck = &self.decks[armed];
        if deck.is_playing() && !deck.is_previewing_cue() {
            self.clear_start_on_next_cue();
            return;
        }
        self.armed_at = self.master.and_then(|master| {
            let leader = &self.decks[master];
            leader.next_cue_after(leader.position_frames())
        });
    }

    fn master_position(&self) -> f64 {
        self.master
            .map_or(0.0, |master| self.decks[master].position_frames())
    }

    /// Start the armed deck when the master played through its cue in the
    /// chunk of `take` frames that began at `before`. A jump over the cue, or
    /// onto it, is not playing through it: the arm waits for the next one.
    fn launch_armed(&mut self, before: f64, take: usize) {
        let (Some(master), Some(deck), Some(at)) = (self.master, self.armed, self.armed_at) else {
            return;
        };
        let leader = &self.decks[master];
        let now = leader.position_frames();
        // Twice the plain distance leaves room for a bend or a nudge.
        let reach = 2.0 * leader.playback_step(self.output_rate) * take as f64 + 1.0;
        if !leader.is_playing() || now + 1e-6 < at || now - before > reach {
            return;
        }
        self.clear_start_on_next_cue();
        if deck != master {
            self.pending_plays[deck] = None;
            let start = self.decks[deck].cue(CueSlot::Main).unwrap_or(0.0);
            self.launch(deck, start, master);
        }
    }

    fn frames_until_event(&self, room: usize) -> usize {
        let mut take = self
            .frames_until_armed_cue(room)
            .min(self.frames_until_queued(room));
        for deck in &self.decks {
            take = take.min(deck.frames_until_stretch(room, self.output_rate));
        }
        for &left in self.pending_plays.iter().flatten() {
            take = take.min(left.ceil().max(0.0) as usize);
        }
        take
    }

    fn frames_until_armed_cue(&self, room: usize) -> usize {
        let (Some(master), Some(_), Some(at)) = (self.master, self.armed, self.armed_at) else {
            return room;
        };
        let deck = &self.decks[master];
        let step = deck.playback_step(self.output_rate);
        let dist = at - deck.position_frames();
        if !deck.is_playing() || step <= 1e-12 || dist <= 1e-9 {
            return room;
        }
        ((dist / step).ceil() as usize).clamp(1, room)
    }

    fn fire_events(&mut self) {
        for deck in 0..self.decks.len() {
            if self.pending_plays[deck].is_some_and(|left| left <= 1e-6) {
                self.pending_plays[deck] = None;
                self.start(deck);
            }
        }
    }

    /// Heard BPM of a deck, or nothing when it has no grid.
    pub fn heard_bpm(&self, index: usize) -> Option<f64> {
        let deck = self.decks.get(index)?;
        Some(deck.grid()?.bpm * deck.tempo())
    }
}
