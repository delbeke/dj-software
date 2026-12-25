//! The decks the screen can load, and the position it draws.
//!
//! The audio callback is the only owner of the engine. A worker decodes the
//! file and publishes chunks into one [`Audio`]. The first chunk is what
//! [`Stage::offer`] hands over. A newer load accepts a new ticket first, so
//! a chunk, a finish, or an install from the older decode does not land.
//! The callback swaps a current ticket in at the start of a buffer and reads
//! the chunks already published. The box the file came in carries the previous
//! file back, so the callback neither allocates nor frees. Position
//! and speed leave the callback as atomics. A later thread sends them to the
//! window.

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicPtr, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::StreamConfig;
use dj_engine::{
    Audio, BeatGrid, Command, CueSlot, Division, Engine, LoadEpoch, LoadSlot, LoadTicket, MEMORY_CUES, Quantize, SyncMode,
};
use dj_protocol::{CuePoint, DeckState, GainState, GridPoint, LiveState};
use rtrb::Consumer;

use crate::library::{CueMirror, Pad};
use crate::output::{render_engine, Directed};
use crate::panel::Panel;
use crate::{f32_config, find_device, HostError};
use dj_controllers::State;

const DECKS: usize = 2;
const RETIRED: usize = 8;
const NO_MASTER: u8 = u8::MAX;

/// A file ready for one deck. Built off the audio thread.
pub struct Prepared {
    pub track_id: i64,
    /// Never empty in an offer. The callback takes it out, and leaves the file
    /// it replaced here to be freed off the callback.
    pub audio: Option<Audio>,
    pub grid: Option<BeatGrid>,
    /// The gain that brings the track to the common loudness.
    pub gain: f32,
    /// Whether `gain` comes from the track, not from what most tracks are.
    pub measured: bool,
    pub main: Option<f64>,
    pub hot: [Option<Pad>; 8],
    pub memory: [Option<f64>; MEMORY_CUES],
    /// The load this file belongs to. A newer accept makes it stale.
    pub ticket: LoadTicket,
}

/// Shared with the callback. Every field is an atomic or a pointer the
/// callback only swaps.
pub struct Stage {
    output_rate: AtomicU32,
    pending: [LoadSlot<Prepared>; DECKS],
    /// Loads the callback is done with, each with the file it replaced.
    retired: [AtomicPtr<Prepared>; RETIRED],
    retired_at: AtomicU64,
    track: [AtomicI64; DECKS],
    epoch: [Arc<LoadEpoch>; DECKS],
    revision: AtomicU64,
    position: [AtomicU64; DECKS],
    speed: [AtomicU64; DECKS],
    duration: [AtomicU64; DECKS],
    rate: [AtomicU32; DECKS],
    loop_on: [AtomicU8; DECKS],
    loop_start: [AtomicU64; DECKS],
    loop_end: [AtomicU64; DECKS],
    loop_in_on: [AtomicU8; DECKS],
    loop_in: [AtomicU64; DECKS],
    slip_on: [AtomicU8; DECKS],
    slip_position: [AtomicU64; DECKS],
    firing_on: [AtomicU8; DECKS],
    firing_cue: [AtomicU64; DECKS],
    /// BPM and origin of each deck's grid. A BPM of 0 is no grid.
    grid: [[AtomicU64; 2]; DECKS],
    /// The auto gain heard on each deck, and whether it was measured.
    auto_gain: [AtomicU64; DECKS],
    measured: [AtomicBool; DECKS],
    /// Bit 0 is key lock, bit 1 a glide.
    flags: [AtomicU8; DECKS],
    /// The deck that leads the mix. [`NO_MASTER`] until one plays.
    master: AtomicU8,
    quantize: AtomicU32,
    /// A deck that plays refuses another track.
    load_lock: AtomicBool,
    /// What the controller reads back, and the browse and load counts it writes.
    panel: Arc<Panel>,
    /// The cues each deck holds now, for the screen. The write-back has its
    /// own mirrors on [`Output`].
    cues: [CueMirror; DECKS],
}

