//! One deck. Playback position, tempo, pitch, loops, and cues live here.
//! The mixer and the sync leader live on [`crate::Engine`], because they need
//! every deck at once.

use crate::audio::{Audio, GAP_FADE_FRAMES};
use dj_protocol::{
    BeatGrid, Command, CueSlot, Division, EqBand, Pad, Quantize, TempoMap, HOT_CUES, MEMORY_CUES,
};

use crate::eq::{Glide as GainGlide, Tone};
use crate::keylock::KeyLock;
use crate::sinc::{Sinc, HALF};

/// How long the loop join is crossfaded, in seconds. Long enough to hide a
/// splice, short enough that a one-beat loop still has a clean middle.
const LOOP_FADE_SECONDS: f64 = 0.006;

/// Tempos outside this range skip the stretcher. A scratch is much faster
/// than a fader, and it sounds better as a turntable than stretched.
/// 2× stays inside: syncing a 70 BPM track up to 140 is a normal move.
const STRETCH_MIN: f64 = 0.25;
const STRETCH_MAX: f64 = 4.0;

/// A tempo this close to 1 is played by the plain reader, which is exact.
const UNITY: f64 = 0.001;
/// Seconds the stretcher keeps playing at unity before the plain reader
/// takes over, so sync bending across 1 does not swap the two back and forth.
const UNITY_LINGER: f64 = 1.0;

/// A pitch bend from the wheel falls off with this time constant, in seconds.
/// A fast platter seek moves by the distance one such fade would cover,
/// so one tick is that far and the playhead then stays put.
const GESTURE_TAU: f64 = 0.05;

/// How tightly the record follows the platter, per second. It runs `2 / this`
/// behind the hand, 20 ms. The controller sends steps, a few milliseconds
/// apart, and a tighter hold makes them audible as a flutter in the pitch.
const PLATTER_FOLLOW: f64 = 100.0;
/// Below this distance in seconds and this speed the record has arrived.
const PLATTER_REST: (f64, f64) = (1e-5, 1e-3);
/// The sound fades out below this platter speed. A record that stands still
/// is silent, and holding one sample instead would click at both ends.
const PLATTER_QUIET: f64 = 0.02;

/// The record under the hand. The wheel reports how far it turned, and the
/// record covers exactly that distance, at the speed of the hand.
#[derive(Debug, Clone, Copy, Default)]
struct Platter {
    /// Seconds of recording the hand has moved that are not played yet.
    owed: f64,
    /// Speed at the end of the last buffer. `1.0` is the recorded speed.
    speed: f64,
    /// Mean speed over the current buffer. This is what the playhead uses.
    rate: f64,
}

impl Platter {
    fn turn(&mut self, seconds: f64) {
        if seconds.is_finite() {
            self.owed += seconds;
        }
    }

    fn is_turning(&self) -> bool {
        self.owed != 0.0 || self.speed != 0.0 || self.rate != 0.0
    }

    /// Follow the hand for `dt` seconds. This is a critically damped spring,
    /// solved exactly, so the distance does not depend on the buffer size and
    /// a hand that stops is not overshot.
    fn run(&mut self, dt: f64) {
        let before = self.owed;
        let pull = PLATTER_FOLLOW * before - self.speed;
        let fade = (-PLATTER_FOLLOW * dt).exp();
        self.owed = (before + pull * dt) * fade;
        self.speed = PLATTER_FOLLOW * self.owed - pull * fade;
        if self.owed.abs() < PLATTER_REST.0 && self.speed.abs() < PLATTER_REST.1 {
            self.owed = 0.0;
            self.speed = 0.0;
        }
        self.rate = (before - self.owed) / dt;
    }

    /// How loud the record is at the end of this buffer. It is silent by the
    /// time it stands still, so the silence after it does not click.
    fn level(&self) -> f32 {
        if self.owed == 0.0 && self.speed == 0.0 {
            return 0.0;
        }
        (self.rate.abs() / PLATTER_QUIET).min(1.0) as f32
    }
}

/// The out point a loop join is already blending from.
///
/// Halve and double move the loop's out point at once. The first few
/// milliseconds of a lap are a crossfade against the out point, so changing
/// it mid-blend clicks. This keeps the out point that lap started with until
/// the playhead leaves the fade. The next lap uses the loop's own out point.
#[derive(Debug, Clone, Copy)]
struct Join {
    end: f64,
    fade: f64,
}

/// A loop roll that is held.
#[derive(Debug, Clone, Copy)]
struct Roll {
    /// The loop that was on before the press. It comes back at the end.
    previous: Option<(f64, f64)>,
    /// Where the track would be without the roll. The release seeks there.
    slip: f64,
}

/// A tempo on its way to another, in source seconds.
#[derive(Debug, Clone, Copy)]
struct Glide {
    from: f64,
    to: f64,
    length: f64,
    done: f64,
}

/// Something the deck promised to do at a later source frame.
#[derive(Debug, Clone, Copy)]
struct Scheduled {
    at: f64,
    action: ScheduledAction,
}

#[derive(Debug, Clone, Copy)]
enum ScheduledAction {
    Jump(f64),
    /// Seek to the cue, then stop. The wait is the same as [`ScheduledAction::Jump`].
    JumpThenPause(f64),
    StoreCue(CueSlot),
    BeatJump(f64),
    /// Turn a hot loop on and land inside it: start, end, landing.
    HotLoop(f64, f64, f64),
}

/// A playing deck. `process` fills an output buffer and is the only way audio
/// leaves. The stretcher and its buffers are built in `load`, so a later
/// callback does not have to construct them.
#[derive(Debug)]
pub struct Deck {
    audio: Option<Audio>,
    /// Position in source frames. Fractional because tempo is not always 1.
    position: f64,
    /// Fader. Source seconds per output second at the recorded pitch.
    tempo: f64,
    glide: Option<Glide>,
    /// Counts every tempo change that did not come from the fader. A mapping
    /// reads it to make the fader catch the tempo again.
    tempo_moves: u64,
    /// Extra multiplier from sync. Not the fader, and 1 unless sync is on.
    rate_bend: f64,
    /// Set while a nudge button is held. Sync does not fight it.
    nudge: Option<f64>,
    /// Jog-wheel offset added to the tempo. Fades on its own.
    jog: f64,
    /// The hand is on the platter, which then replaces the fader.
    held: bool,
    platter: Platter,
    /// Level the platter speed left the last buffer at. `None` after silence.
    platter_gain: Option<f32>,
    /// Shift plus the platter. The playhead moves by seeks and the deck stays
    /// silent until the platter is released. Playing or paused is untouched.
    searching: bool,
    playing: bool,
    /// Reads between two frames, for everything but the stretcher.
    sinc: Sinc,
    key_lock: bool,
    key: KeyLock,
    /// The last buffer went through the stretcher.
    stretching: bool,
    /// Seconds the stretcher has been playing at a tempo of 1.
    at_unity: f64,
    /// Fade across a missing frame. `1` inside audio that was already
    /// published. A miss under the playhead pulls it down across
    /// [`GAP_FADE_FRAMES`], and the next published frames bring it back up
    /// the same way. A seek sets it to the landing frame, so a jump is not
    /// a ramp. The plain reader fades ahead of the edge. The stretcher
    /// fades after it, over sound it makes from the frames before the edge.
    gap_gain: f32,
    /// Inclusive start, exclusive end, in source frames.
    loop_region: Option<(f64, f64)>,
    /// Set while a resize has moved the out point and the playhead is still
    /// inside the join that was blending from the old one.
    join: Option<Join>,
    loop_in: Option<f64>,
    /// Set while a roll is held. [`Self::loop_region`] is then the roll.
    roll: Option<Roll>,
    /// The grid under the playhead. On a track whose tempo changes it is the
    /// line of one stretch, and [`Self::enter_stretch`] moves it to the next.
    grid: Option<BeatGrid>,
    /// Every tempo of the track. It stays here when a grid set by hand takes
    /// its place, because this thread cannot free it.
    tempos: Option<Box<TempoMap>>,
    /// The deck plays on `tempos`.
    flexible: bool,
    /// Which of the stretches `grid` is the line of.
    stretch: usize,
    /// The playhead was moved, and did not play its way there.
    jumped: bool,
    quantize: Quantize,
    main_cue: Option<f64>,
    /// CUE is held on a paused deck that sat on its main cue, so the deck
    /// plays until the release takes it back there.
    cue_preview: bool,
    pads: [Option<Pad>; HOT_CUES],
    /// A main or hot cue set this many seconds or less from a beat is stored on it.
    cue_snap: f64,
    /// Exact frames, packed from index 0. Empty slots stay empty.
    memory_cues: [Option<f64>; MEMORY_CUES],
    scheduled: Option<Scheduled>,
    /// Isolator, filter, and noise. Built with the deck, so the callback does not allocate.
    tone: Tone,
    /// The auto gain of the track. It comes before the EQ, so it does not reach
    /// the noise.
    track_gain: GainGlide,
    /// Set while the deck fades out. It pauses when this arrives at 0.
    leaving: Option<GainGlide>,
    /// Whether a pad's auto loop turns on when the playhead reaches it.
    auto_loops: bool,
}

