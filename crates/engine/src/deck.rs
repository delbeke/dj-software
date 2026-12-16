//! One deck. Playback position, tempo, pitch, loops, and cues live here.
//! The mixer and the sync leader live on [`crate::Engine`], because they need
//! every deck at once.

use crate::audio::{Audio, LoadTicket, GAP_FADE_FRAMES};
use crate::command::{Command, CueSlot, EqBand, MEMORY_CUES};
use crate::eq::Tone;
use crate::grid::{BeatGrid, Quantize};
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

/// A tempo this close to 1 is played by the linear reader, which is exact.
const UNITY: f64 = 0.001;
/// Seconds the stretcher keeps playing at unity before the linear reader
/// takes over, so sync bending across 1 does not swap the two back and forth.
const UNITY_LINGER: f64 = 1.0;

/// Scratch and jog speeds fall off with this time constant, in seconds.
/// A fast platter seek moves by the distance one such fade would cover,
/// so one tick is that far and the playhead then stays put.
const GESTURE_TAU: f64 = 0.05;

const HOT_CUES: usize = 8;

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
    /// Phase error, in beats, that sync leaves alone. A grid edit sets it, so
    /// the beat that is heard does not move when the lines do.
    sync_offset: f64,
    /// Extra multiplier from sync. Not the fader, and cleared when sync is off.
    rate_bend: f64,
    /// Set while a nudge button is held. Sync does not fight it.
    nudge: Option<f64>,
    /// Jog-wheel offset added to the tempo. Fades on its own.
    jog: f64,
    /// Platter scratch. Replaces the fader while the hand is down.
    scratch: Option<f64>,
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
    /// a ramp. The linear reader fades ahead of the edge. The stretcher
    /// fades after it, over sound it makes from the frames before the edge.
    gap_gain: f32,
    /// Inclusive start, exclusive end, in source frames.
    loop_region: Option<(f64, f64)>,
    /// Set while a resize has moved the out point and the playhead is still
    /// inside the join that was blending from the old one.
    join: Option<Join>,
    loop_in: Option<f64>,
    rolling: bool,
    roll_previous: Option<Option<(f64, f64)>>,
    /// Where the track would be if the current trick had not happened.
    slip: Option<f64>,
    grid: Option<BeatGrid>,
    quantize: Quantize,
    main_cue: Option<f64>,
    /// CUE is held on a paused deck that sat on its main cue, so the deck
    /// plays until the release takes it back there.
    cue_preview: bool,
    hot_cues: [Option<f64>; HOT_CUES],
    /// The out point of a pad that holds a loop. The pad's cue is the in point.
    hot_loop_ends: [Option<f64>; HOT_CUES],
    /// One bit per pad whose loop turns on when the playhead reaches it.
    hot_auto: u8,
    /// A main or hot cue set this many seconds or less from a beat is stored on it.
    cue_snap: f64,
    /// Exact frames, packed from index 0. Empty slots stay empty.
    memory_cues: [Option<f64>; MEMORY_CUES],
    scheduled: Option<Scheduled>,
    following: bool,
    /// Isolator and filter. Built with the deck, so the callback does not allocate.
    tone: Tone,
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
            sync_offset: 0.0,
            rate_bend: 1.0,
            nudge: None,
            jog: 0.0,
            scratch: None,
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
            rolling: false,
            roll_previous: None,
            slip: None,
            grid: None,
            quantize: Quantize::default(),
            main_cue: None,
            cue_preview: false,
            hot_cues: [None; HOT_CUES],
            hot_loop_ends: [None; HOT_CUES],
            hot_auto: 0,
            cue_snap: 0.0,
            memory_cues: [None; MEMORY_CUES],
            scheduled: None,
            following: false,
            tone: Tone::new(),
        }
    }

    /// Replace the file. The previous file is returned so the caller can free
    /// it off the audio thread. Cues and the grid stay until the caller sets them.
    pub fn load(&mut self, audio: Audio) -> Option<Audio> {
        let previous = self.install(audio);
        self.key.clear();
        previous
    }

    /// [`Self::load`] without touching the stretcher, whose buffers are too
    /// large to copy for a load that turns out to be stale.
    fn install(&mut self, audio: Audio) -> Option<Audio> {
        #[cfg(test)]
        pause_install();
        let previous = self.audio.replace(audio);
        self.position = 0.0;
        self.playing = false;
        self.loop_region = None;
        self.join = None;
        self.loop_in = None;
        self.rolling = false;
        self.roll_previous = None;
        self.slip = None;
        self.scheduled = None;
        self.cue_preview = false;
        self.set_following(false);
        self.glide = None;
        self.gap_gain = 1.0;
        self.tone.reset_state();
        previous
    }

    /// Install `audio` when `ticket` is still the newest load on this deck.
    ///
    /// The check and the install are one step. `load` parks the playhead and
    /// pauses, so an accept that lands during it rolls the deck back to the
    /// file that was already playing. The rejected audio comes back so the
    /// caller can free it off the callback.
    pub fn load_latest(
        &mut self,
        ticket: &LoadTicket,
        audio: Audio,
    ) -> Result<Option<Audio>, Audio> {
        if !ticket.current() {
            return Err(audio);
        }
        let saved = DeckSnapshot::capture(self);
        let previous = self.install(audio);
        if ticket.current() {
            self.key.clear();
            return Ok(previous);
        }
        let rejected = match previous {
            Some(previous) => self.audio.replace(previous),
            None => self.audio.take(),
        };
        saved.restore(self);
        Err(rejected.expect("the rejected file was just installed"))
    }

    /// Apply a command from the audio thread. Callers outside that thread
    /// enqueue the command instead of calling this.
    pub fn apply(&mut self, command: Command) {
        match command {
            Command::Play if self.cue_preview => self.cue_preview = false,
            Command::Pause if self.cue_preview => self.cue_preview = false,
            Command::Play => self.play(),
            Command::Pause => self.pause(),
            Command::SeekFrames(frames) => {
                self.slip = None;
                self.rolling = false;
                self.seek_frames(frames);
            }
            Command::SetTempo(tempo) => self.set_tempo(tempo),
            Command::SetKeyLock(enabled) => self.set_key_lock(enabled),
            Command::SetCue(slot) => self.set_cue(slot),
            Command::JumpCue(slot) => self.jump_cue(slot),
            Command::ReturnToCue => self.return_to_cue(),
            Command::CuePress => self.cue_press(),
            Command::CueRelease => self.cue_release(),
            Command::ClearCue(slot) => self.clear_cue(slot),
            Command::ToggleCue(slot) if self.cue(slot).is_some() => self.clear_cue(slot),
            Command::ToggleCue(slot) => self.set_cue(slot),
            Command::LoopIn => self.loop_in(),
            Command::LoopOut => self.loop_out(),
            Command::ClearLoop => self.clear_loop(),
            Command::LoopRoll(beats) => self.loop_roll(beats),
            Command::LoopRollRelease => self.loop_roll_release(),
            Command::BeatLoop(beats) => self.beat_loop(beats),
            Command::LoopHalve => self.resize_loop(0.5),
            Command::LoopDouble => self.resize_loop(2.0),
            Command::BeatJump(beats) => self.beat_jump(beats),
            Command::Sync => self.following = true,
            Command::SyncOff => self.set_following(false),
            Command::PlaceCue {
                slot,
                start,
                end,
                auto,
            } => self.place_cue(slot, start, end, auto),
            Command::SetGrid(grid) => self.set_grid(grid),
            Command::GlideTempo { to, beats } => self.glide_tempo(to, beats),
            Command::StopGlide => self.glide = None,
            Command::Nudge(amount) => {
                if amount.is_finite() {
                    self.nudge = Some(amount);
                    self.drop_sync_for_bend(amount);
                }
            }
            Command::NudgeRelease => self.nudge = None,
            Command::Jog(amount) => {
                if amount.is_finite() {
                    self.jog = amount;
                    self.drop_sync_for_bend(amount);
                }
            }
            Command::Scratch(rate) => {
                self.scratch = Some(if rate.is_finite() { rate } else { 0.0 });
                self.key.reset();
            }
            Command::ScratchRelease => {
                // A silent seek never changes `playing`, so the deck goes
                // back to what it was doing before the platter was held.
                self.scratch = None;
                self.searching = false;
                self.jog = 0.0;
            }
            Command::Search => {
                self.searching = true;
                self.scratch = Some(0.0);
                self.jog = 0.0;
                self.key.reset();
            }
            Command::Scan(rate) => self.scan(rate),
            Command::SetEq(band, gain) => self.set_eq(band, gain),
            Command::SetFilter(position) => self.set_filter(position),
            Command::SetMaster
            | Command::ArmStartOnNextCue
            | Command::ClearStartOnNextCue
            | Command::SetCrossfader(_)
            | Command::SetMasterCue(_)
            | Command::SetHeadphoneCue(_)
            | Command::SetCueMix(_)
            | Command::SetGain(_) => {}
            Command::SetQuantize(quantize) => self.quantize = quantize,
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
        self.set_following(false);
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

    /// True while sync bends this deck towards the master.
    pub fn is_following(&self) -> bool {
        self.following
    }

    /// Mark the deck as following without the engage seek. Turning it off
    /// drops the bend at once.
    pub fn set_following(&mut self, following: bool) {
        self.following = following;
        if !following {
            self.rate_bend = 1.0;
            self.sync_offset = 0.0;
        }
    }

    pub(crate) fn sync_offset(&self) -> f64 {
        self.sync_offset
    }

    pub(crate) fn set_sync_offset(&mut self, beats: f64) {
        self.sync_offset = if beats.is_finite() { beats } else { 0.0 };
    }

    /// A pitch bend on a playing deck is the DJ taking the phase by hand.
    /// Sync would pull it back after the release, so the bend turns sync off
    /// and the fader keeps the matched tempo. A scrub on a paused deck leaves
    /// sync on.
    fn drop_sync_for_bend(&mut self, amount: f64) {
        if self.playing && amount != 0.0 {
            self.set_following(false);
        }
    }

    /// A hand is changing the rate: a held nudge, a jog still fading, or a
    /// touched platter. Sync does not bend while this is true.
    pub fn is_nudging(&self) -> bool {
        self.nudge.is_some() || self.jog.abs() > 1e-4 || self.scratch.is_some()
    }

    /// Tempo actually used to move the playhead. A scratch replaces the fader.
    /// A jog tick while playing adds to the fader and then fades. A jog tick
    /// while paused is the whole rate, so the wheel scrubs, and it fades back
    /// to nothing instead of leaving the platter held.
    pub fn playback_tempo(&self) -> f64 {
        if let Some(rate) = self.scratch {
            return rate;
        }
        let nudge = self.nudge.unwrap_or(0.0);
        let tempo = self.tempo * self.rate_bend * (1.0 + nudge);
        if !self.playing && self.jog.abs() > 1e-4 {
            return self.jog;
        }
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
        self.grid =
            grid.filter(|grid| grid.bpm.is_finite() && grid.bpm > 0.0 && grid.origin.is_finite());
    }

    pub fn grid(&self) -> Option<BeatGrid> {
        self.grid
    }

    pub fn set_quantize(&mut self, quantize: Quantize) {
        self.quantize = quantize;
    }

    pub fn quantize(&self) -> Quantize {
        self.quantize
    }

    /// One tick of a silent platter seek. `rate` is the scratch speed that
    /// same tick would have set. The playhead moves by the distance that
    /// speed would cover before it faded, and the deck stays silent until
    /// the platter is released.
    fn scan(&mut self, rate: f64) {
        let rate = if rate.is_finite() { rate } else { 0.0 };
        let frames = rate * GESTURE_TAU * f64::from(self.sample_rate().unwrap_or(0));
        self.searching = true;
        self.scratch = Some(0.0);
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
        self.scheduled = None;
        self.join = None;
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
        if self.rolling {
            self.rolling = false;
            self.slip = None;
            self.roll_previous = None;
        }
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
        if self.rolling {
            self.roll_previous.flatten()
        } else {
            self.loop_region
        }
    }

    /// True while a loop roll is held.
    pub fn is_rolling(&self) -> bool {
        self.rolling
    }

    /// Where the track would be without the roll in progress, in source frames.
    pub fn slip_position(&self) -> Option<f64> {
        self.slip
    }

    /// The stored source frame for `slot`. A hot cue past the eighth pad, or a
    /// memory cue past [`MEMORY_CUES`], is empty.
    pub fn cue(&self, slot: CueSlot) -> Option<f64> {
        match slot {
            CueSlot::Main => self.main_cue,
            CueSlot::Hot(index) => self.hot_cues.get(index as usize).copied().flatten(),
            CueSlot::Memory(index) => self.memory_cues.get(index as usize).copied().flatten(),
        }
    }

    /// The out point of the loop a pad holds. A pad that holds a plain cue,
    /// or no cue, answers nothing. Its in point is [`Self::cue`].
    pub fn hot_loop_end(&self, index: u8) -> Option<f64> {
        self.hot_loop_ends.get(index as usize).copied().flatten()
    }

    /// The loop on pad `index` turns on when the playhead reaches it.
    pub fn hot_loop_auto(&self, index: u8) -> bool {
        self.hot_loop_end(index).is_some() && self.hot_auto & (1 << index) != 0
    }

    /// Let the loop on pad `index` turn itself on, or not. A pad without a
    /// loop stays a plain cue.
    pub fn set_hot_loop_auto(&mut self, index: u8, auto: bool) {
        if self.hot_loop_end(index).is_none() {
            return;
        }
        if auto {
            self.hot_auto |= 1 << index;
        } else {
            self.hot_auto &= !(1 << index);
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
        let held = self.cue(slot).zip(self.hot_loop_end(index));
        let sounding = !self.rolling && held.is_some() && self.loop_region == held;
        self.restore_hot_loop(index, start, end);
        self.set_hot_loop_auto(index, auto);
        if let (true, Some((from, to))) = (sounding && held != Some((start, end)), held) {
            if from == start {
                self.resize_loop((end - start) / (to - from));
                // Dividing and multiplying can miss by a rounding error. The
                // two have to stay equal for the next edit to find the loop.
                if let Some((_, out)) = self.loop_region {
                    self.hot_loop_ends[index as usize] = Some(out);
                }
            }
        }
    }

    /// Turn on an auto loop whose in point the playhead just passed, coming
    /// from `before`. The playhead is already inside and does not move.
    fn catch_auto_loop(&mut self, before: f64) {
        if self.hot_auto == 0
            || self.loop_region.is_some()
            || !self.playing
            || self.scratch.is_some()
        {
            return;
        }
        let mut caught: Option<(f64, f64)> = None;
        for index in 0..HOT_CUES as u8 {
            if !self.hot_loop_auto(index) {
                continue;
            }
            let Some((start, end)) = self.cue(CueSlot::Hot(index)).zip(self.hot_loop_end(index))
            else {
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

    /// Put a stored hot loop on a pad, exact. A range that does not run
    /// forward leaves the pad as it was.
    pub fn restore_hot_loop(&mut self, index: u8, start: f64, end: f64) {
        if !(start.is_finite() && end.is_finite() && start >= 0.0 && end > start) {
            return;
        }
        let i = index as usize;
        if i < HOT_CUES {
            self.hot_cues[i] = Some(start);
            self.hot_loop_ends[i] = Some(end);
            self.hot_auto &= !(1 << i);
        }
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
            .chain(self.hot_cues.into_iter().flatten())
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

    /// Fill `output` with the next chunk of stereo audio at `output_rate`.
    /// One frame is one `[left, right]` pair.
    pub fn process(&mut self, output: &mut [[f32; 2]], output_rate: u32) {
        if self.searching {
            output.fill([0.0, 0.0]);
            self.stretching = false;
            self.key.clear();
            if output_rate != 0 {
                self.tone.drain(output.len(), output_rate);
            }
            return;
        }
        let playable = self.audio.as_ref().is_some_and(Audio::is_playable);
        if !playable {
            self.playing = false;
        }
        if !playable || !self.audible() || output_rate == 0 {
            output.fill([0.0, 0.0]);
            self.stretching = false;
            self.key.clear();
            self.decay_gestures(output.len(), output_rate);
            if output_rate != 0 {
                self.tone.drain(output.len(), output_rate);
            }
            return;
        }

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
            self.process_linear(output, output_rate);
            // The stretcher's last sound fades into the plain file.
            self.key.reset();
            self.key.fade_tail(output);
        }
        self.stretching = stretch;
        self.decay_gestures(output.len(), output_rate);
        self.tone.apply(output, output_rate);
    }

    /// Jog ticks and platter speed fade when the wheel stops sending messages.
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
        if let Some(rate) = self.scratch.as_mut() {
            *rate *= keep;
            if rate.abs() < 1e-3 {
                *rate = 0.0;
            }
        }
    }

    fn wants_stretch(&self) -> bool {
        let scrubbing = !self.playing && self.jog.abs() > 1e-4;
        if !self.key_lock || self.scratch.is_some() || scrubbing {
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
        self.playing || self.scratch.is_some() || self.jog.abs() > 1e-4
    }

    fn process_linear(&mut self, output: &mut [[f32; 2]], output_rate: u32) {
        let step = self.playback_step(output_rate);
        for frame in output.iter_mut() {
            // A touched platter moves even while the deck is paused. Play is
            // the fader path; scratch and jog are the wheel.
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
        if let Some(slip) = &mut self.slip {
            *slip += advance;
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
        if let Some(slip) = &mut self.slip {
            *slip += step;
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
        if let (CueSlot::Hot(index), Some((start, end)), false) =
            (slot, self.loop_region, self.rolling)
        {
            self.restore_hot_loop(index, start, end);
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
        let beat = grid.beat_within(position, rate, self.cue_snap * f64::from(rate));
        match (beat, self.track_end()) {
            (Some(beat), Some(end)) if beat > end => position,
            (Some(beat), _) => beat,
            (None, _) => position,
        }
    }

    fn store_cue(&mut self, slot: CueSlot, position: f64) {
        match slot {
            CueSlot::Main => self.main_cue = Some(position),
            CueSlot::Hot(index) => {
                if let Some(slot) = self.hot_cues.get_mut(index as usize) {
                    *slot = Some(position);
                    self.hot_loop_ends[index as usize] = None;
                    self.hot_auto &= !(1 << index);
                }
            }
            CueSlot::Memory(index) => {
                if let Some(slot) = self.memory_cues.get_mut(index as usize) {
                    *slot = Some(position);
                }
            }
        }
    }

    fn clear_cue(&mut self, slot: CueSlot) {
        match slot {
            CueSlot::Main => self.main_cue = None,
            CueSlot::Hot(index) => {
                if let Some(slot) = self.hot_cues.get_mut(index as usize) {
                    *slot = None;
                    self.hot_loop_ends[index as usize] = None;
                    self.hot_auto &= !(1 << index);
                }
            }
            CueSlot::Memory(index) => {
                if let Some(slot) = self.memory_cues.get_mut(index as usize) {
                    *slot = None;
                }
            }
        }
    }

    fn jump_cue(&mut self, slot: CueSlot) {
        let Some(target) = self.cue(slot) else {
            return;
        };
        self.call_cue(slot, target, self.quantize.cue_jump);
    }

    /// Land on `landing` for the cue in `slot`. The landing is the cue
    /// itself, or the cue slid onto the master's phase. A pad that holds a
    /// loop turns that loop on as well, and a landing outside it is wrapped
    /// in by whole laps, so the phase stays.
    pub fn call_cue(&mut self, slot: CueSlot, landing: f64, snap: bool) {
        if let CueSlot::Hot(index) = slot {
            if let (Some(start), Some(end)) = (self.cue(slot), self.hot_loop_end(index)) {
                let len = end - start;
                let inside = start + (landing - start).rem_euclid(len);
                let landing = if inside.is_finite() { inside } else { start };
                self.run_quantized(snap, ScheduledAction::HotLoop(start, end, landing));
                return;
            }
        }
        let target = landing;
        self.jump_to(target, self.quantize.cue_jump);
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

    /// The CUE button going down, CDJ style.
    fn cue_press(&mut self) {
        if self.playing && !self.cue_preview {
            self.return_to_cue();
            return;
        }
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
        self.slip = None;
        self.rolling = false;
        self.seek_frames(cue);
        self.pause();
    }

    /// The cue button while the deck is playing. The landing is the main cue,
    /// and the deck is paused once it is there. A late press still waits.
    fn return_to_cue(&mut self) {
        let Some(target) = self.cue(CueSlot::Main) else {
            return;
        };
        self.jump_then_pause(target, self.quantize.cue_jump);
    }

    pub(crate) fn jump_then_pause(&mut self, target: f64, snap: bool) {
        self.run_quantized(snap, ScheduledAction::JumpThenPause(target));
    }

    /// Jump to `target`. When `snap` is on and the press is in the second half
    /// of the division, the current audio keeps playing until that boundary.
    pub fn jump_to(&mut self, target: f64, snap: bool) {
        self.run_quantized(snap, ScheduledAction::Jump(target));
    }

    fn beat_jump(&mut self, beats: f64) {
        self.run_quantized(self.quantize.beat_jump, ScheduledAction::BeatJump(beats));
    }

    fn jump_beats_now(&mut self, beats: f64) {
        let Some(grid) = self.grid else {
            return;
        };
        let Some(rate) = self.sample_rate() else {
            return;
        };
        if !beats.is_finite() {
            return;
        }
        let target = self.position + beats * grid.beat_frames(rate);
        self.seek_frames(target);
    }

    /// Loop in and loop out take the beat within the cue snap of the
    /// playhead, or the playhead itself. Neither moves the playhead.
    fn loop_in(&mut self) {
        self.loop_in = Some(self.loop_point(self.quantize.loop_in));
    }

    fn loop_out(&mut self) {
        let Some(start) = self.loop_in else {
            return;
        };
        let end = self.loop_point(self.quantize.loop_out);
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
        // A second roll pad while one is held changes the size. The loop to
        // restore and the unheard playhead still belong to the first press.
        if !self.rolling {
            self.roll_previous = Some(self.loop_region);
            self.slip = Some(self.position);
            self.rolling = true;
        }
        let _ = self.set_loop(start, end);
    }

    /// A beat loop stays up after the command. A roll that was held is dropped
    /// here, without the return seek, so its release cannot jump back out.
    fn beat_loop(&mut self, beats: f64) {
        let Some((start, end)) = self.beats_region(beats) else {
            return;
        };
        if !self.set_loop(start, end) {
            return;
        }
        self.rolling = false;
        self.slip = None;
        self.roll_previous = None;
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
        let grid = self.grid?;
        let rate = self.sample_rate()?;
        if !beats.is_finite() || beats <= 0.0 {
            return None;
        }
        let start = if self.quantize.loop_in {
            grid.neighbours(self.position + 1e-6, rate, self.quantize.division)
                .map_or(self.position, |(prev, _)| prev.max(0.0))
        } else {
            self.position
        };
        Some((start, start + beats * grid.beat_frames(rate)))
    }

    fn loop_roll_release(&mut self) {
        if !self.rolling {
            return;
        }
        self.rolling = false;
        let slip = self.slip.take();
        let previous = self.roll_previous.take().flatten();
        if let Some((_, end)) = self.loop_region {
            self.rejoin(end);
        }
        self.loop_region = None;
        self.join = None;
        self.loop_in = None;
        if let Some((start, end)) = previous {
            let _ = self.set_loop(start, end);
        }
        if let Some(position) = slip {
            self.seek_frames(position);
        }
    }

    fn should_wait(&self, enabled: bool) -> bool {
        if !enabled || !self.playing {
            return false;
        }
        let Some(grid) = self.grid else {
            return false;
        };
        let Some(rate) = self.sample_rate() else {
            return false;
        };
        grid.in_second_half(self.position, rate, self.quantize.division)
    }

    fn next_boundary(&self) -> Option<f64> {
        let grid = self.grid?;
        let rate = self.sample_rate()?;
        grid.neighbours(self.position, rate, self.quantize.division)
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

/// Transport `load` clears. Captured before the install so a stale ticket
/// can put the playing file back. The copy stays on the stack: the callback
/// does not allocate.
struct DeckSnapshot {
    position: f64,
    playing: bool,
    loop_region: Option<(f64, f64)>,
    join: Option<Join>,
    loop_in: Option<f64>,
    rolling: bool,
    roll_previous: Option<Option<(f64, f64)>>,
    slip: Option<f64>,
    scheduled: Option<Scheduled>,
    cue_preview: bool,
    following: bool,
    glide: Option<Glide>,
    sync_offset: f64,
    rate_bend: f64,
    tone: Tone,
    gap_gain: f32,
}

impl DeckSnapshot {
    fn capture(deck: &Deck) -> Self {
        Self {
            position: deck.position,
            playing: deck.playing,
            loop_region: deck.loop_region,
            join: deck.join,
            loop_in: deck.loop_in,
            rolling: deck.rolling,
            roll_previous: deck.roll_previous,
            slip: deck.slip,
            scheduled: deck.scheduled,
            cue_preview: deck.cue_preview,
            following: deck.following,
            glide: deck.glide,
            sync_offset: deck.sync_offset,
            rate_bend: deck.rate_bend,
            tone: deck.tone,
            gap_gain: deck.gap_gain,
        }
    }

    fn restore(self, deck: &mut Deck) {
        deck.position = self.position;
        deck.playing = self.playing;
        deck.loop_region = self.loop_region;
        deck.join = self.join;
        deck.loop_in = self.loop_in;
        deck.rolling = self.rolling;
        deck.roll_previous = self.roll_previous;
        deck.slip = self.slip;
        deck.scheduled = self.scheduled;
        deck.cue_preview = self.cue_preview;
        deck.following = self.following;
        deck.glide = self.glide;
        deck.sync_offset = self.sync_offset;
        deck.rate_bend = self.rate_bend;
        deck.tone = self.tone;
        deck.gap_gain = self.gap_gain;
    }
}

#[cfg(test)]
thread_local! {
    static INSTALL_GATE: std::cell::RefCell<Option<std::sync::Arc<crate::audio::StorePause>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn pause_install() {
    let gate = INSTALL_GATE.with(|slot| slot.borrow().clone());
    if let Some(gate) = gate {
        gate.pause();
    }
}

/// The frame at `position`, or the curve through the frames around it.
fn read_between(audio: &Audio, sinc: &Sinc, position: f64) -> [f32; 2] {
    // Scale by the distance to the published edge, so the last published
    // frames decay instead of stepping. A finished file stays at unity.
    let gain = audio.unread_gain(position);
    let whole = position.floor();
    if position == whole || gain == 0.0 {
        return scale(audio.sample_at(position), gain);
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
    use crate::command::{CueSlot, MEMORY_CUES};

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

    #[test]
    fn an_accept_during_install_leaves_the_deck_on_the_current_file() {
        use std::sync::Arc;

        use crate::audio::{LoadEpoch, StorePause};
        use crate::command::Command;

        let epoch = LoadEpoch::new();
        let ticket = epoch.accept();
        let mut deck = Deck::new();
        deck.load(Audio::from_frames(48_000, vec![[0.2, 0.2]; 4_000]));
        deck.play();
        deck.apply(Command::SeekFrames(1_000.0));
        assert!((deck.position_frames() - 1_000.0).abs() < 1e-9);
        assert!(deck.is_playing());

        let gate = Arc::new(StorePause::new());
        gate.arm(1);
        INSTALL_GATE.with(|slot| *slot.borrow_mut() = Some(Arc::clone(&gate)));
        struct Clear;
        impl Drop for Clear {
            fn drop(&mut self) {
                INSTALL_GATE.with(|slot| *slot.borrow_mut() = None);
            }
        }
        let _clear = Clear;

        let epoch_for_accept = Arc::clone(&epoch);
        let gate_for_accept = Arc::clone(&gate);
        let accepter = std::thread::spawn(move || {
            gate_for_accept.wait_arrived(1);
            epoch_for_accept.accept();
            gate_for_accept.release_one();
        });

        let rejected =
            deck.load_latest(&ticket, Audio::from_frames(48_000, vec![[0.9, -0.9]; 100]));
        assert!(rejected.is_err(), "the older file must not become the deck");
        accepter.join().unwrap();
        assert!(deck.is_playing());
        assert!(
            (deck.position_frames() - 1_000.0).abs() < 1e-6,
            "position {}",
            deck.position_frames()
        );
        let mut heard = vec![[0.0; 2]; 1];
        deck.process(&mut heard, 48_000);
        assert_eq!(heard[0], [0.2, 0.2]);
    }
}