impl Stage {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            output_rate: AtomicU32::new(48_000),
            pending: std::array::from_fn(|_| LoadSlot::new()),
            retired: std::array::from_fn(|_| AtomicPtr::new(std::ptr::null_mut())),
            retired_at: AtomicU64::new(0),
            track: std::array::from_fn(|_| AtomicI64::new(-1)),
            epoch: std::array::from_fn(|_| LoadEpoch::new()),
            revision: AtomicU64::new(0),
            position: std::array::from_fn(|_| AtomicU64::new(0)),
            speed: std::array::from_fn(|_| AtomicU64::new(0)),
            duration: std::array::from_fn(|_| AtomicU64::new(0)),
            rate: std::array::from_fn(|_| AtomicU32::new(0)),
            loop_on: std::array::from_fn(|_| AtomicU8::new(0)),
            loop_start: std::array::from_fn(|_| AtomicU64::new(0)),
            loop_end: std::array::from_fn(|_| AtomicU64::new(0)),
            loop_in_on: std::array::from_fn(|_| AtomicU8::new(0)),
            loop_in: std::array::from_fn(|_| AtomicU64::new(0)),
            slip_on: std::array::from_fn(|_| AtomicU8::new(0)),
            slip_position: std::array::from_fn(|_| AtomicU64::new(0)),
            firing_on: std::array::from_fn(|_| AtomicU8::new(0)),
            firing_cue: std::array::from_fn(|_| AtomicU64::new(0)),
            grid: std::array::from_fn(|_| std::array::from_fn(|_| AtomicU64::new(0))),
            auto_gain: std::array::from_fn(|_| AtomicU64::new(1f64.to_bits())),
            measured: std::array::from_fn(|_| AtomicBool::new(false)),
            flags: std::array::from_fn(|_| AtomicU8::new(0)),
            master: AtomicU8::new(NO_MASTER),
            quantize: AtomicU32::new(pack_quantize(Quantize::default())),
            load_lock: AtomicBool::new(true),
            panel: Arc::new(Panel::default()),
            cues: std::array::from_fn(|_| CueMirror::new()),
        })
    }

    pub fn set_output_rate(&self, rate: u32) {
        self.output_rate.store(rate.max(1), Ordering::Relaxed);
    }

    /// The next load on `deck`. An older decode's ticket is no longer current,
    /// and a file still waiting here is dropped on this thread.
    pub fn accept(&self, deck: usize) -> Option<LoadTicket> {
        let epoch = self.epoch.get(deck)?;
        let ticket = epoch.accept();
        // The bump already made a waiting file stale. Drop it here, off the
        // callback, so the offer that follows cannot be freed by the one
        // this accept replaced.
        self.pending[deck].clear();
        Some(ticket)
    }

    /// Hand a decoded file to the callback. An older offer does not free a
    /// newer file that is already waiting: the check runs after `drain`,
    /// which is the gap a second load can offer into.
    pub fn offer(&self, deck: usize, load: Prepared) {
        if deck >= DECKS {
            return;
        }
        self.drain();
        self.pending[deck].offer(load, |item| &item.ticket);
    }

    pub fn track(&self, deck: usize) -> i64 {
        self.track
            .get(deck)
            .map(|id| id.load(Ordering::Acquire))
            .unwrap_or(-1)
    }

    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }

    /// Take a file whose load is still the newest. Called at the start of the buffer.
    /// An older decode's install is retired and does not replace the deck.
    pub fn install(&self, engine: &mut Engine) {
        for index in 0..DECKS {
            let Some(mut load) = self.pending[index].take() else {
                continue;
            };
            let (Some(deck), Some(audio)) = (engine.deck_mut(index), load.audio.take()) else {
                self.retire(load);
                continue;
            };
            match deck.load_latest(&load.ticket, audio) {
                Ok(previous) => load.audio = previous,
                Err(audio) => {
                    load.audio = Some(audio);
                    self.retire(load);
                    continue;
                }
            }
            deck.set_grid(load.grid);
            deck.apply(Command::ClearCue(CueSlot::Main));
            for slot in 0..8u8 {
                deck.apply(Command::ClearCue(CueSlot::Hot(slot)));
            }
            for slot in 0..MEMORY_CUES as u8 {
                deck.apply(Command::ClearCue(CueSlot::Memory(slot)));
            }
            // The deck waits on its main cue, so the first press of play or
            // CUE starts there. Without one it waits at the start.
            if let Some(frame) = load.main {
                deck.restore_cue(CueSlot::Main, frame);
                deck.seek_frames(frame);
            }
            for (slot, pad) in load.hot.iter().enumerate() {
                if let Some(pad) = pad {
                    pad.restore(deck, slot as u8);
                }
            }
            for (slot, frame) in load.memory.iter().enumerate() {
                if let Some(frame) = frame {
                    deck.restore_cue(CueSlot::Memory(slot as u8), *frame);
                }
            }
            engine.set_auto_gain(index, load.gain);
            self.measured[index].store(load.measured, Ordering::Relaxed);
            engine.loaded(index);
            self.track[index].store(load.track_id, Ordering::Release);
            self.revision.fetch_add(1, Ordering::Release);
            self.retire(load);
        }
    }

    pub fn publish(&self, engine: &Engine) {
        let output_rate = self.output_rate.load(Ordering::Relaxed);
        let firing = engine.firing_cue();
        self.panel.publish(engine);
        let master = engine.master().and_then(|deck| u8::try_from(deck).ok());
        self.master
            .store(master.unwrap_or(NO_MASTER), Ordering::Relaxed);
        if let Some(deck) = engine.deck(0) {
            self.quantize
                .store(pack_quantize(deck.quantize()), Ordering::Relaxed);
        }
        for index in 0..DECKS {
            let Some(deck) = engine.deck(index) else {
                continue;
            };
            let speed = if deck.is_playing() {
                deck.playback_step(output_rate) * f64::from(output_rate)
            } else {
                0.0
            };
            self.position[index].store(deck.position_frames().to_bits(), Ordering::Relaxed);
            self.speed[index].store(speed.to_bits(), Ordering::Relaxed);
            self.duration[index].store(deck.duration_frames().to_bits(), Ordering::Relaxed);
            self.rate[index].store(deck.sample_rate().unwrap_or(0), Ordering::Relaxed);
            if let Some((start, end)) = deck.loop_region() {
                self.loop_on[index].store(1, Ordering::Relaxed);
                self.loop_start[index].store(start.to_bits(), Ordering::Relaxed);
                self.loop_end[index].store(end.to_bits(), Ordering::Relaxed);
            } else {
                self.loop_on[index].store(0, Ordering::Relaxed);
            }
            if let Some(start) = deck.pending_loop_in() {
                self.loop_in_on[index].store(1, Ordering::Relaxed);
                self.loop_in[index].store(start.to_bits(), Ordering::Relaxed);
            } else {
                self.loop_in_on[index].store(0, Ordering::Relaxed);
            }
            if let Some(slip) = deck.slip_position() {
                self.slip_on[index].store(1, Ordering::Relaxed);
                self.slip_position[index].store(slip.to_bits(), Ordering::Relaxed);
            } else {
                self.slip_on[index].store(0, Ordering::Relaxed);
            }
            match firing {
                Some((deck_index, frame)) if deck_index == index => {
                    self.firing_on[index].store(1, Ordering::Relaxed);
                    self.firing_cue[index].store(frame.to_bits(), Ordering::Relaxed);
                }
                _ => self.firing_on[index].store(0, Ordering::Relaxed),
            }
            let (bpm, origin) = deck.grid().map_or((0.0, 0.0), |grid| (grid.bpm, grid.origin));
            self.grid[index][0].store(bpm.to_bits(), Ordering::Relaxed);
            self.grid[index][1].store(origin.to_bits(), Ordering::Relaxed);
            let gain = f64::from(engine.auto_gain(index));
            self.auto_gain[index].store(gain.to_bits(), Ordering::Relaxed);
            let flags = u8::from(deck.key_lock())
                | (u8::from(deck.is_gliding()) << 1);
            self.flags[index].store(flags, Ordering::Relaxed);
            self.cues[index].publish(deck);
        }
    }

    pub fn snapshot(&self) -> LiveState {
        let mut decks = Vec::with_capacity(DECKS);
        for index in 0..DECKS {
            let id = self.track[index].load(Ordering::Acquire);
            let looped = self.loop_on[index].load(Ordering::Relaxed) == 1;
            let slipping = self.slip_on[index].load(Ordering::Relaxed) == 1;
            let flags = self.flags[index].load(Ordering::Relaxed);
            let bpm = f64::from_bits(self.grid[index][0].load(Ordering::Relaxed));
            decks.push(DeckState {
                track_id: (id >= 0).then_some(id),
                position: f64::from_bits(self.position[index].load(Ordering::Relaxed)),
                speed: f64::from_bits(self.speed[index].load(Ordering::Relaxed)),
                playing: self.playing(index as u8),
                sample_rate: self.rate[index].load(Ordering::Relaxed),
                duration: f64::from_bits(self.duration[index].load(Ordering::Relaxed)),
                tempo: State::tempo(&*self.panel, index as u8),
                loop_start: looped
                    .then(|| f64::from_bits(self.loop_start[index].load(Ordering::Relaxed))),
                loop_end: looped
                    .then(|| f64::from_bits(self.loop_end[index].load(Ordering::Relaxed))),
                loop_in: (self.loop_in_on[index].load(Ordering::Relaxed) == 1)
                    .then(|| f64::from_bits(self.loop_in[index].load(Ordering::Relaxed))),
                slip_position: slipping
                    .then(|| f64::from_bits(self.slip_position[index].load(Ordering::Relaxed))),
                firing_cue: (self.firing_on[index].load(Ordering::Relaxed) == 1)
                    .then(|| f64::from_bits(self.firing_cue[index].load(Ordering::Relaxed))),
                cues: if id >= 0 {
                    cue_points(&self.cues[index])
                } else {
                    Vec::new()
                },
                grid: (bpm > 0.0).then(|| GridPoint {
                    bpm,
                    origin: f64::from_bits(self.grid[index][1].load(Ordering::Relaxed)),
                }),
                key_lock: flags & 1 != 0,
                gliding: flags & 2 != 0,
                fader: self.panel.tempo_fader(index as u8),
                fader_down: self.fader_down(index as u8),
                gain: GainState {
                    auto: decibels(f64::from_bits(self.auto_gain[index].load(Ordering::Relaxed))),
                    trim: decibels(State::trim(&*self.panel, index as u8)),
                    measured: self.measured[index].load(Ordering::Relaxed),
                },
            });
        }
        LiveState {
            revision: self.revision(),
            decks,
            browse: self.panel.browsed(),
            browse_presses: self.panel.browse_presses(),
            loads: self.panel.loads(),
            master: Some(self.master.load(Ordering::Relaxed)).filter(|deck| *deck != NO_MASTER),
            sync: match State::sync(&*self.panel) {
                SyncMode::Off => "off",
                SyncMode::Semi => "semi",
                SyncMode::On => "on",
            },
            fx: self.panel.fx_state(),
            crossfader: self.panel.crossfader_on(),
            load_lock: self.load_lock(),
            auto_gain: self.panel.auto_gain_on(),
            limit_db: self.panel.limit_db(),
            tempo_range: self.panel.range(),
            quantize: crate::desk::snap_of(unpack_quantize(self.quantize.load(Ordering::Relaxed))),
        }
    }

    /// The cues `deck` holds now, as the callback last published them.
    pub fn deck_cues(&self, deck: usize) -> Option<crate::library::DeckCues> {
        self.cues.get(deck)?.load()
    }

    /// The controller's view of the decks, shared with the controller host.
    pub fn panel(&self) -> Arc<Panel> {
        Arc::clone(&self.panel)
    }

    pub fn gain(&self, deck: u8) -> f64 {
        State::gain(&*self.panel, deck)
    }

    /// The channel fader is closed. What is left of the deck on the main
    /// output is below hearing.
    pub fn fader_down(&self, deck: u8) -> bool {
        self.gain(deck) <= FADER_DOWN
    }

    pub fn set_load_lock(&self, on: bool) {
        self.load_lock.store(on, Ordering::Relaxed);
    }

    pub fn load_lock(&self) -> bool {
        self.load_lock.load(Ordering::Relaxed)
    }

    /// The deck plays and the load lock is on, so it keeps its track.
    pub fn refuses_load(&self, deck: u8) -> bool {
        self.load_lock() && self.playing(deck)
    }

    /// Where the crossfader is in the mix: the centre while it is switched off.
    pub fn crossfader(&self) -> f64 {
        if !self.panel.crossfader_on() {
            return 0.5;
        }
        State::crossfader(&*self.panel)
    }

    pub fn playing(&self, deck: u8) -> bool {
        State::playing(&*self.panel, deck)
    }

    /// Free files the callback has finished with. Never call this from the callback.
    pub fn drain(&self) {
        for slot in &self.retired {
            let ptr = slot.swap(std::ptr::null_mut(), Ordering::AcqRel);
            if !ptr.is_null() {
                // SAFETY: `retire` gave up this box, and the swap took the only copy.
                drop(unsafe { Box::from_raw(ptr) });
            }
        }
    }

    /// Leave a load for [`Self::drain`]. The whole box goes, because freeing
    /// it or its ticket here would run on the callback.
    fn retire(&self, load: Box<Prepared>) {
        let index = (self.retired_at.fetch_add(1, Ordering::Relaxed) as usize) % RETIRED;
        let previous = self.retired[index].swap(Box::into_raw(load), Ordering::AcqRel);
        if !previous.is_null() {
            // SAFETY: the slot held a box from an earlier `retire`. Freeing it
            // here would run on the callback, so the allocation is leaked.
            std::mem::forget(unsafe { Box::from_raw(previous) });
        }
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        self.drain();
    }
}