impl Deck {
    /// An empty deck: no file, fader at 1, key lock off, quantize at its defaults.
    pub fn new() -> Self {
        Self {
            audio: None,
            position: 0.0,
            tempo: 1.0,
            glide: None,
            tempo_moves: 0,
            rate_bend: 1.0,
            nudge: None,
            jog: 0.0,
            held: false,
            platter: Platter::default(),
            platter_gain: None,
            searching: false,
            playing: false,
            sinc: Sinc::new(),
            key_lock: false,
            key: KeyLock::new(),
            stretching: false,
            at_unity: 0.0,
            gap_gain: 1.0,
            loop_region: None,
            join: None,
            loop_in: None,
            roll: None,
            grid: None,
            tempos: None,
            flexible: false,
            stretch: 0,
            jumped: false,
            quantize: Quantize::default(),
            main_cue: None,
            cue_preview: false,
            pads: [None; HOT_CUES],
            cue_snap: 0.0,
            memory_cues: [None; MEMORY_CUES],
            scheduled: None,
            tone: Tone::new(),
            track_gain: GainGlide::at(1.0),
            leaving: None,
            auto_loops: true,
        }
    }

    /// Replace the file. The previous file is returned so the caller can free
    /// it off the audio thread. Cues and the grid stay until the caller sets them.
    pub fn load(&mut self, audio: Audio) -> Option<Audio> {
        let previous = self.audio.replace(audio);
        self.position = 0.0;
        self.platter = Platter::default();
        self.playing = false;
        self.leaving = None;
        self.auto_loops = true;
        self.loop_region = None;
        self.join = None;
        self.loop_in = None;
        self.roll = None;
        self.scheduled = None;
        self.cue_preview = false;
        self.rate_bend = 1.0;
        self.glide = None;
        self.gap_gain = 1.0;
        self.tone.reset_state();
        self.key.clear();
        previous
    }

    /// The part of a command that needs only this deck. [`crate::Engine::apply`]
    /// is the way in, and it handles what depends on the mix or the master.
    pub(crate) fn apply(&mut self, command: Command) {
        match command {
            Command::Play if self.cue_preview => self.cue_preview = false,
            Command::Pause if self.cue_preview => self.cue_preview = false,
            Command::Play => self.play(),
            Command::Pause => self.pause(),
            Command::SeekFrames(frames) => {
                self.drop_roll();
                self.seek_frames(frames);
            }
            Command::SetTempo(tempo) => self.set_tempo(tempo),
            Command::SetKeyLock(enabled) => self.set_key_lock(enabled),
            Command::CuePress => self.cue_press(),
            Command::CueRelease => self.cue_release(),
            Command::ClearCue(slot) => self.clear_cue(slot),
            Command::ToggleCue(slot) if self.cue(slot).is_some() => self.clear_cue(slot),
            // The engine jumps when the slot holds a cue, so here it is empty.
            Command::ToggleCue(slot) | Command::PressCue(slot) => self.set_cue(slot),
            Command::LoopIn => self.loop_in(),
            Command::LoopOut => self.loop_out(),
            Command::ClearLoop => self.clear_loop(),
            Command::LoopRoll(beats) => self.loop_roll(beats),
            Command::LoopRollRelease => self.loop_roll_release(),
            Command::BeatLoop(beats) => self.beat_loop(beats),
            Command::LoopHalve => self.resize_loop(0.5),
            Command::LoopDouble => self.resize_loop(2.0),
            Command::BeatJump(beats) => self.beat_jump(beats),
            Command::PlaceCue {
                slot,
                start,
                end,
                auto,
            } => self.place_cue(slot, start, end, auto),
            Command::GlideTempo { to, beats } => self.glide_tempo(to, beats),
            Command::StopGlide => self.glide = None,
            Command::Nudge(amount) => {
                if amount.is_finite() {
                    self.nudge = Some(amount);
                }
            }
            Command::NudgeRelease => self.nudge = None,
            Command::Jog(amount) => {
                if self.playing && amount.is_finite() {
                    self.jog = amount;
                }
            }
            Command::Scrub(seconds) => {
                if !self.playing {
                    self.platter.turn(seconds);
                }
            }
            Command::Scratch(seconds) => {
                self.held = true;
                self.platter.turn(seconds);
                self.key.reset();
            }
            Command::ScratchRelease => {
                // A silent seek never changes `playing`, so the deck goes
                // back to what it was doing before the platter was held.
                // On a paused deck the last of the turn still plays out, so
                // the record ends where the hand left it.
                if self.playing {
                    self.platter = Platter::default();
                }
                self.held = false;
                self.searching = false;
                self.jog = 0.0;
            }
            Command::Search => {
                self.searching = true;
                self.held = true;
                self.platter = Platter::default();
                self.jog = 0.0;
                self.key.reset();
            }
            Command::Scan(rate) => self.scan(rate),
            Command::SetEq(band, gain) => self.set_eq(band, gain),
            Command::SetFilter(position) => self.set_filter(position),
            Command::SetColorFx(color) => self.tone.set_color(color),
            Command::SetColorFxOn(on) => self.tone.set_color_on(on),
            Command::SetNoiseLevel(level) => self.tone.set_noise_level(level),
            // The engine answers these itself. They are listed, so a new
            // command does not compile until it has a place.
            Command::Sync
            | Command::JumpCue(_)
            | Command::ReturnToCue
            | Command::SetGrid(_)
            | Command::FollowTempos
            | Command::SetQuantize(_)
            | Command::SetMaster
            | Command::ArmStartOnNextCue
            | Command::ClearStartOnNextCue
            | Command::QueueAtEnd
            | Command::ClearQueue
            | Command::FadeOut(_)
            | Command::SetCrossfader(_)
            | Command::SetCrossfaderOn(_)
            | Command::SetMasterCue(_)
            | Command::SetHeadphoneCue(_)
            | Command::SetCueMix(_)
            | Command::SetFx(_)
            | Command::SetFxDepth(_)
            | Command::SetFxFeedback(_)
            | Command::StepFxBeats(_)
            | Command::SetFxTarget(_)
            | Command::SetGain(_)
            | Command::SetTrim(_)
            | Command::SetAutoGainOn(_) => {}
            Command::SetCueSnap(seconds) => {
                self.cue_snap = if seconds.is_finite() { seconds.max(0.0) } else { 0.0 };
            }
        }
    }

    /// Isolator gain for `band`. `0` kills the band and `1` is unity. Above 1
    /// boosts. A value that is not a number is ignored. Negative values stop at 0.
    /// All three bands at 1 leave the audio untouched. The splits are
    /// [`crate::crossover::LOW_HZ`] and [`crate::crossover::HIGH_HZ`].
    pub fn set_eq(&mut self, band: EqBand, gain: f32) {
        self.tone.set_eq(band, gain);
    }

