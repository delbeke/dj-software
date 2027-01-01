//! The decks the screen can load, and the position it draws.
//!
//! The audio callback is the only owner of the engine. A worker decodes the
//! file and publishes chunks into one [`Audio`]. The first chunk is what
//! [`Stage::offer`] hands over. When loads overlap, the newest wins; see
//! [`crate::handover`]. The callback takes the file at the start of a buffer
//! and reads the chunks already published. The box the file came in carries the previous
//! file back, so the callback neither allocates nor frees. What
//! the decks hold leaves the callback as one [`Snapshot`] per buffer. A later
//! thread sends it to the window.

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicPtr, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::StreamConfig;
use dj_engine::{Audio, BeatGrid, Command, CueSlot, Engine, Pad, TempoMap, HOT_CUES, MEMORY_CUES};
use dj_protocol::{ColorFxState, CuePoint, DeckState, GainState, LiveState};
use rtrb::Consumer;

use crate::handover::{Handover, LoadTicket};
use crate::heard::{Meter, Sent, Verdict, Watch};
use crate::output::{render_engine, Directed};
use crate::panel::Panel;
use crate::played::crossfader_gain;
use crate::priority::Raised;
use crate::snapshot::{DeckCues, DeckShot, Snapshot, DECKS};
use crate::strain::{Pace, Strain};
use crate::{f32_config, find_device, HostError};
use dj_controllers::State;

const RETIRED: usize = 8;

/// What a deck does with a track that autoplay put on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Go {
    Now,
    /// When the other deck reaches its end.
    AtEnd,
    Wait,
}

/// A load by autoplay. It follows no beat and starts at the first sound.
#[derive(Debug, Clone, Copy)]
pub struct Auto {
    /// Where it starts, in source frames. The main cue stays where it is.
    pub start: f64,
    pub go: Go,
    /// Go back to the recorded speed.
    pub recorded: bool,
}

/// A file ready for one deck. Built off the audio thread.
pub struct Prepared {
    pub track_id: i64,
    /// Never empty in an offer. The callback takes it out, and leaves the file
    /// it replaced here to be freed off the callback.
    pub audio: Option<Audio>,
    pub grid: Option<BeatGrid>,
    /// Every tempo of a track that changes it. As with `audio`, the callback
    /// leaves what it replaced here.
    pub tempos: Option<Box<TempoMap>>,
    /// The gain that brings the track to the common loudness.
    pub gain: f32,
    /// Whether `gain` comes from the track, not from what most tracks are.
    pub measured: bool,
    pub main: Option<f64>,
    pub hot: [Option<Pad>; HOT_CUES],
    pub memory: [Option<f64>; MEMORY_CUES],
    /// Nothing for a load by hand.
    pub auto: Option<Auto>,
}

/// Shared with the callback. Every field is an atomic or a pointer the
/// callback only swaps.
pub struct Stage {
    pending: [Handover<Prepared>; DECKS],
    /// Loads the callback is done with, each with the file it replaced.
    retired: [AtomicPtr<Prepared>; RETIRED],
    retired_at: AtomicU64,
    /// What the callback last put on each deck, -1 for nothing, and how often
    /// it did. Only the callback uses these. Others read the snapshot, where
    /// a track comes with its own cues and position.
    installed: [AtomicI64; DECKS],
    measured: [AtomicBool; DECKS],
    /// How often each deck was given a track.
    given: [AtomicU64; DECKS],
    installs: AtomicU64,
    /// A deck that plays refuses another track.
    load_lock: AtomicBool,
    /// The newest snapshot, and what the controller tells the screen.
    panel: Arc<Panel>,
    /// Whether the callback keeps up.
    strain: Strain,
    /// Zero on the clock the screen gets its times in.
    opened: Instant,
}