/// A gain in dB, or nothing for silence.
fn decibels(gain: f64) -> Option<f64> {
    (gain > 0.0).then(|| 20.0 * gain.log10())
}

const DIVISIONS: [Division; 9] = [
    Division::Off,
    Division::Sixteenth,
    Division::Eighth,
    Division::Quarter,
    Division::Half,
    Division::Beat,
    Division::TwoBeats,
    Division::Bar,
    Division::Phrase,
];

/// The snap settings in one word, so a reader never sees half a change.
fn pack_quantize(quantize: Quantize) -> u32 {
    let division = DIVISIONS
        .iter()
        .position(|division| *division == quantize.division)
        .unwrap_or(0) as u32;
    [
        quantize.cue_set,
        quantize.cue_jump,
        quantize.loop_in,
        quantize.loop_out,
        quantize.play_start,
        quantize.beat_jump,
        quantize.use_master_phase,
    ]
    .into_iter()
    .enumerate()
    .fold(division, |word, (bit, on)| word | (u32::from(on) << (bit + 8)))
}

fn unpack_quantize(word: u32) -> Quantize {
    let on = |bit: u32| word & (1 << (bit + 8)) != 0;
    Quantize {
        division: DIVISIONS
            .get((word & 0xff) as usize)
            .copied()
            .unwrap_or_default(),
        cue_set: on(0),
        cue_jump: on(1),
        loop_in: on(2),
        loop_out: on(3),
        play_start: on(4),
        beat_jump: on(5),
        use_master_phase: on(6),
    }
}