    /// Isolator gain for `band`. `1` until a command changes it.
    pub fn eq(&self, band: EqBand) -> f32 {
        self.tone.eq(band)
    }

    /// Filter position. `0` is a closed low-pass, `0.5` is bypass, `1` is a
    /// closed high-pass. The cutoff moves with the position. A value that is
    /// not a number is ignored. Values outside 0 to 1 stop at the ends.
    pub fn set_filter(&mut self, position: f32) {
        self.tone.set_filter(position);
    }

    /// Give this deck its own noise. Each deck of a mix needs another number.
    pub(crate) fn seed_noise(&mut self, deck: u32) {
        self.tone.seed_noise(deck);
    }

    /// Bring the gain of the track to `gain` over `frames`. While nothing plays
    /// it is there at once.
    pub(crate) fn aim_track_gain(&mut self, gain: f32, frames: u32) {
        self.track_gain.aim(gain, frames);
    }

    /// The gain of a track that was just loaded.
    pub(crate) fn set_track_gain(&mut self, gain: f32) {
        self.track_gain = GainGlide::at(gain);
    }

    /// Filter position. `0.5` until a command changes it.
    pub fn filter(&self) -> f32 {
        self.tone.filter()
    }

    /// Start moving at the fader tempo. Does nothing until a file is loaded.
    pub fn play(&mut self) {
        self.playing = self.audio.is_some();
    }

    /// Stop moving. A quantized jump or cue set that was waiting is dropped.
    pub fn pause(&mut self) {
        self.playing = false;
        self.scheduled = None;
        self.leaving = None;
    }

    /// Fade to silence over `frames` output frames, and pause there.
    pub(crate) fn fade_out(&mut self, frames: u32) {
        if self.playing && self.leaving.is_none() {
            let mut leaving = GainGlide::at(1.0);
            leaving.aim(0.0, frames);
            self.leaving = Some(leaving);
        }
    }

    /// Whether the auto loops of the pads turn on. The pads keep them either
    /// way, and another track has them on again.
    pub fn set_auto_loops(&mut self, on: bool) {
        self.auto_loops = on;
    }

    pub fn is_playing(&self) -> bool {
        self.playing
    }

    /// Set the fader: source seconds per output second, `1.0` as recorded.
    /// Negative values stop at 0, and a value that is not a number is 0.
    /// Ends a glide.
    pub fn set_tempo(&mut self, tempo: f64) {
        self.glide = None;
        self.tempo = if tempo.is_finite() {
            tempo.max(0.0)
        } else {
            0.0
        };
    }

    /// A tempo that did not come from the fader: sync, or a glide.
    pub(crate) fn move_tempo(&mut self, tempo: f64) {
        let before = self.tempo;
        self.set_tempo(tempo);
        if self.tempo != before {
            self.tempo_moves = self.tempo_moves.wrapping_add(1);
        }
    }

    /// Play `factor` times as fast, because the tempo of a track changes. A
    /// glide on its way goes on to the same BPM.
    pub(crate) fn scale_tempo(&mut self, factor: f64) {
        if !factor.is_finite() || factor <= 0.0 {
            return;
        }
        let glide = self.glide.map(|glide| Glide {
            from: glide.from * factor,
            to: glide.to * factor,
            ..glide
        });
        self.move_tempo(self.tempo * factor);
        self.glide = glide;
    }

    /// How often the tempo moved without the fader. A change of this number
    /// means the fader no longer points at the tempo.
    pub fn tempo_moves(&self) -> u64 {
        self.tempo_moves
    }

    /// True while the tempo is on its way to another.
    pub fn is_gliding(&self) -> bool {
        self.glide.is_some()
    }

    fn glide_tempo(&mut self, to: f64, beats: f64) {
        if !to.is_finite() || to < 0.0 {
            return;
        }
        // Without a grid a beat is half a second, 120 BPM.
        let beat = self.grid.map_or(0.5, |grid| 60.0 / grid.bpm);
        let length = beats * beat;
        if !self.playing || !length.is_finite() || length <= 0.0 {
            self.move_tempo(to);
            return;
        }
        self.glide = Some(Glide {
            from: self.tempo,
            to,
            length,
            done: 0.0,
        });
    }

    fn run_glide(&mut self, frames: usize, output_rate: u32) {
        let Some(mut glide) = self.glide else {
            return;
        };
        if !self.playing {
            return;
        }
        // A deck at a standstill covers no beats, so the output clock sets a
        // floor and the glide still arrives.
        glide.done += frames as f64 / f64::from(output_rate) * self.tempo.max(0.25);
        let along = (glide.done / glide.length).min(1.0);
        self.move_tempo(if along >= 1.0 {
            glide.to
        } else {
            glide.from + (glide.to - glide.from) * along
        });
        if along < 1.0 {
            self.glide = Some(glide);
        }
    }

    /// The fader alone, without sync bend, nudge, jog, or scratch.
    pub fn tempo(&self) -> f64 {
        self.tempo
    }

    /// Keep the recorded pitch when the tempo moves away from 1.
    pub fn set_key_lock(&mut self, enabled: bool) {
        if enabled != self.key_lock {
            self.key.reset();
        }
        self.key_lock = enabled;
    }

    pub fn key_lock(&self) -> bool {
        self.key_lock
    }

    pub(crate) fn set_rate_bend(&mut self, bend: f64) {
        self.rate_bend = if bend.is_finite() { bend.max(0.0) } else { 1.0 };
    }

    /// A hand is bending the pitch: a held nudge, or a jog still fading.
    pub fn is_nudging(&self) -> bool {
        self.nudge.is_some() || self.jog.abs() > 1e-4
    }

    /// The platter is touched, for a scratch or a silent seek.
    pub fn is_scratching(&self) -> bool {
        self.held
    }

    /// The platter moves the playhead and the fader does not: it is held, or
    /// the deck is paused and the wheel still has some way to go.
    fn on_platter(&self) -> bool {
        self.held || (!self.playing && self.platter.is_turning())
    }

    /// Tempo actually used to move the playhead. The platter replaces the
    /// fader while it is held, and on a paused deck while it turns. A jog tick
    /// on a playing deck adds to the fader and then fades.
    pub fn playback_tempo(&self) -> f64 {
        if self.on_platter() {
            return self.platter.rate;
        }
        let nudge = self.nudge.unwrap_or(0.0);
        let tempo = self.tempo * self.rate_bend * (1.0 + nudge);
        tempo + self.jog
    }

    /// Source frames advanced by one output frame.
    pub fn playback_step(&self, output_rate: u32) -> f64 {
        if output_rate == 0 {
            return 0.0;
        }
        let source_rate = self.sample_rate().unwrap_or(output_rate);
        self.playback_tempo() * source_rate as f64 / output_rate as f64
    }

    /// The playhead in source frames of the loaded file. Fractional.
    pub fn position_frames(&self) -> f64 {
        self.position
    }

    /// The loaded file's own rate, or nothing before a load.
    pub fn sample_rate(&self) -> Option<u32> {
        self.audio.as_ref().map(|audio| audio.sample_rate)
    }

    /// Replace the beat grid. A grid whose BPM is not positive, or whose
    /// origin is not a number, is refused and leaves the deck without one.
    pub fn set_grid(&mut self, grid: Option<BeatGrid>) {
        self.flexible = false;
        self.grid =
            grid.filter(|grid| grid.bpm.is_finite() && grid.bpm > 0.0 && grid.origin.is_finite());
    }

    /// Play on a grid whose tempo changes, or with nothing on the one from
    /// [`Self::set_grid`]. The map that was here comes back, so the caller can
    /// free it off the audio thread.
    pub fn set_tempos(&mut self, tempos: Option<Box<TempoMap>>) -> Option<Box<TempoMap>> {
        let previous = std::mem::replace(&mut self.tempos, tempos);
        self.flexible = false;
        self.use_tempos();
        previous
    }