impl Stage {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            pending: std::array::from_fn(|_| Handover::new()),
            retired: std::array::from_fn(|_| AtomicPtr::new(std::ptr::null_mut())),
            retired_at: AtomicU64::new(0),
            installed: std::array::from_fn(|_| AtomicI64::new(-1)),
            measured: std::array::from_fn(|_| AtomicBool::new(false)),
            given: std::array::from_fn(|_| AtomicU64::new(0)),
            installs: AtomicU64::new(0),
            load_lock: AtomicBool::new(true),
            panel: Arc::new(Panel::new(&Engine::new(48_000))),
            strain: Strain::default(),
            opened: Instant::now(),
        })
    }

    /// The next load on `deck`. It replaces one that is still being opened or
    /// waits here. The track on the deck stays until this load is installed.
    pub fn accept(&self, deck: usize) -> Option<LoadTicket> {
        Some(self.pending.get(deck)?.accept())
    }

    /// Hand a decoded file to the callback, unless `ticket` was replaced.
    pub fn offer(&self, deck: usize, ticket: &LoadTicket, load: Prepared) {
        if let Some(slot) = self.pending.get(deck) {
            self.drain();
            slot.offer(ticket, load);
        }
    }

    /// The track on `deck`, or -1.
    pub fn track(&self, deck: usize) -> i64 {
        self.panel
            .look(|shot| shot.deck(deck)?.track)
            .unwrap_or(-1)
    }

    /// How often `deck` was given a track.
    pub fn installs(&self, deck: usize) -> u64 {
        self.panel
            .look(|shot| shot.deck(deck).map(|deck| deck.installs))
            .unwrap_or(0)
    }

    /// The count of loads, and of loads on this deck, once `track` is on it
    /// and came after the first `before` of them.
    pub fn landed(&self, deck: usize, track: i64, before: u64) -> Option<(u64, u64)> {
        self.panel.look(|shot| {
            let there = shot.deck(deck)?;
            (there.track == Some(track) && there.installs > before)
                .then_some((shot.revision, there.installs))
        })
    }

    /// The decks as the callback last left them.
    pub fn look<R>(&self, look: impl FnOnce(&Snapshot) -> R) -> R {
        self.panel.look(look)
    }

    /// The deck is on the main output: its fader and the crossfader are open.
    pub fn heard(&self, deck: usize) -> bool {
        self.gain(deck as u8) * crossfader_gain(deck, self.crossfader()) > FADER_DOWN
    }

    /// Put a file that waits on its deck. Called at the start of the buffer.
    pub fn install(&self, engine: &mut Engine) {
        for index in 0..DECKS {
            let Some(mut load) = self.pending[index].take() else {
                continue;
            };
            let (Some(deck), Some(audio)) = (engine.deck_mut(index), load.audio.take()) else {
                self.retire(load);
                continue;
            };
            load.audio = deck.load(audio);
            deck.set_grid(load.grid);
            load.tempos = deck.set_tempos(load.tempos.take());
            deck.clear_cue(CueSlot::Main);
            for slot in 0..HOT_CUES as u8 {
                deck.clear_cue(CueSlot::Hot(slot));
            }
            for slot in 0..MEMORY_CUES as u8 {
                deck.clear_cue(CueSlot::Memory(slot));
            }
            // The deck waits on its main cue, so the first press of play or
            // CUE starts there. Without one it waits at the start.
            if let Some(frame) = load.main {
                deck.restore_cue(CueSlot::Main, frame);
                deck.seek_frames(frame);
            }
            for (slot, pad) in load.hot.iter().enumerate() {
                if let Some(pad) = pad {
                    deck.set_pad(slot as u8, *pad);
                }
            }
            for (slot, frame) in load.memory.iter().enumerate() {
                if let Some(frame) = frame {
                    deck.restore_cue(CueSlot::Memory(slot as u8), *frame);
                }
            }
            engine.set_auto_gain(index, load.gain);
            self.measured[index].store(load.measured, Ordering::Relaxed);
            if let Some(auto) = load.auto {
                deck_for_autoplay(engine, index, auto);
            }
            engine.loaded(index);
            match load.auto.map(|auto| auto.go) {
                Some(Go::Now) => engine.start_alone(index),
                Some(Go::AtEnd) => engine.apply(index, Command::QueueAtEnd),
                Some(Go::Wait) | None => {}
            }
            self.given[index].fetch_add(1, Ordering::Relaxed);
            self.installed[index].store(load.track_id, Ordering::Relaxed);
            self.installs.fetch_add(1, Ordering::Relaxed);
            self.retire(load);
        }
    }

    /// `at` is when the callback asked for the buffer.
    pub fn publish(&self, engine: &Engine, at: Instant) {
        let mut shot = Snapshot::of(engine);
        shot.at = at;
        shot.revision = self.installs.load(Ordering::Relaxed);
        for (index, deck) in shot.decks.iter_mut().enumerate() {
            if let Some(deck) = deck {
                let track = self.installed[index].load(Ordering::Relaxed);
                deck.track = (track >= 0).then_some(track);
                deck.installs = self.given[index].load(Ordering::Relaxed);
                deck.measured = self.measured[index].load(Ordering::Relaxed);
            }
        }
        self.panel.publish(shot);
    }

    /// Milliseconds on the clock the screen gets its times in.
    fn clock(&self, at: Instant) -> f64 {
        at.saturating_duration_since(self.opened).as_secs_f64() * 1000.0
    }

    /// The message for the screen.
    pub fn live(&self) -> LiveState {
        let shot = self.panel.look(|shot| *shot);
        LiveState {
            revision: shot.revision,
            at: self.clock(shot.at),
            sent: self.clock(Instant::now()),
            decks: shot
                .decks
                .iter()
                .flatten()
                .enumerate()
                .map(|(index, deck)| deck_state(deck, self.panel.tempo_fader(index as u8)))
                .collect(),
            browse: self.panel.browsed(),
            browse_presses: self.panel.browse_presses(),
            loads: self.panel.loads(),
            master: shot.master,
            sync: shot.sync,
            color_fx: ColorFxState {
                on: shot.color_fx_on,
                effect: shot.color_fx,
                list: self.panel.list_open(Instant::now()),
            },
            fx: shot.fx,
            crossfader: shot.crossfader_on,
            load_lock: self.load_lock(),
            auto_gain: shot.auto_gain_on,
            limit_db: (-20.0 * shot.limiting.max(1e-6).log10()).max(0.0),
            tempo_range: self.panel.range(),
            quantize: shot.quantize,
            late: self.strain.late(),
            load: self.strain.load(),
        }
    }

    /// Buffers that came too late since the start.
    pub fn late(&self) -> u64 {
        self.strain.late()
    }

    /// Any deck plays.
    pub fn any_playing(&self) -> bool {
        (0..DECKS as u8).any(|deck| self.playing(deck))
    }

    /// The track on `deck` with the cues it holds now. Nothing before the
    /// first buffer, or on a deck without a track.
    pub fn held(&self, deck: usize) -> Option<(i64, DeckCues)> {
        self.panel
            .look(|shot| Some((shot.deck(deck)?.track?, shot.cues(deck)?)))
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
        self.panel
            .look(|shot| if shot.crossfader_on { shot.crossfader } else { 0.5 })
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
    /// it here would run on the callback.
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

/// Sync goes off before the engine hears of the load, or the deck would take
/// the tempo of the other one.
fn deck_for_autoplay(engine: &mut Engine, index: usize, auto: Auto) {
    engine.turn_sync_off();
    if auto.recorded {
        // Not the fader: the screen then shows that the fader is elsewhere.
        engine.apply(index, Command::GlideTempo { to: 1.0, beats: 0.0 });
    }
    if let Some(deck) = engine.deck_mut(index) {
        // A loop on a pad would keep the playlist on one track.
        deck.set_auto_loops(false);
        deck.seek_frames(auto.start);
    }
}

/// A gain in dB, or nothing for silence.
fn decibels(gain: f64) -> Option<f64> {
    (gain > 0.0).then(|| 20.0 * gain.log10())
}

/// One deck, for the screen. `fader` is where the hardware tempo fader points.
fn deck_state(deck: &DeckShot, fader: Option<f64>) -> DeckState {
    DeckState {
        track_id: deck.track,
        position: deck.position,
        speed: deck.speed,
        playing: deck.playing,
        sample_rate: deck.sample_rate.unwrap_or(0),
        duration: deck.duration,
        tempo: deck.tempo,
        loop_start: deck.loop_region.map(|(start, _)| start),
        loop_end: deck.loop_region.map(|(_, end)| end),
        loop_in: deck.loop_in,
        slip_position: deck.slip,
        firing_cue: deck.firing_cue,
        cues: match deck.track {
            Some(_) => cue_points(&deck.cues),
            None => Vec::new(),
        },
        grid: deck.grid,
        flexible: deck.flexible,
        key_lock: deck.key_lock,
        gliding: deck.gliding,
        fader,
        fader_down: deck.gain <= FADER_DOWN,
        gain: GainState {
            auto: decibels(deck.auto_gain),
            trim: decibels(deck.trim),
            measured: deck.measured,
        },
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
    let at = Instant::now();
    stage.install(engine);
    render_engine(engine, commands, data, channels);
    stage.publish(engine, at);
}

fn cue_points(cues: &DeckCues) -> Vec<CuePoint> {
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
    fn service(&mut self, stage: &Stage, data: &mut [f32], channels: u16) {
        if let Some(rig) = self.rig.as_mut() {
            service(&mut rig.engine, stage, &mut rig.commands, data, channels);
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
    errors: Arc<AtomicU64>,
    /// What the callback writes, and what the card in use makes of it.
    sent: Arc<Sent>,
    meter: Option<Meter>,
    watch: Watch,
    /// Part of the name of the controller's card, which has to be woken.
    sleeper: Option<String>,
    #[cfg(test)]
    reopened: bool,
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
        output.sleeper = controller.map(str::to_lowercase);
        output.start(first_open(device_query, controller, open_device));
        output
    }

    /// Another controller, from now on. Its card is the one that has to be
    /// woken. The sound stays where it is.
    pub fn follow(&mut self, controller: &str) {
        self.sleeper = Some(controller.to_lowercase());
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
            errors: Arc::new(AtomicU64::new(0)),
            sent: Arc::default(),
            meter: None,
            watch: Watch::default(),
            sleeper: None,
            #[cfg(test)]
            reopened: false,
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

    /// Open the card again when a deck plays and none of it arrives there. See
    /// [`crate::heard`]. Called many times a second. True when the card did
    /// not open and the sound is on another output now.
    pub fn check_sound(&mut self, now: Instant) -> bool {
        let Sink::Card { name, .. } = &self.sink else {
            return false;
        };
        let heard = self.meter.as_ref().and_then(Meter::peak);
        match self.watch.look(now, self.sent.take(), heard) {
            Verdict::Fine => false,
            Verdict::Reopen => {
                let name = name.clone();
                #[cfg(test)]
                {
                    self.reopened = true;
                }
                eprintln!("No sound arrives at {name}. Opening it again.");
                match self.move_to(&name) {
                    Ok(()) => false,
                    Err(err) => {
                        eprintln!("{err}");
                        !self.is_on(&name)
                    }
                }
            }
            Verdict::GiveUp => {
                eprintln!("Still no sound at {name}. Restart the app, or unplug the card.");
                false
            }
        }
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
        self.watch = Watch::default();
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
        Some(Lent {
            rig: Some(rig),
            home: self.home.0.clone(),
        })
    }

    fn play_on(&mut self, opened: Opened) -> Result<(), HostError> {
        let mut lent = self
            .lend(opened.rate)
            .ok_or_else(|| HostError::Stream("the last sound card did not close".into()))?;
        let sleeper = self.sleeper.as_ref();
        if sleeper.is_some_and(|name| opened.name.to_lowercase().contains(name)) {
            // It may be awake already, so go on without this.
            if let Err(err) = crate::wake::wake(&opened.name) {
                eprintln!("{} could not be woken and may stay silent: {err}", opened.name);
            }
        }
        let channels = opened.channels;
        let stage = Arc::clone(&self.stage);
        let errors = Arc::clone(&self.errors);
        let sent = Arc::clone(&self.sent);
        let rate = opened.rate;
        let mut raised = Raised::default();
        let mut pace = Pace::default();
        let stream = opened
            .device
            .build_output_stream(
                &opened.config,
                move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
                    let asked = Instant::now();
                    raised.once();
                    lent.service(&stage, data, channels);
                    sent.note(data);
                    let frames = data.len() / usize::from(channels.max(1));
                    pace.note(&stage.strain, asked, Instant::now(), frames, rate);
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
        self.meter = Meter::of(&opened.name);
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
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let join = std::thread::spawn(move || {
            let mut data = vec![0.0f32; 256 * 2];
            while !stopped.load(Ordering::Acquire) {
                lent.service(&stage, &mut data, 2);
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        self.sink = Sink::Clock {
            stop,
            join: Some(join),
        };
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
    use dj_engine::SyncMode;
    use rtrb::RingBuffer;

    /// The whole of a load that nothing else gets in the way of.
    fn put(stage: &Stage, deck: usize, load: Prepared) {
        let ticket = stage.accept(deck).expect("a deck");
        stage.offer(deck, &ticket, load);
    }

    #[test]
    fn a_position_comes_with_the_moment_its_buffer_was_asked_for() {
        let stage = Stage::new();
        let engine = Engine::new(48_000);
        let asked = Instant::now();
        std::thread::sleep(Duration::from_millis(5));
        stage.publish(&engine, asked);
        let first = stage.live();
        assert!(first.sent - first.at >= 5.0, "{} after {}", first.sent, first.at);
        stage.publish(&engine, asked + Duration::from_millis(10));
        let second = stage.live();
        assert!((second.at - first.at - 10.0).abs() < 1e-6, "{} after {}", second.at, first.at);
        assert!(second.sent >= first.sent);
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

    /// Needs the FLX4, headphones on it, and somebody who listens. Nothing may
    /// use the card for two minutes before. Without the wake there is one beep
    /// at a time, which should not be heard, and with it there are two:
    /// `cargo test -p dj-host a_card_that_sleeps -- --ignored --nocapture`
    #[test]
    #[ignore = "plays on the FLX4, for somebody to listen to"]
    fn a_card_that_sleeps_is_woken() {
        for (beeps, sleeper) in [(1, None), (2, Some("flx4".to_string()))] {
            let (mut queue, commands) = rtrb::RingBuffer::new(8);
            let mut output = Output::idle(Stage::new(), commands);
            output.sleeper = sleeper;
            let mut rig = output.home.1.try_recv().unwrap();
            let sound = (0..48_000 * 12)
                .map(|frame| {
                    let at = frame % 144_000;
                    let on = at / 14_400 < beeps && at % 14_400 < 7_200;
                    [if on { 0.08 * (frame as f32 * 0.0785).sin() } else { 0.0 }; 2]
                })
                .collect();
            rig.engine.deck_mut(0).unwrap().load(Audio::from_frames(48_000, sound));
            output.home.0.try_send(rig).ok().unwrap();
            for command in [dj_engine::Command::SetHeadphoneCue(true), dj_engine::Command::Play] {
                queue.push(Directed { deck: 0, command }).unwrap();
            }
            println!("{beeps}");
            output.start(open_device(Some("FLX4")));
            assert!(output.is_on("FLX4"));
            std::thread::sleep(Duration::from_secs(11));
        }
    }

    /// Needs the FLX4 and a second output that is silent. The tone is at
    /// -34 dBFS and only on the main channels:
    /// `cargo test -p dj-host a_card_that_takes -- --ignored --nocapture`
    #[test]
    #[ignore = "plays on the FLX4"]
    fn a_card_that_takes_the_sound_and_plays_none_is_opened_again() {
        let (mut queue, commands) = rtrb::RingBuffer::new(8);
        let stage = Stage::new();
        let mut output = Output::idle(Arc::clone(&stage), commands);
        let mut rig = output.home.1.try_recv().unwrap();
        let tone = (0..48_000 * 20)
            .map(|frame| [0.02 * (frame as f32 * 0.0576).sin(); 2])
            .collect();
        rig.engine.deck_mut(0).unwrap().load(Audio::from_frames(48_000, tone));
        output.home.0.try_send(rig).ok().unwrap();
        queue
            .push(Directed {
                deck: 0,
                command: dj_engine::Command::Play,
            })
            .unwrap();
        output.start(open_device(Some("FLX4")));
        assert!(output.is_on("FLX4"));

        let listen = |output: &mut Output, millis: u64| {
            let until = Instant::now() + Duration::from_millis(millis);
            let (mut loudest, mut changes) = (0.0f32, 0);
            let mut measured = output.meter.is_some();
            while Instant::now() < until {
                assert!(!output.check_sound(Instant::now()));
                let peak = output.meter.as_ref().and_then(Meter::peak);
                measured &= peak.is_some();
                loudest = loudest.max(peak.unwrap_or(0.0));
                changes += usize::from(std::mem::take(&mut output.reopened));
                std::thread::sleep(Duration::from_millis(20));
            }
            assert!(measured, "the card has a meter");
            (loudest, changes)
        };
        let (heard, changes) = listen(&mut output, 4_000);
        println!("healthy: heard {heard}, opened again {changes} times");
        assert!(heard > 0.01);
        assert_eq!(changes, 0);

        // The fault cannot be ordered, so listen at an output nobody uses.
        use cpal::traits::HostTrait;
        let other = cpal::default_host()
            .output_devices()
            .unwrap()
            .filter_map(|device| device.name().ok())
            .find(|name| !name.contains("FLX4"))
            .expect("a second output");
        output.meter = Meter::of(&other);
        println!("{other}: {:?}", output.meter.as_ref().map(Meter::peak));
        let (heard, changes) = listen(&mut output, 6_000);
        println!("fault: heard {heard}, opened again {changes} times");
        assert_eq!(changes, 1, "one repair is enough");
        assert!(heard > 0.01, "the sound is back");
        assert!(output.is_on("FLX4"));
    }

    #[test]
    fn a_loaded_deck_and_the_queue_survive_a_move_to_another_output() {
        let stage = Stage::new();
        let (mut producer, commands) = RingBuffer::<Directed>::new(16);
        let mut output = Output::idle(Arc::clone(&stage), commands);
        let audio = Audio::from_frames(44_100, vec![[0.5, 0.5]; 44_100]);
        put(&stage, 0, Prepared { audio: Some(audio), ..silent(7) });
        let mut data = vec![0.0f32; 512];
        let mut lent = output.lend(48_000).unwrap();
        lent.service(&stage, &mut data, 2);
        assert_eq!(stage.track(0), 7);
        assert!(!output.is_on("FLX4"));

        // Pressed while neither card asks for buffers.
        drop(lent);
        assert!(!output.card_died(), "there was no card to lose");
        let play = Command::Play;
        producer.push(Directed { deck: 0, command: play }).unwrap();

        let mut lent = output.lend(44_100).expect("the rig came home");
        lent.service(&stage, &mut data, 2);
        assert!(stage.playing(0));
        let shot = stage.live();
        assert_eq!(shot.decks[0].track_id, Some(7));
        assert!((shot.decks[0].position - 256.0).abs() < 1e-6, "one frame each");
        assert!((shot.decks[0].speed - 44_100.0).abs() < 1.0);
        drop(lent);

        output.play_on_clock();
        let before = stage.live().decks[0].position;
        let patience = std::time::Instant::now() + Duration::from_secs(5);
        while stage.live().decks[0].position <= before {
            assert!(std::time::Instant::now() < patience, "the clock runs");
            std::thread::sleep(Duration::from_millis(5));
        }
        output.sink = Sink::Nothing;
        assert!(output.lend(48_000).is_some(), "the clock gives it back too");
    }

    #[test]
    fn a_load_reaches_the_deck_and_the_playhead_moves() {
        let stage = Stage::new();
        let mut engine = Engine::new(48_000);
        let (mut producer, mut consumer) = RingBuffer::<Directed>::new(16);
        let mut hot = [None; 8];
        hot[0] = Some(Pad::cue(80.0));
        hot[5] = Some(Pad::hot_loop(100.0, 200.0));
        let mut memory = [None; MEMORY_CUES];
        memory[0] = Some(30.0);
        put(
            &stage,
            0,
            Prepared {
                track_id: 7,
                audio: Some(Audio::from_frames(48_000, vec![[0.0, 0.0]; 48_000])),
                grid: Some(BeatGrid {
                    bpm: 120.0,
                    origin: 10.0,
                }),
                tempos: None,
                gain: 1.0,
                measured: true,
                main: Some(50.0),
                hot,
                memory,
                auto: None,
            },
        );
        let mut data = vec![0.0f32; 64];
        assert!(stage.held(0).is_none(), "nothing to write back yet");
        service(&mut engine, &stage, &mut consumer, &mut data, 2);
        let deck = engine.deck(0).unwrap();
        assert_eq!(stage.track(0), 7);
        assert_eq!(stage.landed(0, 7, 0), Some((1, 1)));
        assert_eq!(stage.landed(0, 7, 1), None, "that load was there before");
        assert_eq!(stage.landed(0, 8, 0), None);
        let (track, cues) = stage.held(0).expect("cues to write back");
        assert_eq!((track, cues.main), (7, Some(50.0)));
        assert!(stage.held(1).is_none(), "a deck without a track");
        assert_eq!(deck.cue(CueSlot::Main), Some(50.0));
        assert_eq!(deck.cue(CueSlot::Hot(0)), Some(80.0));
        assert_eq!(deck.cue(CueSlot::Memory(0)), Some(30.0));
        assert!((deck.grid().unwrap().bpm - 120.0).abs() < 1e-6);
        assert!(!deck.is_playing());
        assert_eq!(deck.position_frames(), 50.0, "the deck waits on its main cue");
        let cues = stage.live().decks[0].cues.clone();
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
        assert_eq!(deck.pad(5).and_then(|pad| pad.end), Some(200.0));
        assert!(deck.loop_region().is_none(), "loading does not arm a hot loop");
        let json = serde_json::to_value(&cues).unwrap();
        assert_eq!(json[2]["endFrame"], 200.0);
        assert!(json[1].get("endFrame").is_none());
        assert!(stage.live().decks[1].cues.is_empty());

        put(
            &stage,
            0,
            Prepared {
                track_id: 8,
                audio: Some(Audio::from_frames(48_000, vec![[0.0, 0.0]; 48_000])),
                grid: None,
                tempos: None,
                gain: 1.0,
                measured: true,
                main: None,
                hot: [None; 8],
                memory: [None; MEMORY_CUES],
                auto: None,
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
        let shot = stage.live();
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
        let mut engine = Engine::new(48_000);
        let (mut producer, mut consumer) = RingBuffer::<Directed>::new(16);
        let beat = 48_000.0 * 60.0 / 120.0;
        put(
            &stage,
            0,
            Prepared {
                track_id: 3,
                audio: Some(Audio::from_frames(48_000, vec![[0.0, 0.0]; 48_000 * 8])),
                grid: Some(BeatGrid {
                    bpm: 120.0,
                    origin: 0.0,
                }),
                tempos: None,
                gain: 1.0,
                measured: true,
                main: None,
                hot: [None; 8],
                memory: [None; MEMORY_CUES],
                auto: None,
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
        let shot = stage.live();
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
        let mut engine = Engine::new(48_000);
        let (mut producer, mut consumer) = RingBuffer::<Directed>::new(16);
        put(
            &stage,
            0,
            Prepared {
                track_id: 4,
                audio: Some(Audio::from_frames(48_000, vec![[0.0, 0.0]; 48_000 * 8])),
                grid: Some(BeatGrid {
                    bpm: 120.0,
                    origin: 0.0,
                }),
                tempos: None,
                gain: 1.0,
                measured: true,
                main: None,
                hot: [None; 8],
                memory: [None; MEMORY_CUES],
                auto: None,
            },
        );
        let mut data = vec![0.0f32; 64];
        service(&mut engine, &stage, &mut consumer, &mut data, 2);
        for command in [Command::SeekFrames(24_000.0), Command::LoopIn] {
            producer.push(Directed { deck: 0, command }).unwrap();
        }
        service(&mut engine, &stage, &mut consumer, &mut data, 2);
        let deck = &stage.live().decks[0];
        assert_eq!(deck.loop_in, Some(24_000.0));
        assert!(deck.loop_start.is_none() && deck.loop_end.is_none());

        for command in [Command::SeekFrames(48_000.0), Command::LoopOut] {
            producer.push(Directed { deck: 0, command }).unwrap();
        }
        service(&mut engine, &stage, &mut consumer, &mut data, 2);
        let deck = &stage.live().decks[0];
        assert!(deck.loop_in.is_none());
        assert_eq!(deck.loop_start, Some(24_000.0));
        assert_eq!(deck.loop_end, Some(48_000.0));
        assert!(stage.live().decks[1].loop_in.is_none());
    }

    #[test]
    fn a_queued_arm_names_the_cue_until_a_queued_clear() {
        let stage = Stage::new();
        let mut engine = Engine::new(48_000);
        let (mut producer, mut consumer) = RingBuffer::<Directed>::new(16);
        let cue = 20_000.0;
        let mut hot = [None; 8];
        hot[2] = Some(Pad::cue(cue));
        let audio = Audio::from_frames(48_000, vec![[0.0, 0.0]; 48_000 * 4]);
        put(
            &stage,
            0,
            Prepared {
                track_id: 4,
                audio: Some(audio.clone()),
                grid: Some(BeatGrid {
                    bpm: 120.0,
                    origin: 0.0,
                }),
                tempos: None,
                gain: 1.0,
                measured: true,
                main: Some(10_000.0),
                hot,
                memory: [None; MEMORY_CUES],
                auto: None,
            },
        );
        put(
            &stage,
            1,
            Prepared {
                track_id: 5,
                audio: Some(audio),
                grid: Some(BeatGrid {
                    bpm: 120.0,
                    origin: 0.0,
                }),
                tempos: None,
                gain: 1.0,
                measured: true,
                main: Some(100.0),
                hot: [None; 8],
                memory: [None; MEMORY_CUES],
                auto: None,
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
        let shot = stage.live();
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
        assert_eq!(stage.live().decks[0].firing_cue, Some(cue));

        service(&mut engine, &stage, &mut consumer, &mut data, 2);
        let cleared = stage.live();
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
        let free = stage.live();
        assert_eq!(free.master, Some(0), "chosen again: it is the one that plays");
        assert_eq!(free.sync, SyncMode::On);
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
        assert_eq!(stage.live().decks[1].tempo, 1.0);
        producer
            .push(Directed {
                deck: 1,
                command: Command::SetTempo(1.02),
            })
            .unwrap();
        service(&mut engine, &stage, &mut consumer, &mut data, 2);
        let shot = stage.live();
        assert_eq!(shot.decks[1].tempo, 1.02);
        assert_eq!(shot.decks[0].tempo, 1.0);
    }

    #[test]
    fn an_older_install_does_not_replace_a_newer_load() {
        let stage = Stage::new();
        let mut engine = Engine::new(48_000);
        let (_producer, mut consumer) = RingBuffer::<Directed>::new(8);
        let mut data = vec![0.0f32; 64];

        let first = stage.accept(0).expect("deck 0");
        let newer = stage.accept(0).expect("deck 0");
        stage.offer(0, &first, silent(1));
        service(&mut engine, &stage, &mut consumer, &mut data, 2);
        assert_eq!(stage.track(0), -1, "the older install must not land");

        stage.offer(0, &newer, silent(2));
        service(&mut engine, &stage, &mut consumer, &mut data, 2);
        assert_eq!(stage.track(0), 2);

        let queued = stage.accept(0).expect("deck 0");
        stage.offer(0, &queued, silent(3));
        let latest = stage.accept(0).expect("deck 0");
        service(&mut engine, &stage, &mut consumer, &mut data, 2);
        assert_eq!(
            stage.track(0),
            2,
            "a file still waiting is dropped when a newer load is accepted"
        );
        stage.offer(0, &latest, silent(4));
        service(&mut engine, &stage, &mut consumer, &mut data, 2);
        assert_eq!(stage.track(0), 4);

        let older = stage.accept(0).expect("deck 0");
        let newer_waiting = stage.accept(0).expect("deck 0");
        stage.offer(0, &newer_waiting, silent(5));
        stage.offer(0, &older, silent(6));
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
        put(&stage, 1, Prepared { gain: 0.5, ..silent(3) });
        service(&mut engine, &stage, &mut consumer, &mut data, 2);
        assert_eq!((engine.auto_gain(0), engine.auto_gain(1)), (1.0, 0.5));
        let gain = stage.live().decks[1].gain;
        assert!((gain.auto.unwrap() + 6.0206).abs() < 1e-3);
        assert_eq!((gain.trim, gain.measured), (Some(0.0), true));
        assert!(stage.live().auto_gain);
        assert_eq!(stage.live().limit_db, 0.0);

        for (deck, command) in [(0, Command::SetAutoGainOn(false)), (1, Command::SetTrim(0.0))] {
            producer.push(Directed { deck, command }).unwrap();
        }
        service(&mut engine, &stage, &mut consumer, &mut data, 2);
        assert_eq!(engine.auto_gain(1), 1.0);
        assert!(!stage.live().auto_gain);
        let gain = stage.live().decks[1].gain;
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
            let mut load = silent(track);
            load.main = Some(10.0);
            load.hot[0] = Some(Pad::hot_loop(10.0, 20.0));
            load.grid = Some(BeatGrid { bpm: 120.0, origin: 0.0 });
            put(&stage, 0, load);
            assert_eq!(serve(&stage), 0, "track {track}");
            assert_eq!(stage.track(0), track);
        }
        for (deck, go) in [(0, Go::Now), (1, Go::AtEnd), (1, Go::Wait)] {
            let auto = Some(Auto { start: 5.0, go, recorded: true });
            put(&stage, deck, Prepared { auto, ..silent(3) });
            assert_eq!(serve(&stage), 0, "an autoplay load, {go:?}");
            assert_eq!(stage.track(deck), 3);
        }
        let left = |stage: &Stage| {
            let held = |slot: &&AtomicPtr<Prepared>| !slot.load(Ordering::Acquire).is_null();
            stage.retired.iter().filter(held).count()
        };
        assert!(left(&stage) > 0, "the boxes wait for another thread");
        stage.drain();
        assert_eq!(left(&stage), 0);
    }

    fn silent(track_id: i64) -> Prepared {
        Prepared {
            track_id,
            audio: Some(Audio::from_frames(48_000, vec![[0.0, 0.0]; 64])),
            grid: None,
            tempos: None,
            gain: 1.0,
            measured: true,
            main: None,
            hot: [None; 8],
            memory: [None; MEMORY_CUES],
            auto: None,
        }
    }
}