/// Install a waiting file, apply queued commands, render, and publish.
pub fn service(
    engine: &mut Engine,
    stage: &Stage,
    commands: &mut Consumer<Directed>,
    data: &mut [f32],
    channels: u16,
) {
    stage.install(engine);
    render_engine(engine, commands, data, channels);
    stage.publish(engine);
}

fn cue_points(mirror: &CueMirror) -> Vec<CuePoint> {
    let Some(cues) = mirror.load() else {
        return Vec::new();
    };
    let main = cues.main.map(|frame| CuePoint {
        kind: "main",
        slot: None,
        frame,
        end_frame: None,
        auto: false,
    });
    let hot = cues.hot.into_iter().enumerate().filter_map(|(slot, pad)| {
        pad.map(|pad| CuePoint {
            kind: "hot",
            slot: Some(slot as u8),
            frame: pad.frame,
            end_frame: pad.end,
            auto: pad.auto,
        })
    });
    let memory = cues.memory.into_iter().enumerate().filter_map(|(slot, frame)| {
        frame.map(|frame| CuePoint {
            kind: "memory",
            slot: Some(slot as u8),
            frame,
            end_frame: None,
            auto: false,
        })
    });
    main.into_iter().chain(hot).chain(memory).collect()
}

/// What the callback owns. It travels from one sound card to the next, so a
/// loaded deck and the queue survive the move.
struct Rig {
    engine: Engine,
    commands: Consumer<Directed>,
}

/// The rig while a callback or the clock has it. Dropping this sends the rig
/// home. That happens when a stream closes, or when one fails to open, and
/// never while a buffer is being filled.
struct Lent {
    rig: Option<Rig>,
    home: SyncSender<Rig>,
}

impl Lent {
    fn service(
        &mut self,
        stage: &Stage,
        cues: &[Arc<CueMirror>; DECKS],
        data: &mut [f32],
        channels: u16,
    ) {
        let Some(rig) = self.rig.as_mut() else {
            return;
        };
        service(&mut rig.engine, stage, &mut rig.commands, data, channels);
        for (index, mirror) in cues.iter().enumerate() {
            if let Some(deck) = rig.engine.deck(index) {
                mirror.publish(deck);
            }
        }
    }
}

impl Drop for Lent {
    fn drop(&mut self) {
        if let Some(rig) = self.rig.take() {
            let _ = self.home.try_send(rig);
        }
    }
}

/// What asks for the next buffer.
enum Sink {
    Card { name: String, _stream: cpal::Stream },
    Clock { stop: Arc<AtomicBool>, join: Option<JoinHandle<()>> },
    /// Between two of the others.
    Nothing,
}

impl Drop for Sink {
    fn drop(&mut self) {
        if let Self::Clock { stop, join } = self {
            stop.store(true, Ordering::Release);
            if let Some(join) = join.take() {
                let _ = join.join();
            }
        }
    }
}

/// The sound card, or a clock that keeps the decks moving when there is no device.
pub struct Output {
    sink: Sink,
    stage: Arc<Stage>,
    home: (SyncSender<Rig>, Receiver<Rig>),
    cues: [Arc<CueMirror>; DECKS],
    errors: Arc<AtomicU64>,
}

impl Output {
    /// Open the device `device_query` names. Without one, the sound card of
    /// the `controller` comes first, and then the system's default output.
    pub fn open(
        device_query: Option<&str>,
        controller: Option<&str>,
        stage: Arc<Stage>,
        commands: Consumer<Directed>,
    ) -> Self {
        let mut output = Self::idle(stage, commands);
        output.start(first_open(device_query, controller, open_device));
        output
    }