    /// Back to the tempos the track came with, after a grid set by hand.
    pub(crate) fn use_tempos(&mut self) {
        if self.tempos.is_some() {
            self.flexible = true;
            self.stretch = usize::MAX;
            if let Some((stretch, line)) = self.next_stretch() {
                self.enter_stretch(stretch, line);
            }
        }
    }

    /// The tempo of the track changes along the way.
    pub fn is_flexible(&self) -> bool {
        self.flexible
    }

    /// The grid under the playhead: one tempo, and where its beats fall.
    pub fn grid(&self) -> Option<BeatGrid> {
        self.grid
    }

    fn tempos(&self) -> Option<&TempoMap> {
        self.tempos.as_deref().filter(|_| self.flexible)
    }

    /// The grid at `position`, which can be in a stretch with another tempo.
    pub(crate) fn grid_at(&self, position: f64) -> Option<BeatGrid> {
        match (self.tempos(), self.sample_rate()) {
            (Some(tempos), Some(rate)) => Some(tempos.line(tempos.index(position), rate)),
            _ => self.grid,
        }
    }

    /// The stretch the playhead is in now and its line, when the grid is
    /// still that of another one.
    pub(crate) fn next_stretch(&self) -> Option<(usize, BeatGrid)> {
        let tempos = self.tempos()?;
        let stretch = tempos.index(self.position);
        let rate = self.sample_rate()?;
        (stretch != self.stretch).then(|| (stretch, tempos.line(stretch, rate)))
    }

    pub(crate) fn enter_stretch(&mut self, stretch: usize, line: BeatGrid) {
        self.stretch = stretch;
        self.grid = Some(line);
    }

    /// Whether the playhead was moved since the last call.
    pub(crate) fn take_jump(&mut self) -> bool {
        std::mem::take(&mut self.jumped)
    }

    /// A hand is moving the playhead, so where it comes out is a jump.
    pub(crate) fn note_jump(&mut self) {
        self.jumped = true;
    }

    /// Output frames until the tempo of the track changes, at least 1 and at
    /// most `room`.
    pub(crate) fn frames_until_stretch(&self, room: usize, output_rate: u32) -> usize {
        let step = self.playback_step(output_rate);
        let Some(end) = self.tempos().and_then(|tempos| tempos.end(self.stretch)) else {
            return room;
        };
        if !self.playing || step <= 1e-12 || end <= self.position {
            return room;
        }
        (((end - self.position) / step).ceil() as usize).clamp(1, room)
    }

    /// The division boundary at or before `position`, and the next one.
    pub(crate) fn neighbours(&self, position: f64, division: Division) -> Option<(f64, f64)> {
        match self.tempos() {
            Some(tempos) => tempos.neighbours(position, division),
            None => self.grid?.neighbours(position, self.sample_rate()?, division),
        }
    }

    /// The next boundary is closer than the previous one.
    pub(crate) fn in_second_half(&self, position: f64, division: Division) -> bool {
        self.neighbours(position, division)
            .is_some_and(|(before, after)| position - before >= (after - before) * 0.5)
    }

    /// The source frame `beats` after `position`, or before it when negative.
    fn beats_from(&self, position: f64, beats: f64) -> Option<f64> {
        match self.tempos() {
            Some(tempos) => Some(tempos.frame_of(tempos.beat_at(position) + beats)),
            None => Some(position + beats * self.grid?.beat_frames(self.sample_rate()?)),
        }
    }

    /// How many beats there are from `start` to `end`.
    pub(crate) fn beats_between(&self, start: f64, end: f64) -> Option<f64> {
        match self.tempos() {
            Some(tempos) => Some(tempos.beat_at(end) - tempos.beat_at(start)),
            None => Some((end - start) / self.grid?.beat_frames(self.sample_rate()?)),
        }
    }

    /// Length of the active loop in beats, or nothing without one or a grid.
    pub fn loop_beats(&self) -> Option<f64> {
        let (start, end) = self.loop_region?;
        self.beats_between(start, end).filter(|beats| *beats > 0.0)
    }

    pub fn set_quantize(&mut self, quantize: Quantize) {
        self.quantize = quantize;
    }

    pub fn quantize(&self) -> Quantize {
        self.quantize
    }

    /// One tick of a silent platter seek. The playhead moves by the distance
    /// a speed of `rate` would cover before it faded, and the deck stays
    /// silent until the platter is released.
    fn scan(&mut self, rate: f64) {
        let rate = if rate.is_finite() { rate } else { 0.0 };
        let frames = rate * GESTURE_TAU * f64::from(self.sample_rate().unwrap_or(0));
        self.searching = true;
        self.held = true;
        self.jog = 0.0;
        self.seek_frames(self.position + frames);
    }

    /// A seek that lands outside the active loop clears it. The loop should
    /// not drag the playhead back after the user jumped past it.
    ///
    /// While the file length is still open, a seek past the published audio
    /// is allowed. Those frames are silence until the worker publishes them.
    pub fn seek_frames(&mut self, frames: f64) {
        let frame = if frames.is_finite() {
            frames.max(0.0)
        } else {
            0.0
        };
        self.position = match self.track_end() {
            Some(end) => frame.min(end.max(0.0)),
            None => frame,
        };
        if let Some((start, loop_end)) = self.loop_region {
            if self.position < start || self.position >= loop_end {
                self.loop_region = None;
            }
        }
        self.jumped = true;
        self.scheduled = None;
        self.join = None;
        // A jump lands where it says, also while the wheel is still settling.
        self.platter = Platter::default();
        self.key.jump();
        self.gap_gain = self
            .audio
            .as_ref()
            .map(|audio| audio.unread_gain(self.position))
            .unwrap_or(1.0);
    }

    /// Loop from `start` up to (not including) `end`, in source frames.
    /// Returns false and changes nothing when the range is empty or outside
    /// the track.
    pub fn set_loop(&mut self, start: f64, end: f64) -> bool {
        if !start.is_finite() || !end.is_finite() || end <= start || start < 0.0 {
            return false;
        }
        if self.track_end().is_some_and(|duration| end > duration) {
            return false;
        }
        let replaced = self.loop_region.replace((start, end));
        // A newly placed loop starts its own join from this out point.
        self.join = None;
        let len = end - start;
        if self.position >= end && self.position - end < len {
            // An out point that landed just behind the playhead: the playhead
            // goes round as a lap would, by the frames it overshot.
            self.position = start + (self.position - end);
            self.key.reset();
        } else if self.position >= end || self.position < start {
            self.position = start;
            self.key.jump();
        } else {
            self.rejoin(replaced.map_or(end, |(_, old)| old.min(end)));
        }
        true
    }

    /// The audio from `boundary` on is not what it was. When the stretcher
    /// has already used frames past it, it starts again from the playhead. A
    /// boundary still further ahead is left alone: the sound does not change.
    fn rejoin(&mut self, boundary: f64) {
        if self
            .key
            .reach()
            .is_some_and(|reach| self.position + reach >= boundary)
        {
            self.key.reset();
        }
    }

    /// Drop the loop. A roll in progress ends where it is, without the
    /// return seek, so no slip playhead is left running behind it.
    pub fn clear_loop(&mut self) {
        if let Some((_, end)) = self.loop_region {
            self.rejoin(end);
        }
        self.loop_region = None;
        self.join = None;
        self.loop_in = None;
        self.roll = None;
    }

    /// The active loop as inclusive start and exclusive end, in source frames.
    ///
    /// While a roll is held this is the temporary roll.
    pub fn loop_region(&self) -> Option<(f64, f64)> {
        self.loop_region
    }

    /// A loop in waiting for its loop out, in source frames.
    ///
    /// Once the loop is on this answers nothing: the in point is the loop's
    /// start from then on.
    pub fn pending_loop_in(&self) -> Option<f64> {
        if self.loop_region.is_some() {
            None
        } else {
            self.loop_in
        }
    }

    /// The loop to write back when playback stops.
    ///
    /// A roll is a hold, so this is the loop that was on before the press.
    /// [`Self::loop_region`] during that hold is the temporary roll. A roll
    /// that started clear answers nothing.
    pub fn stored_loop(&self) -> Option<(f64, f64)> {
        match self.roll {
            Some(roll) => roll.previous,
            None => self.loop_region,
        }
    }

    /// True while a loop roll is held.
    pub fn is_rolling(&self) -> bool {
        self.roll.is_some()
    }

    /// Where the track would be without the roll in progress, in source frames.
    pub fn slip_position(&self) -> Option<f64> {
        self.roll.map(|roll| roll.slip)
    }

    /// The stored source frame for `slot`. A hot cue past the eighth pad, or a
    /// memory cue past [`MEMORY_CUES`], is empty.
    pub fn cue(&self, slot: CueSlot) -> Option<f64> {
        match slot {
            CueSlot::Main => self.main_cue,
            CueSlot::Hot(index) => self.pad(index).map(|pad| pad.frame),
            CueSlot::Memory(index) => self.memory_cues.get(index as usize).copied().flatten(),
        }
    }

    /// What pad `index` holds. A pad past the eighth is empty.
    pub fn pad(&self, index: u8) -> Option<Pad> {
        self.pads.get(index as usize).copied().flatten()
    }

    /// Put `pad` on pad `index`, exact. An out point that does not come after
    /// the in point is left out, and what remains is a plain cue.
    pub fn set_pad(&mut self, index: u8, pad: Pad) {
        if !pad.frame.is_finite() || pad.frame < 0.0 {
            return;
        }
        if let Some(slot) = self.pads.get_mut(index as usize) {
            let end = pad.end.filter(|end| end.is_finite() && *end > pad.frame);
            *slot = Some(Pad {
                end,
                auto: pad.auto && end.is_some(),
                ..pad
            });
        }
    }

    /// Put a mark exactly where the caller says. See [`Command::PlaceCue`].
    fn place_cue(&mut self, slot: CueSlot, start: f64, end: Option<f64>, auto: bool) {
        let inside = |frame: f64| self.track_end().is_none_or(|last| frame <= last);
        if !start.is_finite() || start < 0.0 || !inside(start) {
            return;
        }
        let (CueSlot::Hot(index), Some(end)) = (slot, end) else {
            self.store_cue(slot, start);
            return;
        };
        if !end.is_finite() || end <= start || !inside(end) || index as usize >= HOT_CUES {
            return;
        }
        let held = self.pad(index).and_then(|pad| pad.region());
        let sounding = self.roll.is_none() && held.is_some() && self.loop_region == held;
        let pad = Pad {
            auto,
            ..Pad::hot_loop(start, end)
        };
        self.set_pad(index, pad);
        if let (true, Some((from, to))) = (sounding && held != Some((start, end)), held) {
            if from == start {
                self.resize_loop((end - start) / (to - from));
                // Dividing and multiplying can miss by a rounding error. The
                // two have to stay equal for the next edit to find the loop.
                if let (Some((_, out)), Some(pad)) = (self.loop_region, &mut self.pads[index as usize]) {
                    pad.end = Some(out);
                }
            }
        }
    }

    /// Turn on an auto loop whose in point the playhead just passed, coming
    /// from `before`. The playhead is already inside and does not move.
    fn catch_auto_loop(&mut self, before: f64) {
        if !self.auto_loops || self.loop_region.is_some() || !self.playing || self.held {
            return;
        }
        let mut caught: Option<(f64, f64)> = None;
        for pad in self.pads.iter().flatten().filter(|pad| pad.auto) {
            let Some((start, end)) = pad.region() else {
                continue;
            };
            let passed = before <= start && start < self.position;
            let fits = self.track_end().is_none_or(|last| end <= last);
            if passed && fits && caught.is_none_or(|(earlier, _)| start < earlier) {
                caught = Some((start, end));
            }
        }
        let Some((start, end)) = caught else {
            return;
        };
        self.loop_region = Some((start, end));
        // The head of a lap blends in the audio past the out point. This is
        // not a lap: the deck plays into the loop, so the blend comes from
        // the in point itself and the audio runs on unchanged.
        let rate = f64::from(self.sample_rate().unwrap_or(0));
        self.join = Some(Join {
            end: start,
            fade: (LOOP_FADE_SECONDS * rate).min((end - start) / 2.0),
        });
        self.rejoin(end);
    }

    /// The earliest stored cue strictly after `position`.
    ///
    /// Main, hot, and memory cues all count. Nothing ahead stays empty; the
    /// search does not wrap.
    pub fn next_cue_after(&self, position: f64) -> Option<f64> {
        let mut best = None;
        for cue in self
            .main_cue
            .into_iter()
            .chain(self.pads.into_iter().flatten().map(|pad| pad.frame))
            .chain(self.memory_cues.into_iter().flatten())
        {
            if cue > position + 1e-6 {
                best = Some(best.map_or(cue, |current: f64| current.min(cue)));
            }
        }
        best
    }

    /// Length of the loaded file in source frames.
    ///
    /// 0 before a load, and while a worker is still decoding a file whose
    /// container did not state a length. That 0 is not the end of the track.
    pub fn duration_frames(&self) -> f64 {
        self.audio
            .as_ref()
            .map(Audio::duration_frames)
            .unwrap_or(0.0)
    }

    /// Frame where playback stops, when the length is known.
    fn track_end(&self) -> Option<f64> {
        self.audio.as_ref().and_then(Audio::track_end)
    }

    /// The deck stands still at the end of its file. False while the length is
    /// not known yet.
    pub(crate) fn at_end(&self) -> bool {
        !self.playing && self.track_end().is_some_and(|end| self.position >= end)
    }

    /// Output frames until the file ends, at least 1 and at most `room`. `room`
    /// when the deck is not on its way there.
    pub(crate) fn frames_until_end(&self, room: usize, output_rate: u32) -> usize {
        let step = self.playback_step(output_rate);
        let Some(end) = self.track_end() else {
            return room;
        };
        if !self.playing || self.loop_region.is_some() || step <= 1e-12 {
            return room;
        }
        (((end - self.position) / step).ceil() as usize).clamp(1, room)
    }

    /// Fill `output` with the next chunk of stereo audio at `output_rate`.
    /// One frame is one `[left, right]` pair.
    pub fn process(&mut self, output: &mut [[f32; 2]], output_rate: u32) {
        if self.searching {
            output.fill([0.0, 0.0]);
            self.platter_gain = None;
            self.track_gain = GainGlide::at(self.track_gain.target);
            self.stretching = false;
            self.key.clear();
            if output_rate != 0 {
                self.tone.idle(output, output_rate);
            }
            return;
        }
        let playable = self.audio.as_ref().is_some_and(Audio::is_playable);
        if !playable {
            self.playing = false;
            self.platter = Platter::default();
        }
        if !self.on_platter() {
            self.platter = Platter::default();
        } else if output_rate != 0 && !output.is_empty() {
            self.platter.run(output.len() as f64 / f64::from(output_rate));
        }
        if !playable || !self.audible() || output_rate == 0 {
            output.fill([0.0, 0.0]);
            self.platter_gain = None;
            self.track_gain = GainGlide::at(self.track_gain.target);
            self.stretching = false;
            self.key.clear();
            self.decay_gestures(output.len(), output_rate);
            if output_rate != 0 {
                self.tone.idle(output, output_rate);
            }
            return;
        }

        let level = if self.on_platter() {
            self.platter.level()
        } else {
            1.0
        };
        let from = self
            .platter_gain
            .replace(level)
            .unwrap_or(if self.on_platter() { 0.0 } else { 1.0 });

        self.run_glide(output.len(), output_rate);
        let stretch = self.wants_stretch() && !self.stretch_would_end(output.len(), output_rate);
        if stretch {
            if self.near_unity() {
                self.at_unity += output.len() as f64 / f64::from(output_rate);
            } else {
                self.at_unity = 0.0;
            }
            self.process_stretched(output, output_rate);
        } else {
            self.process_plain(output, output_rate);
            // The stretcher's last sound fades into the plain file.
            self.key.reset();
            self.key.fade_tail(output);
        }
        self.stretching = stretch;
        if from != 1.0 || level != 1.0 {
            let step = (level - from) / output.len() as f32;
            for (index, frame) in output.iter_mut().enumerate() {
                *frame = scale(*frame, from + step * (index + 1) as f32);
            }
        }
        if self.track_gain.now != 1.0 || self.track_gain.target != 1.0 {
            for frame in output.iter_mut() {
                *frame = scale(*frame, self.track_gain.next());
            }
        }
        if let Some(mut leaving) = self.leaving {
            for frame in output.iter_mut() {
                *frame = scale(*frame, leaving.next());
            }
            self.leaving = Some(leaving);
            // Also when the file ended first.
            if leaving.left() == 0 || !self.playing {
                self.pause();
            }
        }
        self.decay_gestures(output.len(), output_rate);
        self.tone.apply(output, output_rate);
    }