    /// The rig is at home and nothing asks for buffers yet.
    fn idle(stage: Arc<Stage>, commands: Consumer<Directed>) -> Self {
        let home = sync_channel(1);
        let engine = Engine::new(48_000);
        let _ = home.0.try_send(Rig { engine, commands });
        Self {
            sink: Sink::Nothing,
            stage,
            home,
            cues: std::array::from_fn(|_| Arc::new(CueMirror::new())),
            errors: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Whether the sound goes to a card whose name contains `name`.
    pub fn is_on(&self, name: &str) -> bool {
        match &self.sink {
            Sink::Card { name: card, .. } => {
                card.to_lowercase().contains(&name.to_lowercase())
            }
            _ => false,
        }
    }

    /// Move the sound to the card whose name contains `name`. The decks keep
    /// what they hold. The sound stops for a moment, so the caller waits for
    /// the decks to stop. A card that is not there leaves everything as it
    /// is, and one that does not open leaves the default output.
    pub fn move_to(&mut self, name: &str) -> Result<(), HostError> {
        let opened = open_device(Some(name))?;
        self.sink = Sink::Nothing;
        match self.play_on(opened) {
            Ok(()) => Ok(()),
            Err(err) => {
                self.start(open_device(None));
                Err(err)
            }
        }
    }

    /// Whether the card has stopped asking for buffers, as one that is
    /// unplugged does. Its callback is gone then, and the rig is back.
    pub fn card_died(&self) -> bool {
        if !matches!(self.sink, Sink::Card { .. }) {
            return false;
        }
        let Ok(rig) = self.home.1.try_recv() else {
            return false;
        };
        let _ = self.home.0.try_send(rig);
        true
    }

    pub fn on_clock(&self) -> bool {
        matches!(self.sink, Sink::Clock { .. })
    }

    /// Go on with the system's default output, from where the decks are. The
    /// clock takes over while there is none, and a later call tries again.
    pub fn fall_back(&mut self) {
        let opened = open_device(None);
        if opened.is_err() && self.on_clock() {
            return;
        }
        self.sink = Sink::Nothing;
        self.start(opened);
    }

    fn start(&mut self, opened: Result<Opened, HostError>) {
        if let Err(err) = opened.and_then(|opened| self.play_on(opened)) {
            eprintln!("{err}. The decks keep time without sound.");
            self.play_on_clock();
        }
    }

    /// The rig, once the last sink has let go of it, ready for `rate`.
    fn lend(&self, rate: u32) -> Option<Lent> {
        let mut rig = self.home.1.recv_timeout(Duration::from_secs(2)).ok()?;
        rig.engine.set_output_rate(rate);
        self.stage.set_output_rate(rate);
        Some(Lent {
            rig: Some(rig),
            home: self.home.0.clone(),
        })
    }

    fn play_on(&mut self, opened: Opened) -> Result<(), HostError> {
        let mut lent = self
            .lend(opened.rate)
            .ok_or_else(|| HostError::Stream("the last sound card did not close".into()))?;
        let channels = opened.channels;
        let stage = Arc::clone(&self.stage);
        let cues = self.cues.clone();
        let errors = Arc::clone(&self.errors);
        let stream = opened
            .device
            .build_output_stream(
                &opened.config,
                move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
                    lent.service(&stage, &cues, data, channels);
                },
                move |_err| {
                    errors.fetch_add(1, Ordering::Relaxed);
                },
                None,
            )
            .map_err(|err| HostError::Stream(err.to_string()))?;
        stream
            .play()
            .map_err(|err| HostError::Stream(err.to_string()))?;
        println!("{} · {} Hz · {channels} ch", opened.name, opened.rate);
        self.sink = Sink::Card {
            name: opened.name,
            _stream: stream,
        };
        Ok(())
    }

    fn play_on_clock(&mut self) {
        let Some(mut lent) = self.lend(48_000) else {
            return;
        };
        let stage = Arc::clone(&self.stage);
        let cues = self.cues.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let join = std::thread::spawn(move || {
            let mut data = vec![0.0f32; 256 * 2];
            while !stopped.load(Ordering::Acquire) {
                lent.service(&stage, &cues, &mut data, 2);
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        self.sink = Sink::Clock {
            stop,
            join: Some(join),
        };
    }

    pub fn cues(&self) -> &[Arc<CueMirror>; DECKS] {
        &self.cues
    }

    pub fn errors(&self) -> u64 {
        self.errors.load(Ordering::Relaxed)
    }
}

/// A channel fader at or below this gain, -46 dB, is down. A fader at the end
/// of its travel does not always report a clean zero.
const FADER_DOWN: f64 = 0.005;

struct Opened {
    device: cpal::Device,
    config: StreamConfig,
    channels: u16,
    rate: u32,
    name: String,
}

/// A device asked for by name is the only one tried. Otherwise a controller
/// that is away, or whose card does not open, leaves the default output.
fn first_open<T>(
    asked: Option<&str>,
    controller: Option<&str>,
    open: impl Fn(Option<&str>) -> Result<T, HostError>,
) -> Result<T, HostError> {
    match (asked, controller) {
        (None, Some(name)) => open(Some(name)).or_else(|err| {
            if !matches!(err, HostError::UnknownDevice { .. }) {
                eprintln!("{err}. Using the default output.");
            }
            open(None)
        }),
        _ => open(asked),
    }
}

/// Whether an output whose name contains `name` is plugged in now.
pub(crate) fn card_present(name: &str) -> bool {
    find_device(&cpal::default_host(), Some(name)).is_ok()
}

fn open_device(query: Option<&str>) -> Result<Opened, HostError> {
    let host = cpal::default_host();
    let device = find_device(&host, query)?;
    let name = device.name().unwrap_or_else(|_| "output".into());
    let supported = f32_config(&device)?;
    let channels = supported.channels();
    let rate = supported.sample_rate().0;
    Ok(Opened {
        device,
        config: supported.into(),
        channels,
        rate,
        name,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use dj_engine::{Audio, LoadEpoch};
    use rtrb::RingBuffer;

    fn current_ticket() -> dj_engine::LoadTicket {
        LoadEpoch::new().accept()
    }

    #[test]
    fn the_controller_sound_card_comes_before_the_default_output() {
        let plugged = |present: bool| {
            move |query: Option<&str>| match query {
                None => Ok("default".to_string()),
                Some("FLX4") if !present => Err(HostError::UnknownDevice {
                    query: "FLX4".into(),
                    names: Vec::new(),
                }),
                Some("gone") => Err(HostError::NoDevice),
                Some(name) => Ok(name.to_string()),
            }
        };
        let open = |asked, present| first_open(asked, Some("FLX4"), plugged(present)).ok();
        assert_eq!(open(None, true).as_deref(), Some("FLX4"));
        assert_eq!(open(None, false).as_deref(), Some("default"));
        assert_eq!(open(Some("Speakers"), true).as_deref(), Some("Speakers"));
        assert_eq!(open(Some("gone"), true), None, "a name is not replaced");
        assert_eq!(first_open(None, None, plugged(true)).unwrap(), "default");
    }

    #[test]
    fn a_loaded_deck_and_the_queue_survive_a_move_to_another_output() {
        let stage = Stage::new();
        let (mut producer, commands) = RingBuffer::<Directed>::new(16);
        let mut output = Output::idle(Arc::clone(&stage), commands);
        let audio = Audio::from_frames(44_100, vec![[0.5, 0.5]; 44_100]);
        stage.offer(0, Prepared { audio: Some(audio), ..silent(7, current_ticket()) });
        let mut data = vec![0.0f32; 512];
        let mut lent = output.lend(48_000).unwrap();
        lent.service(&stage, &output.cues, &mut data, 2);
        assert_eq!(stage.track(0), 7);
        assert!(!output.is_on("FLX4"));

        // Pressed while neither card asks for buffers.
        drop(lent);
        assert!(!output.card_died(), "there was no card to lose");
        let play = Command::Play;
        producer.push(Directed { deck: 0, command: play }).unwrap();

        let mut lent = output.lend(44_100).expect("the rig came home");
        lent.service(&stage, &output.cues, &mut data, 2);
        assert!(stage.playing(0));
        let shot = stage.snapshot();
        assert_eq!(shot.decks[0].track_id, Some(7));
        assert!((shot.decks[0].position - 256.0).abs() < 1e-6, "one frame each");
        assert!((shot.decks[0].speed - 44_100.0).abs() < 1.0);
        drop(lent);

        output.play_on_clock();
        let before = stage.snapshot().decks[0].position;
        let patience = std::time::Instant::now() + Duration::from_secs(5);
        while stage.snapshot().decks[0].position <= before {
            assert!(std::time::Instant::now() < patience, "the clock runs");
            std::thread::sleep(Duration::from_millis(5));
        }
        output.sink = Sink::Nothing;
        assert!(output.lend(48_000).is_some(), "the clock gives it back too");
    }

    #[test]
    fn a_load_reaches_the_deck_and_the_playhead_moves() {
        let stage = Stage::new();
        stage.set_output_rate(48_000);
        let mut engine = Engine::new(48_000);
        let (mut producer, mut consumer) = RingBuffer::<Directed>::new(16);
        let mut hot = [None; 8];
        hot[0] = Some(Pad::cue(80.0));
        hot[5] = Some(Pad::hot_loop(100.0, 200.0));
        let mut memory = [None; MEMORY_CUES];
        memory[0] = Some(30.0);
        stage.offer(
            0,
            Prepared {
                track_id: 7,
                audio: Some(Audio::from_frames(48_000, vec![[0.0, 0.0]; 48_000])),
                grid: Some(BeatGrid {
                    bpm: 120.0,
                    origin: 10.0,
                }),
                gain: 1.0,
                measured: true,
                main: Some(50.0),
                hot,
                memory,
                ticket: current_ticket(),
            },
        );
        let mut data = vec![0.0f32; 64];
        service(&mut engine, &stage, &mut consumer, &mut data, 2);
        let deck = engine.deck(0).unwrap();
        assert_eq!(stage.track(0), 7);
        assert_eq!(deck.cue(CueSlot::Main), Some(50.0));
        assert_eq!(deck.cue(CueSlot::Hot(0)), Some(80.0));
        assert_eq!(deck.cue(CueSlot::Memory(0)), Some(30.0));
        assert!((deck.grid().unwrap().bpm - 120.0).abs() < 1e-6);
        assert!(!deck.is_playing());
        assert_eq!(deck.position_frames(), 50.0, "the deck waits on its main cue");
        let cues = stage.snapshot().decks[0].cues.clone();
        let marks: Vec<_> = cues
            .iter()
            .map(|cue| (cue.kind, cue.slot, cue.frame, cue.end_frame))
            .collect();
        assert_eq!(
            marks,
            vec![
                ("main", None, 50.0, None),
                ("hot", Some(0), 80.0, None),
                ("hot", Some(5), 100.0, Some(200.0)),
                ("memory", Some(0), 30.0, None),
            ]
        );
        assert_eq!(deck.hot_loop_end(5), Some(200.0));
        assert!(deck.loop_region().is_none(), "loading does not arm a hot loop");
        let json = serde_json::to_value(&cues).unwrap();
        assert_eq!(json[2]["endFrame"], 200.0);
        assert!(json[1].get("endFrame").is_none());
        assert!(stage.snapshot().decks[1].cues.is_empty());

        stage.offer(
            0,
            Prepared {
                track_id: 8,
                audio: Some(Audio::from_frames(48_000, vec![[0.0, 0.0]; 48_000])),
                grid: None,
                gain: 1.0,
                measured: true,
                main: None,
                hot: [None; 8],
                memory: [None; MEMORY_CUES],
                ticket: current_ticket(),
            },
        );
        service(&mut engine, &stage, &mut consumer, &mut data, 2);
        let deck = engine.deck(0).unwrap();
        assert_eq!(stage.track(0), 8);
        assert_eq!(deck.cue(CueSlot::Main), None);
        assert_eq!(deck.cue(CueSlot::Hot(0)), None);
        assert_eq!(deck.cue(CueSlot::Memory(0)), None);
        assert!(deck.grid().is_none());
        stage.drain();

        producer
            .push(Directed {
                deck: 0,
                command: Command::Play,
            })
            .unwrap();
        for _ in 0..40 {
            service(&mut engine, &stage, &mut consumer, &mut data, 2);
        }
        let shot = stage.snapshot();
        assert_eq!(shot.revision, 2);
        assert_eq!(shot.decks[0].track_id, Some(8));
        assert!(shot.decks[0].playing);
        assert!(
            shot.decks[0].position > 500.0,
            "position {}",
            shot.decks[0].position
        );
        assert!(
            (shot.decks[0].speed - 48_000.0).abs() < 1.0,
            "speed {}",
            shot.decks[0].speed
        );
        assert!(shot.decks[1].track_id.is_none());
        assert!(!shot.decks[1].playing);
        assert!(shot.decks[0].slip_position.is_none());
        assert!(shot.decks[0].cues.is_empty(), "the second track has no cues");
    }

    #[test]
    fn a_loop_roll_publishes_the_slip_ghost_ahead_of_the_playhead() {
        let stage = Stage::new();
        stage.set_output_rate(48_000);
        let mut engine = Engine::new(48_000);
        let (mut producer, mut consumer) = RingBuffer::<Directed>::new(16);
        let beat = 48_000.0 * 60.0 / 120.0;
        stage.offer(
            0,
            Prepared {
                track_id: 3,
                audio: Some(Audio::from_frames(48_000, vec![[0.0, 0.0]; 48_000 * 8])),
                grid: Some(BeatGrid {
                    bpm: 120.0,
                    origin: 0.0,
                }),
                gain: 1.0,
                measured: true,
                main: None,
                hot: [None; 8],
                memory: [None; MEMORY_CUES],
                ticket: current_ticket(),
            },
        );
        let mut install = vec![0.0f32; 64];
        service(&mut engine, &stage, &mut consumer, &mut install, 2);
        producer
            .push(Directed {
                deck: 0,
                command: Command::Play,
            })
            .unwrap();
        producer
            .push(Directed {
                deck: 0,
                command: Command::LoopRoll(1.0),
            })
            .unwrap();
        let mut data = vec![0.0f32; (beat as usize) * 2 * 2];
        service(&mut engine, &stage, &mut consumer, &mut data, 2);
        let shot = stage.snapshot();
        let deck = &shot.decks[0];
        let slip = deck
            .slip_position
            .expect("a roll keeps an unheard playhead");
        assert!(
            slip > beat * 1.5,
            "the ghost should be near two beats, slip {slip}"
        );
        assert!(
            deck.position < beat,
            "the audible head stays in the roll, position {}",
            deck.position
        );
        assert!(shot.decks[1].slip_position.is_none());
        assert!(shot.decks[0].firing_cue.is_none());
        assert!(shot.decks[1].firing_cue.is_none());
    }

    #[test]
    fn a_loop_in_is_published_until_the_loop_out_turns_it_into_the_loop() {
        let stage = Stage::new();
        stage.set_output_rate(48_000);
        let mut engine = Engine::new(48_000);
        let (mut producer, mut consumer) = RingBuffer::<Directed>::new(16);
        stage.offer(
            0,
            Prepared {
                track_id: 4,
                audio: Some(Audio::from_frames(48_000, vec![[0.0, 0.0]; 48_000 * 8])),
                grid: Some(BeatGrid {
                    bpm: 120.0,
                    origin: 0.0,
                }),
                gain: 1.0,
                measured: true,
                main: None,
                hot: [None; 8],
                memory: [None; MEMORY_CUES],
                ticket: current_ticket(),
            },
        );
        let mut data = vec![0.0f32; 64];
        service(&mut engine, &stage, &mut consumer, &mut data, 2);
        for command in [Command::SeekFrames(24_000.0), Command::LoopIn] {
            producer.push(Directed { deck: 0, command }).unwrap();
        }
        service(&mut engine, &stage, &mut consumer, &mut data, 2);
        let deck = &stage.snapshot().decks[0];
        assert_eq!(deck.loop_in, Some(24_000.0));
        assert!(deck.loop_start.is_none() && deck.loop_end.is_none());

        for command in [Command::SeekFrames(48_000.0), Command::LoopOut] {
            producer.push(Directed { deck: 0, command }).unwrap();
        }
        service(&mut engine, &stage, &mut consumer, &mut data, 2);
        let deck = &stage.snapshot().decks[0];
        assert!(deck.loop_in.is_none());
        assert_eq!(deck.loop_start, Some(24_000.0));
        assert_eq!(deck.loop_end, Some(48_000.0));
        assert!(stage.snapshot().decks[1].loop_in.is_none());
    }

    #[test]
    fn a_queued_arm_names_the_cue_until_a_queued_clear() {
        let stage = Stage::new();
        stage.set_output_rate(48_000);
        let mut engine = Engine::new(48_000);
        let (mut producer, mut consumer) = RingBuffer::<Directed>::new(16);
        let cue = 20_000.0;
        let mut hot = [None; 8];
        hot[2] = Some(Pad::cue(cue));
        let audio = Audio::from_frames(48_000, vec![[0.0, 0.0]; 48_000 * 4]);
        stage.offer(
            0,
            Prepared {
                track_id: 4,
                audio: Some(audio.clone()),
                grid: Some(BeatGrid {
                    bpm: 120.0,
                    origin: 0.0,
                }),
                gain: 1.0,
                measured: true,
                main: Some(10_000.0),
                hot,
                memory: [None; MEMORY_CUES],
                ticket: current_ticket(),
            },
        );
        stage.offer(
            1,
            Prepared {
                track_id: 5,
                audio: Some(audio),
                grid: Some(BeatGrid {
                    bpm: 120.0,
                    origin: 0.0,
                }),
                gain: 1.0,
                measured: true,
                main: Some(100.0),
                hot: [None; 8],
                memory: [None; MEMORY_CUES],
                ticket: current_ticket(),
            },
        );
        let mut data = vec![0.0f32; 64];
        service(&mut engine, &stage, &mut consumer, &mut data, 2);

        producer
            .push(Directed {
                deck: 0,
                command: Command::Play,
            })
            .unwrap();
        producer
            .push(Directed {
                deck: 0,
                command: Command::SetMaster,
            })
            .unwrap();
        producer
            .push(Directed {
                deck: 1,
                command: Command::ArmStartOnNextCue,
            })
            .unwrap();
        // Still sitting in the queue. The callback has not applied them.
        assert!(engine.master().is_none());
        assert!(engine.firing_cue().is_none());

        service(&mut engine, &stage, &mut consumer, &mut data, 2);
        assert_eq!(engine.master(), Some(0));
        assert_eq!(engine.armed_deck(), Some(1));
        assert_eq!(engine.firing_cue(), Some((0, cue)));
        let shot = stage.snapshot();
        assert_eq!(shot.decks[0].firing_cue, Some(cue));
        assert!(shot.decks[1].firing_cue.is_none());
        assert!(!shot.decks[1].playing);
        let json = serde_json::to_value(&shot).unwrap();
        assert_eq!(json["decks"][0]["firingCue"], serde_json::json!(cue));
        assert!(json["decks"][1]["firingCue"].is_null());

        producer
            .push(Directed {
                deck: 9,
                command: Command::ClearStartOnNextCue,
            })
            .unwrap();
        assert_eq!(stage.snapshot().decks[0].firing_cue, Some(cue));

        service(&mut engine, &stage, &mut consumer, &mut data, 2);
        let cleared = stage.snapshot();
        assert!(cleared.decks[0].firing_cue.is_none());
        assert!(cleared.decks[1].firing_cue.is_none());
        assert!(!engine.deck(1).unwrap().is_playing());
        assert_eq!(engine.master(), Some(0));

        producer
            .push(Directed {
                deck: 6,
                command: Command::SetMaster,
            })
            .unwrap();
        service(&mut engine, &stage, &mut consumer, &mut data, 2);
        let free = stage.snapshot();
        assert_eq!(free.master, Some(0), "chosen again: it is the one that plays");
        assert_eq!(free.sync, "on");
    }

    #[test]
    fn a_headphone_cue_is_published_for_the_mapping() {
        let stage = Stage::new();
        let mut engine = Engine::new(48_000);
        let (mut producer, mut consumer) = RingBuffer::<Directed>::new(8);
        let mut data = vec![0.0f32; 64];
        assert!(!stage.panel().headphone_cue(0));
        assert!(!stage.panel().headphone_cue(1));
        producer
            .push(Directed {
                deck: 1,
                command: Command::SetHeadphoneCue(true),
            })
            .unwrap();
        service(&mut engine, &stage, &mut consumer, &mut data, 2);
        assert!(stage.panel().headphone_cue(1));
        assert!(!stage.panel().headphone_cue(0));
        assert!(engine.headphone_cue(1));
        producer
            .push(Directed {
                deck: 1,
                command: Command::SetHeadphoneCue(false),
            })
            .unwrap();
        service(&mut engine, &stage, &mut consumer, &mut data, 2);
        assert!(!stage.panel().headphone_cue(1));
    }

    #[test]
    fn the_live_state_carries_the_tempo_fader() {
        let stage = Stage::new();
        let mut engine = Engine::new(48_000);
        let (mut producer, mut consumer) = RingBuffer::<Directed>::new(8);
        let mut data = vec![0.0f32; 64];
        service(&mut engine, &stage, &mut consumer, &mut data, 2);
        assert_eq!(stage.snapshot().decks[1].tempo, 1.0);
        producer
            .push(Directed {
                deck: 1,
                command: Command::SetTempo(1.02),
            })
            .unwrap();
        service(&mut engine, &stage, &mut consumer, &mut data, 2);
        let shot = stage.snapshot();
        assert_eq!(shot.decks[1].tempo, 1.02);
        assert_eq!(shot.decks[0].tempo, 1.0);
    }

    #[test]
    fn an_older_install_does_not_replace_a_newer_load() {
        let stage = Stage::new();
        stage.set_output_rate(48_000);
        let mut engine = Engine::new(48_000);
        let (_producer, mut consumer) = RingBuffer::<Directed>::new(8);
        let mut data = vec![0.0f32; 64];

        let first = stage.accept(0).expect("deck 0");
        let newer = stage.accept(0).expect("deck 0");
        stage.offer(0, silent(1, first));
        service(&mut engine, &stage, &mut consumer, &mut data, 2);
        assert_eq!(stage.track(0), -1, "the older install must not land");

        stage.offer(0, silent(2, newer));
        service(&mut engine, &stage, &mut consumer, &mut data, 2);
        assert_eq!(stage.track(0), 2);

        let queued = stage.accept(0).expect("deck 0");
        stage.offer(0, silent(3, queued));
        let latest = stage.accept(0).expect("deck 0");
        service(&mut engine, &stage, &mut consumer, &mut data, 2);
        assert_eq!(
            stage.track(0),
            2,
            "a file still waiting is dropped when a newer load is accepted"
        );
        stage.offer(0, silent(4, latest));
        service(&mut engine, &stage, &mut consumer, &mut data, 2);
        assert_eq!(stage.track(0), 4);

        let older = stage.accept(0).expect("deck 0");
        let newer_waiting = stage.accept(0).expect("deck 0");
        stage.offer(0, silent(5, newer_waiting));
        stage.offer(0, silent(6, older));
        service(&mut engine, &stage, &mut consumer, &mut data, 2);
        assert_eq!(
            stage.track(0),
            5,
            "an older offer must not drop a newer file that is already waiting"
        );
        stage.drain();
    }

    #[test]
    fn a_load_brings_its_gain_and_the_feed_shows_the_switch() {
        let stage = Stage::new();
        let mut engine = Engine::new(48_000);
        let (mut producer, mut consumer) = rtrb::RingBuffer::<Directed>::new(4);
        let mut data = vec![0.0f32; 512];
        stage.offer(1, Prepared { gain: 0.5, ..silent(3, current_ticket()) });
        service(&mut engine, &stage, &mut consumer, &mut data, 2);
        assert_eq!((engine.auto_gain(0), engine.auto_gain(1)), (1.0, 0.5));
        let gain = stage.snapshot().decks[1].gain;
        assert!((gain.auto.unwrap() + 6.0206).abs() < 1e-3);
        assert_eq!((gain.trim, gain.measured), (Some(0.0), true));
        assert!(stage.snapshot().auto_gain);
        assert_eq!(stage.snapshot().limit_db, 0.0);

        for (deck, command) in [(0, Command::SetAutoGainOn(false)), (1, Command::SetTrim(0.0))] {
            producer.push(Directed { deck, command }).unwrap();
        }
        service(&mut engine, &stage, &mut consumer, &mut data, 2);
        assert_eq!(engine.auto_gain(1), 1.0);
        assert!(!stage.snapshot().auto_gain);
        let gain = stage.snapshot().decks[1].gain;
        assert_eq!((gain.auto, gain.trim), (Some(0.0), None), "TRIM fully left is silence");
    }

    #[test]
    fn a_load_does_not_touch_the_heap_on_the_callback() {
        let stage = Stage::new();
        let mut engine = Engine::new(48_000);
        let (_producer, mut consumer) = RingBuffer::<Directed>::new(4);
        let mut data = vec![0.0f32; 512];
        let mut serve = |stage: &Stage| {
            crate::heap::counted(|| service(&mut engine, stage, &mut consumer, &mut data, 2))
        };
        // An empty deck, and then a deck whose file is replaced.
        for track in [1, 2] {
            let ticket = stage.accept(0).unwrap();
            let mut load = silent(track, ticket);
            load.main = Some(10.0);
            load.hot[0] = Some(Pad::hot_loop(10.0, 20.0));
            load.grid = Some(BeatGrid { bpm: 120.0, origin: 0.0 });
            stage.offer(0, load);
            assert_eq!(serve(&stage), 0, "track {track}");
            assert_eq!(stage.track(0), track);
        }
        // A load that went stale while it waited. The box holds the last copy
        // of its ticket.
        let epoch = LoadEpoch::new();
        stage.offer(0, silent(3, epoch.accept()));
        epoch.accept();
        drop(epoch);
        assert_eq!(serve(&stage), 0, "a stale load");
        assert_eq!(stage.track(0), 2);
        let left = |stage: &Stage| {
            let held = |slot: &&AtomicPtr<Prepared>| !slot.load(Ordering::Acquire).is_null();
            stage.retired.iter().filter(held).count()
        };
        assert!(left(&stage) > 0, "the boxes wait for another thread");
        stage.drain();
        assert_eq!(left(&stage), 0);
    }

    fn silent(track_id: i64, ticket: dj_engine::LoadTicket) -> Prepared {
        Prepared {
            track_id,
            audio: Some(Audio::from_frames(48_000, vec![[0.0, 0.0]; 64])),
            grid: None,
            gain: 1.0,
            measured: true,
            main: None,
            hot: [None; 8],
            memory: [None; MEMORY_CUES],
            ticket,
        }
    }
}