    /// A pitch bend fades when the wheel stops sending messages.
    /// A held nudge button does not fade; the release command clears it.
    fn decay_gestures(&mut self, frames: usize, output_rate: u32) {
        if frames == 0 || output_rate == 0 {
            return;
        }
        let dt = frames as f64 / output_rate as f64;
        let keep = (-dt / GESTURE_TAU).exp();
        self.jog *= keep;
        if self.jog.abs() < 1e-4 {
            self.jog = 0.0;
        }
    }

    fn wants_stretch(&self) -> bool {
        if !self.key_lock || self.on_platter() {
            return false;
        }
        if self.near_unity() {
            return self.stretching && self.at_unity < UNITY_LINGER;
        }
        (STRETCH_MIN..=STRETCH_MAX).contains(&self.playback_tempo())
    }

    fn near_unity(&self) -> bool {
        (self.playback_tempo() - 1.0).abs() <= UNITY
    }

    fn stretch_would_end(&self, frames: usize, output_rate: u32) -> bool {
        if self.loop_region.is_some() {
            return false;
        }
        let need = frames as f64 * self.playback_step(output_rate);
        self.track_end()
            .is_some_and(|end| self.position + need >= end)
    }

    fn audible(&self) -> bool {
        self.playing || self.on_platter()
    }

    fn process_plain(&mut self, output: &mut [[f32; 2]], output_rate: u32) {
        let step = self.playback_step(output_rate);
        for frame in output.iter_mut() {
            // A touched platter moves even while the deck is paused. Play is
            // the fader path.
            if !self.audible() {
                *frame = [0.0, 0.0];
                continue;
            }
            self.fire_if_due();
            if !self.audible() {
                *frame = [0.0, 0.0];
                continue;
            }
            let position = self.position;
            let join = self.join;
            let region = self.loop_region;
            let Some(sample) = self.audio.as_ref().map(|audio| {
                read(position, region, join, audio.sample_rate, |at| {
                    read_between(audio, &self.sinc, at)
                })
            }) else {
                *frame = [0.0, 0.0];
                continue;
            };
            *frame = self.fade_gap(sample, position);
            self.advance(step);
        }
    }

    fn process_stretched(&mut self, output: &mut [[f32; 2]], output_rate: u32) {
        let mut offset = 0;
        while offset < output.len() && self.playing {
            let room = (output.len() - offset).min(256);
            let take = self.frames_until_scheduled(room, output_rate);
            if take == 0 {
                self.fire_if_due();
                continue;
            }
            self.stretch_chunk(&mut output[offset..offset + take], output_rate);
            offset += take;
            self.fire_if_due();
        }
        if offset < output.len() {
            output[offset..].fill([0.0, 0.0]);
        }
    }

    fn frames_until_scheduled(&self, room: usize, output_rate: u32) -> usize {
        let Some(scheduled) = self.scheduled else {
            return room;
        };
        let step = self.playback_step(output_rate);
        if step <= 1e-12 {
            return room;
        }
        let dist = scheduled.at - self.position;
        if dist <= 0.0 {
            return 0;
        }
        let frames = (dist / step).ceil() as usize;
        frames.clamp(1, room)
    }

    fn stretch_chunk(&mut self, output: &mut [[f32; 2]], output_rate: u32) {
        let step = self.playback_step(output_rate);
        let loop_region = self.loop_region;
        let join = self.join;
        let start = self.position;
        let Deck {
            audio: Some(audio),
            key,
            gap_gain,
            ..
        } = self
        else {
            output.fill([0.0, 0.0]);
            return;
        };
        let published = |position: f64| audio.unread_gain(position) > 0.0;
        if *gap_gain <= 0.0 && published(start) {
            // What it holds was made up to cover the gap.
            key.clear();
        }
        let base = f64::from(audio.sample_rate) / f64::from(output_rate);
        let end = key.render(output, start, step, base, |at| {
            read(at, loop_region, join, audio.sample_rate, |at| {
                audio.frame_near(at)
            })
        });
        for (index, frame) in output.iter_mut().enumerate() {
            let there = published(start + step * index as f64);
            if *gap_gain < 1.0 || !there {
                let change = 1.0 / GAP_FADE_FRAMES as f32;
                let target = if there { 1.0 } else { 0.0 };
                *gap_gain += (target - *gap_gain).clamp(-change, change);
                *frame = scale(*frame, *gap_gain);
            }
        }
        let advance = end - start;
        self.position = end;
        if let Some(roll) = &mut self.roll {
            roll.slip += advance;
        }
        self.catch_auto_loop(start);
        self.wrap_or_stop();
    }

    /// `sample` already includes the positional fade into a missing frame.
    /// Follow that edge down at once. After a miss, a rising edge ramps, so
    /// the return is not a step. The result is the raw frame times the
    /// envelope: the positional fade is not applied twice.
    fn fade_gap(&mut self, sample: [f32; 2], position: f64) -> [f32; 2] {
        let target = self
            .audio
            .as_ref()
            .map(|audio| audio.unread_gain(position))
            .unwrap_or(1.0);
        if target > self.gap_gain {
            let step = 1.0 / GAP_FADE_FRAMES as f32;
            self.gap_gain = (self.gap_gain + step).min(target);
            scale(sample, self.gap_gain / target)
        } else {
            self.gap_gain = target;
            sample
        }
    }

    fn advance(&mut self, step: f64) {
        let before = self.position;
        self.position += step;
        if let Some(roll) = &mut self.roll {
            roll.slip += step;
        }
        self.catch_auto_loop(before);
        self.wrap_or_stop();
    }

    fn fire_if_due(&mut self) {
        let Some(scheduled) = self.scheduled else {
            return;
        };
        if self.position + 1e-6 < scheduled.at {
            return;
        }
        self.scheduled = None;
        self.run(scheduled.action);
    }

    fn run(&mut self, action: ScheduledAction) {
        match action {
            ScheduledAction::Jump(target) => self.seek_frames(target),
            ScheduledAction::JumpThenPause(target) => {
                self.seek_frames(target);
                self.pause();
            }
            ScheduledAction::StoreCue(slot) => {
                let at = match slot {
                    CueSlot::Main | CueSlot::Hot(_) => self.onto_beat(self.position),
                    CueSlot::Memory(_) => self.position,
                };
                self.store_cue(slot, at);
            }
            ScheduledAction::BeatJump(beats) => self.jump_beats_now(beats),
            ScheduledAction::HotLoop(start, end, landing) => {
                // A seek outside the old loop drops it, so the new one is
                // set after the playhead is already inside it.
                self.seek_frames(landing);
                let _ = self.set_loop(start, end);
            }
        }
    }

    /// Frames a gesture pressed now waits for its boundary. 0 when it does not.
    pub(crate) fn wait_frames(&self, snap: bool) -> f64 {
        if !self.should_wait(snap) {
            return 0.0;
        }
        self.next_boundary().map_or(0.0, |at| at - self.position)
    }

    /// Run `action` now, or at the next division boundary when `snap` is on
    /// and the press is in the second half of the division.
    fn run_quantized(&mut self, snap: bool, action: ScheduledAction) {
        if self.should_wait(snap) {
            if let Some(at) = self.next_boundary() {
                self.scheduled = Some(Scheduled { at, action });
                return;
            }
        }
        self.run(action);
    }

    fn wrap_or_stop(&mut self) {
        if let Some((start, end)) = self.loop_region {
            let len = end - start;
            let mut wrapped = false;
            if len > 0.0 && self.position >= end {
                let past = self.position - end;
                self.position = start + past.rem_euclid(len);
                wrapped = true;
            } else if len > 0.0 && self.position < start {
                let before = start - self.position;
                self.position = end - before.rem_euclid(len);
                wrapped = true;
            }
            if wrapped {
                // The new lap blends from the out point it just left.
                self.join = None;
            } else {
                self.retire_join();
            }
            return;
        }
        self.join = None;
        if self.position < 0.0 {
            self.position = 0.0;
        }
        let Some(end) = self.track_end() else {
            return;
        };
        if self.position >= end {
            self.position = end;
            self.playing = false;
        }
    }

    fn set_cue(&mut self, slot: CueSlot) {
        // A pad set while a loop is on keeps that loop. The loop is already
        // placed, so there is no division to wait for.
        if let (CueSlot::Hot(index), Some((start, end)), None) = (slot, self.loop_region, self.roll) {
            self.set_pad(index, Pad::hot_loop(start, end));
            return;
        }
        self.run_quantized(self.quantize.cue_set, ScheduledAction::StoreCue(slot));
    }

    /// Put a cue at an exact source frame. Quantize does not move it.
    /// This is how a stored catalogue cue comes back onto the deck.
    pub fn restore_cue(&mut self, slot: CueSlot, position: f64) {
        if position.is_finite() && position >= 0.0 {
            self.store_cue(slot, position);
        }
    }

    /// The beat within the cue snap of `position`, or `position` itself.
    fn onto_beat(&self, position: f64) -> f64 {
        let (Some(grid), Some(rate)) = (self.grid, self.sample_rate()) else {
            return position;
        };
        let reach = self.cue_snap * f64::from(rate);
        let beat = match self.tempos() {
            Some(tempos) => tempos.beat_within(position, reach),
            None => grid.beat_within(position, rate, reach),
        };
        match (beat, self.track_end()) {
            (Some(beat), Some(end)) if beat > end => position,
            (Some(beat), _) => beat,
            (None, _) => position,
        }
    }

    fn store_cue(&mut self, slot: CueSlot, position: f64) {
        match slot {
            CueSlot::Main => self.main_cue = Some(position),
            CueSlot::Hot(index) => self.set_pad(index, Pad::cue(position)),
            CueSlot::Memory(index) => {
                if let Some(slot) = self.memory_cues.get_mut(index as usize) {
                    *slot = Some(position);
                }
            }
        }
    }

    /// Empty `slot`, whatever it holds.
    pub fn clear_cue(&mut self, slot: CueSlot) {
        // A late press may still be waiting to store a cue here.
        if self
            .scheduled
            .is_some_and(|waiting| matches!(waiting.action, ScheduledAction::StoreCue(at) if at == slot))
        {
            self.scheduled = None;
        }
        match slot {
            CueSlot::Main => self.main_cue = None,
            CueSlot::Hot(index) => {
                if let Some(slot) = self.pads.get_mut(index as usize) {
                    *slot = None;
                }
            }
            CueSlot::Memory(index) => {
                if let Some(slot) = self.memory_cues.get_mut(index as usize) {
                    *slot = None;
                }
            }
        }
    }

    /// Land on `landing` for the cue in `slot`. The landing is the cue
    /// itself, or the cue slid onto the master's phase. A pad that holds a
    /// loop turns that loop on as well, and a landing outside it is wrapped
    /// in by whole laps, so the phase stays.
    pub(crate) fn call_cue(&mut self, slot: CueSlot, landing: f64) {
        let snap = self.quantize.cue_jump;
        let region = match slot {
            CueSlot::Hot(index) => self.pad(index).and_then(|pad| pad.region()),
            _ => None,
        };
        let action = match region {
            Some((start, end)) => {
                let inside = start + (landing - start).rem_euclid(end - start);
                let landing = if inside.is_finite() { inside } else { start };
                ScheduledAction::HotLoop(start, end, landing)
            }
            None => ScheduledAction::Jump(landing),
        };
        self.run_quantized(snap, action);
    }

    /// True while CUE is held on the main cue and the deck plays from it.
    pub fn is_previewing_cue(&self) -> bool {
        self.cue_preview
    }

    /// True when the playhead is on the main cue, within half a source frame.
    pub fn at_main_cue(&self) -> bool {
        self.main_cue
            .is_some_and(|cue| (self.position - cue).abs() < 0.5)
    }

    /// The CUE button going down on a paused deck, CDJ style. On a playing one
    /// the engine makes it a [`Command::ReturnToCue`].
    fn cue_press(&mut self) {
        if self.playing {
            return;
        }
        if self.at_main_cue() {
            self.play();
            self.cue_preview = self.playing;
            return;
        }
        self.set_cue(CueSlot::Main);
        // A snapped cue moves the paused playhead onto it, so the next press
        // is on the cue and holds instead of setting it again.
        if let Some(cue) = self.main_cue {
            if !self.playing && cue != self.position {
                self.seek_frames(cue);
            }
        }
    }

    /// The CUE button coming up. Only a preview hold has anything to undo.
    fn cue_release(&mut self) {
        if !self.cue_preview {
            return;
        }
        self.cue_preview = false;
        let Some(cue) = self.main_cue else {
            self.pause();
            return;
        };
        self.drop_roll();
        self.seek_frames(cue);
        self.pause();
    }

    /// The cue button while the deck is playing. The landing is the main cue,
    /// and the deck is paused once it is there. A late press still waits.
    pub(crate) fn return_to_cue(&mut self) {
        if let Some(target) = self.main_cue {
            self.run_quantized(self.quantize.cue_jump, ScheduledAction::JumpThenPause(target));
        }
    }

    fn beat_jump(&mut self, beats: f64) {
        self.run_quantized(self.quantize.beat_jump, ScheduledAction::BeatJump(beats));
    }

    fn jump_beats_now(&mut self, beats: f64) {
        if !beats.is_finite() {
            return;
        }
        if let Some(target) = self.beats_from(self.position, beats) {
            self.seek_frames(target);
        }
    }

    /// Loop in and loop out take the beat within the cue snap of the
    /// playhead, or the playhead itself. Neither moves the playhead.
    fn loop_in(&mut self) {
        self.loop_in = Some(self.loop_point(self.quantize.loops));
    }

    fn loop_out(&mut self) {
        let Some(start) = self.loop_in else {
            return;
        };
        let end = self.loop_point(self.quantize.loops);
        let _ = self.set_loop(start, end);
    }

    fn loop_point(&self, snap: bool) -> f64 {
        if snap {
            self.onto_beat(self.position)
        } else {
            self.position
        }
    }

    fn loop_roll(&mut self, beats: f64) {
        let Some((start, end)) = self.beats_region(beats) else {
            return;
        };
        let (previous, position) = (self.loop_region, self.position);
        // A roll that does not fit in the track is no roll, so its release
        // has nothing to undo.
        if !self.set_loop(start, end) {
            return;
        }
        // A second roll pad while one is held changes the size. The loop to
        // restore and the unheard playhead still belong to the first press.
        self.roll.get_or_insert(Roll {
            previous,
            slip: position,
        });
    }

    /// End a held roll for a seek that comes next. The loop from before the
    /// roll is back, and the seek drops it when it lands outside. The release
    /// that follows has nothing left to undo.
    fn drop_roll(&mut self) {
        if let Some(roll) = self.roll.take() {
            self.loop_region = roll.previous;
            self.loop_in = None;
        }
    }

    /// A beat loop stays up after the command. A roll that was held is dropped
    /// here, without the return seek, so its release cannot jump back out.
    fn beat_loop(&mut self, beats: f64) {
        let Some((start, end)) = self.beats_region(beats) else {
            return;
        };
        if self.set_loop(start, end) {
            self.roll = None;
        }
    }

    /// Move the out point. The in point stays. A deck with no loop, and a
    /// result past the end of the file, are left as they are.
    ///
    /// The first few milliseconds of a lap blend the out point into the loop
    /// head. That blend is what the speakers are playing, so a resize during
    /// it keeps the old out point until the playhead leaves the fade. The
    /// loop's own out point is what the next lap blends from. A second resize
    /// in the same fade keeps the original out point.
    ///
    /// A playhead already past the new out point wraps in, as a lap does.
    fn resize_loop(&mut self, factor: f64) {
        let Some((start, end)) = self.loop_region else {
            return;
        };
        let new_len = (end - start) * factor;
        if !new_len.is_finite() || new_len <= 0.0 {
            return;
        }
        let new_end = start + new_len;
        if !new_end.is_finite() || self.track_end().is_some_and(|duration| new_end > duration) {
            return;
        }
        if self.join.is_none() {
            if let Some(fade) = self.playhead_join_fade(start, end) {
                self.join = Some(Join { end, fade });
            }
        }
        let nearer = new_end.min(end);
        self.rejoin(nearer);
        self.loop_region = Some((start, new_end));
        let inside = self.position >= start && self.position < new_end;
        if !inside {
            self.join = None;
            self.wrap_or_stop();
            self.key.reset();
        }
    }

    /// Fade length, when the playhead is inside this loop's join crossfade.
    fn playhead_join_fade(&self, start: f64, end: f64) -> Option<f64> {
        let rate = self.sample_rate()?;
        let len = end - start;
        if len <= 0.0 || self.position < start || self.position >= end {
            return None;
        }
        let fade = (LOOP_FADE_SECONDS * rate as f64).min(len / 2.0);
        if fade > 0.0 && self.position - start < fade {
            Some(fade)
        } else {
            None
        }
    }

    /// Drop a remembered join once the playhead has left its fade.
    fn retire_join(&mut self) {
        let Some(join) = self.join else {
            return;
        };
        let Some((start, _)) = self.loop_region else {
            self.join = None;
            return;
        };
        if self.position < start || self.position >= start + join.fade {
            self.join = None;
        }
    }

    /// Inclusive start and exclusive end for a loop of `beats`. With loop-in
    /// quantize on, it starts on the division at or before the playhead, so
    /// the playhead is already inside and does not move. Nothing when the
    /// length is not a positive number, or the deck has no grid or no file.
    fn beats_region(&self, beats: f64) -> Option<(f64, f64)> {
        if !beats.is_finite() || beats <= 0.0 {
            return None;
        }
        let start = if self.quantize.loops {
            self.neighbours(self.position + 1e-6, self.quantize.division)
                .map_or(self.position, |(prev, _)| prev.max(0.0))
        } else {
            self.position
        };
        Some((start, self.beats_from(start, beats)?))
    }

    fn loop_roll_release(&mut self) {
        let Some(roll) = self.roll.take() else {
            return;
        };
        if let Some((_, end)) = self.loop_region {
            self.rejoin(end);
        }
        self.loop_region = None;
        self.join = None;
        self.loop_in = None;
        if let Some((start, end)) = roll.previous {
            let _ = self.set_loop(start, end);
        }
        self.seek_frames(roll.slip);
    }

    fn should_wait(&self, enabled: bool) -> bool {
        enabled && self.playing && self.in_second_half(self.position, self.quantize.division)
    }

    fn next_boundary(&self) -> Option<f64> {
        self.neighbours(self.position, self.quantize.division)
            .map(|(_, next)| next)
    }
}

impl Default for Deck {
    fn default() -> Self {
        Self::new()
    }
}

/// Read one stereo frame at `position` with `sample`. Inside a loop, the first few
/// milliseconds of each lap blend in the audio that sits just past the out
/// point, so the join is a crossfade instead of a splice.
///
/// `join` is an out point a resize moved away from while this lap's blend was
/// already playing. Positions still inside that fade keep using it. Anywhere
/// else, including the next lap, uses the loop's own out point.
fn read(
    position: f64,
    loop_region: Option<(f64, f64)>,
    join: Option<Join>,
    sample_rate: u32,
    sample: impl Fn(f64) -> [f32; 2],
) -> [f32; 2] {
    let Some((start, end)) = loop_region else {
        return sample(position);
    };
    let len = end - start;
    if len <= 0.0 {
        return sample(position);
    }
    if let Some(join) = join {
        if position >= start && position - start < join.fade {
            let rel = position - start;
            let t = (rel / join.fade) as f32;
            return lerp(sample(join.end + rel), sample(start + rel), t);
        }
    }
    let mut rel = position - start;
    if !(0.0..len).contains(&rel) {
        rel = rel.rem_euclid(len);
    }
    let fade = (LOOP_FADE_SECONDS * f64::from(sample_rate)).min(len / 2.0);
    let head = sample(start + rel);
    if fade > 0.0 && rel < fade {
        // t = 0 on the sample after the wrap, so that sample equals the audio
        // at the out point. t = 1 hands over to the loop head.
        let t = (rel / fade) as f32;
        lerp(sample(end + rel), head, t)
    } else {
        head
    }
}

/// The frame at `position`, or the curve through the frames around it.
fn read_between(audio: &Audio, sinc: &Sinc, position: f64) -> [f32; 2] {
    // Scale by the distance to the published edge, so the last published
    // frames decay instead of stepping. A finished file stays at unity.
    let gain = audio.unread_gain(position);
    if gain == 0.0 {
        return [0.0, 0.0];
    }
    let whole = position.floor();
    if position == whole {
        return scale(audio.frame_at(position.max(0.0) as u64), gain);
    }
    let first = whole - (HALF as f64 - 1.0);
    let around = std::array::from_fn(|index| audio.frame_near(first + index as f64));
    scale(sinc.blend(&around, position - whole), gain)
}

fn scale(frame: [f32; 2], gain: f32) -> [f32; 2] {
    [frame[0] * gain, frame[1] * gain]
}

fn lerp(a: [f32; 2], b: [f32; 2], t: f32) -> [f32; 2] {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::Audio;
    use dj_protocol::{CueSlot, MEMORY_CUES};

    #[test]
    fn a_restored_cue_keeps_the_exact_frame() {
        let mut deck = Deck::new();
        deck.load(Audio::from_frames(48_000, vec![[0.0, 0.0]; 100]));
        deck.restore_cue(CueSlot::Main, 12.25);
        deck.restore_cue(CueSlot::Hot(3), 40.0);
        deck.restore_cue(CueSlot::Hot(3), f64::NAN);
        deck.restore_cue(CueSlot::Memory(1), 7.5);
        deck.restore_cue(CueSlot::Memory(1), f64::NAN);
        deck.restore_cue(CueSlot::Memory(MEMORY_CUES as u8), 9.0);
        assert_eq!(deck.cue(CueSlot::Main), Some(12.25));
        assert_eq!(deck.cue(CueSlot::Hot(3)), Some(40.0));
        assert_eq!(deck.cue(CueSlot::Memory(1)), Some(7.5));
        assert_eq!(deck.cue(CueSlot::Memory(0)), None);
        assert_eq!(deck.position_frames(), 0.0);
    }
}
