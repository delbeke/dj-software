//! Instructions for a deck. The sound-card thread applies these; everyone
//! else only pushes them onto a queue. Keeping the enum `Copy` means the
//! queue never allocates.

/// How many memory cues a deck holds.
///
/// The list is separate from the main cue and the eight pads. The callback
/// cannot grow it, so this is the whole list. The host packs the catalogue
/// into the slots before playback and writes those slots back when playback
/// stops.
pub const MEMORY_CUES: usize = 32;

use serde::{Deserialize, Serialize};

use crate::{BeatGrid, Quantize};

/// Performance pads on a deck.
pub const HOT_CUES: usize = 8;

/// What one performance pad holds: a cue, or a loop when `end` is set.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pad {
    /// The cue, or the in point of the loop, in source frames.
    pub frame: f64,
    pub end: Option<f64>,
    /// The loop turns on when the playhead reaches its in point.
    pub auto: bool,
}

impl Pad {
    pub fn cue(frame: f64) -> Self {
        Self {
            frame,
            end: None,
            auto: false,
        }
    }

    pub fn hot_loop(start: f64, end: f64) -> Self {
        Self {
            frame: start,
            end: Some(end),
            auto: false,
        }
    }

    /// The loop the pad holds: inclusive start and exclusive end.
    pub fn region(&self) -> Option<(f64, f64)> {
        self.end.map(|end| (self.frame, end))
    }
}

/// Which stored point a cue command talks about. On the wire it is a `kind`,
/// `main`, `hot` or `memory`, and a `slot` that counts from 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(from = "WireSlot")]
pub enum CueSlot {
    /// The place a deck returns to, and the place start-on-next-cue launches from.
    Main,
    /// One of the eight performance pads.
    Hot(u8),
    /// One entry in the memory-cue list. Index 0 is the first. An index past
    /// [`MEMORY_CUES`] is ignored.
    Memory(u8),
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum WireSlot {
    Main,
    Hot { slot: u8 },
    Memory { slot: u8 },
}

impl From<WireSlot> for CueSlot {
    fn from(slot: WireSlot) -> Self {
        match slot {
            WireSlot::Main => Self::Main,
            WireSlot::Hot { slot } => Self::Hot(slot),
            WireSlot::Memory { slot } => Self::Memory(slot),
        }
    }
}

/// What sync keeps together. One state for all decks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SyncMode {
    /// The decks run free.
    Off,
    /// The tempos move together. The beats are where the DJ put them.
    Semi,
    /// The tempos move together and the beats stay aligned.
    #[default]
    On,
}

/// One band of the isolator. The splits are [`crate::crossover::LOW_HZ`] and
/// [`crate::crossover::HIGH_HZ`], the same pair the coloured waveform uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EqBand {
    Low,
    Mid,
    High,
}

/// What the filter knob of a deck plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ColorFx {
    #[default]
    Filter,
    /// White noise through a filter, on top of the music.
    Noise,
}

impl ColorFx {
    /// The next one in the list on the screen, and after the last the first.
    pub fn next(self) -> Self {
        match self {
            Self::Filter => Self::Noise,
            Self::Noise => Self::Filter,
        }
    }
}

/// What the effect is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FxTarget {
    /// One deck, from 0, after its channel fader and the crossfader.
    Deck(u8),
    /// The whole mix.
    Master,
}

/// One change to apply at the start of the next audio buffer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Command {
    Play,
    Pause,
    /// Jump to this position in source frames.
    SeekFrames(f64),
    /// Source seconds per output second. `1.0` is the recorded speed.
    /// This is the fader. While sync is on or semi, the other deck goes along.
    SetTempo(f64),
    /// Move the tempo to `to` in a straight line over this many beats of the
    /// track. While sync is on or semi, the other deck glides along, and when
    /// this deck is paused and the other plays, the glide runs on the other.
    /// Otherwise a paused deck, or no beats, takes the tempo at once. A fader
    /// that has caught the tempo, or sync, ends the move.
    GlideTempo {
        to: f64,
        beats: f64,
    },
    /// End a glide where it is.
    StopGlide,
    /// When on, a tempo other than 1 keeps the recorded pitch.
    SetKeyLock(bool),
    /// Jump to the cue in `slot`. A press in the second half of the division
    /// waits for that boundary. The deck keeps playing. A pad that holds a
    /// loop jumps to its in point and turns the loop on.
    JumpCue(CueSlot),
    /// A hot-cue pad going down. A `slot` that holds a cue is jumped to, as
    /// [`Command::JumpCue`]. An empty one stores the playhead, as
    /// [`Command::ToggleCue`] does.
    PressCue(CueSlot),
    /// Jump to the main cue and pause when that jump happens. A press in the
    /// second half of the division still finishes the current audio first.
    ReturnToCue,
    /// The CUE button going down. A playing deck returns to the main cue and
    /// pauses, as [`Command::ReturnToCue`]. A paused deck sitting on its main
    /// cue plays from it for as long as the button is held. A paused deck
    /// anywhere else stores the playhead as the main cue.
    CuePress,
    /// The CUE button coming up. A hold that was playing from the main cue
    /// goes back to it and pauses. Play or pause pressed during the hold
    /// keeps the deck playing instead. Otherwise nothing happens.
    CueRelease,
    /// Store the playhead in `slot` when it is empty, and empty it when it
    /// holds a cue, as [`Command::ClearCue`]. The sample saved is the playhead itself, or the beat
    /// within the cue snap ([`Command::SetCueSnap`]). Quantize decides *when* a
    /// late press is accepted. A pad set while a loop is on stores that loop
    /// instead, at once and exact, and calling the pad turns it back on. A roll
    /// is a hold, so a pad set during one is a cue.
    ToggleCue(CueSlot),
    /// Empty `slot`. This is shift and a pad. Takes effect at once, whatever the
    /// quantize setting, and a cue still waiting to be stored there is dropped.
    ClearCue(CueSlot),
    /// Put a mark in `slot` at exactly `start`, whatever it held before. With
    /// `end` a pad holds a loop up to that frame, and with `auto` that loop
    /// turns on when the playhead reaches its in point. This is the settings
    /// strip: the playhead never moves, and nothing snaps. A loop that is on
    /// from this pad takes a new length at once, and a new in point the next
    /// time it starts. A range that does not run forward, or one outside the
    /// file, changes nothing.
    PlaceCue {
        slot: CueSlot,
        start: f64,
        end: Option<f64>,
        auto: bool,
    },
    /// Replace the beat grid by hand. While sync is on and both decks play,
    /// they keep the offset that is heard now, so the edit does not bend them.
    /// A new BPM matches the tempo again when that is a small step, and turns
    /// sync off when it is not. A paused deck always matches the other one.
    /// The playhead stays where it is.
    SetGrid(Option<BeatGrid>),
    /// Undo a [`Command::SetGrid`] on a track whose tempo changes: the deck
    /// plays on every tempo it was loaded with again. Without them it does
    /// nothing.
    FollowTempos,
    /// Remember a loop start at the playhead. With loop-in quantize on, a beat
    /// within the cue snap is taken instead. The playhead does not move.
    LoopIn,
    /// Close the loop at the playhead and enable it, snapped as loop in is. An
    /// out point that lands just behind the playhead sends it round as a lap.
    LoopOut,
    ClearLoop,
    /// Hold a loop of this many beats. Release with [`Command::LoopRollRelease`].
    LoopRoll(f64),
    /// Drop the roll, seek back to where the track would have been, and do not
    /// leave the roll's loop enabled.
    LoopRollRelease,
    /// Set a loop of this many beats and leave it on. With loop-in quantize
    /// on, it starts on the division at or before the playhead. Lifting the pad does not clear it: a roll is
    /// [`Command::LoopRoll`], and that one still ends on
    /// [`Command::LoopRollRelease`].
    BeatLoop(f64),
    /// Halve the active loop. The in point stays and the out point moves to
    /// the midpoint. Nothing happens when no loop is on. A change still ahead
    /// of the playhead does not seek and does not reset the stretcher.
    LoopHalve,
    /// Double the active loop. The in point stays and the out point moves out
    /// by the current length. A result past the end of the file is refused.
    /// A change still ahead of the playhead does not reset the stretcher.
    LoopDouble,
    /// Move by this many beats on the grid. Positive is later in the track.
    BeatJump(f64),
    /// The beat sync button of this deck. With sync on or semi it turns sync
    /// off for both decks and leaves both tempos alone. With sync off it turns
    /// sync on: this deck takes the tempo of the other, and when both play it
    /// jumps once onto the nearest beat. See [`crate::SyncMode`].
    Sync,
    /// Temporary rate offset, for example `0.02` for two percent faster.
    /// While both decks play with sync on, a bend that moves the beat makes
    /// sync semi, so the release does not bend the phase back.
    Nudge(f64),
    NudgeRelease,
    /// A jog tick while the platter is not held. On a playing deck this is a
    /// pitch bend and can make sync semi, like [`Command::Nudge`].
    /// It is added to the tempo and faded out. A paused deck ignores it: there
    /// the wheel is [`Command::Scrub`].
    Jog(f64),
    /// The wheel turned on a paused deck without the platter being held, by
    /// this many seconds of the recording. Back is negative. The playhead
    /// covers that distance at the speed of the hand, and further turns add.
    /// A playing deck ignores it.
    Scrub(f64),
    /// The platter is held, and turned by this many seconds of the recording.
    /// `0` is the touch itself. Until [`Command::ScratchRelease`] the hand
    /// moves the playhead instead of the fader, as in [`Command::Scrub`], and
    /// key lock steps out of the way.
    Scratch(f64),
    /// Lift the platter. A scratch returns to the fader and a silent seek
    /// ([`Command::Search`]) ends. Either way a deck that was playing plays
    /// on from the playhead, and a deck that was paused stays paused.
    ScratchRelease,
    /// Hold the platter for a silent seek. The deck outputs nothing, and
    /// [`Command::Scan`] moves the playhead, until [`Command::ScratchRelease`].
    /// A playing deck then plays on from where the seek landed.
    Search,
    /// Move the playhead by the distance a speed of this rate would cover
    /// while it fades. Used while a silent seek is held, so the wheel can keep turning
    /// through the track without playing the audio. Further ticks add.
    Scan(f64),
    /// Mixer crossfader. `0` is deck 0, `1` is deck 1. A move glides, so it does
    /// not click. The deck index is ignored.
    SetCrossfader(f32),
    /// Off holds both decks at the level of a centred crossfader, wherever the
    /// hardware is. Its position is still followed, so on again is where the
    /// hardware stands. The deck index is ignored.
    SetCrossfaderOn(bool),
    /// Make this deck the master. The engine goes on from there, and hands it
    /// over when that deck stops or another one becomes clearly louder. An
    /// index past the last deck clears the master. This is not the headphone
    /// master cue ([`Command::SetMasterCue`]).
    SetMaster,
    /// Arm this deck to start from its main cue when the master reaches the
    /// next stored cue. Main, hot, and memory cues all count. Nothing ahead
    /// waits; the cue does not wrap.
    ArmStartOnNextCue,
    /// Drop that arm. The master stays where it is.
    ClearStartOnNextCue,
    /// Start this deck, where it stands, on the sample where the track of the
    /// other deck ends. It turns sync off and waits for no beat. A pause or a
    /// loop on the other deck makes it wait longer. Starting this deck by hand,
    /// or another track on either deck, drops it.
    QueueAtEnd,
    /// Drop that wait. The deck index is ignored.
    ClearQueue,
    /// Fade this deck out over this many seconds, and pause it there. A deck
    /// queued behind it ([`Command::QueueAtEnd`]) starts at once, also when
    /// this one is paused already.
    FadeOut(f64),
    /// Headphone master-cue button. On gates the master sum into the cue mix.
    /// Off leaves that side silent. The deck index is ignored.
    SetMasterCue(bool),
    /// Headphone cue for this deck. On adds the deck to the channel-cue sum,
    /// after its EQ and filter and before the channel fader and the crossfader.
    /// Off removes it. The same on/off idea as [`Command::SetMasterCue`].
    SetHeadphoneCue(bool),
    /// Headphone cue mix. `0` is channel cues only, `1` is the gated master only.
    /// The deck index is ignored.
    SetCueMix(f32),
    /// Channel fader. `0` is silence, `1` is unity. Above 1 is still allowed. A move
    /// glides, so it does not click.
    SetGain(f32),
    /// The TRIM knob: a gain before the channel fader and the headphone cue.
    /// `1` is unity. A value that is not a number is ignored, and negative
    /// values stop at 0.
    SetTrim(f32),
    /// Whether each deck gets the gain that brings its track to the common
    /// loudness. A deck that plays keeps the gain it has until it stops, so
    /// the room hears no step. The deck index is ignored.
    SetAutoGainOn(bool),
    /// Isolator gain for one band. `0` kills that band, `1` is unity, and
    /// above 1 boosts. A value that is not a number is ignored. Negative
    /// values stop at 0. All three bands at 1 leave the audio untouched.
    /// The splits are [`crate::crossover::LOW_HZ`] and [`crate::crossover::HIGH_HZ`].
    SetEq(EqBand, f32),
    /// Filter position. `0` is a closed low-pass, `0.5` is bypass, `1` is a
    /// closed high-pass. The cutoff moves with the position. A value that is
    /// not a number is ignored. Values outside 0 to 1 stop at the ends.
    SetFilter(f32),
    /// What the filter knob of every deck plays: the filter, or noise on top of
    /// the music. It takes over where the knob is, without a click. The deck
    /// index is ignored.
    SetColorFx(ColorFx),
    /// Whether those knobs do anything. Off leaves the music alone wherever they
    /// stand, and on goes on from there, both without a click. The deck index is
    /// ignored.
    SetColorFxOn(bool),
    /// How loud the noise is, as a gain on noise that just reaches full scale.
    /// It stays between 0 and 1. A value that is not a number is ignored. The
    /// deck index is ignored.
    SetNoiseLevel(f32),
    /// Switch the effect, Low Cut Echo, on or off. Off stops feeding it, and
    /// the repeats already made ring out. The deck index is ignored here and
    /// in the other effect commands.
    SetFx(bool),
    /// Effect depth. `0` is the original alone, `1` the repeats alone. The
    /// original stays whole up to the middle. A value that is not a number is
    /// ignored.
    SetFxDepth(f32),
    /// How much of each repeat of the echo comes back in the next one. `0` is a
    /// single repeat, and it stops at 0.9. A value that is not a number is ignored.
    SetFxFeedback(f32),
    /// Effect length: go this many places along `FX_BEATS`. It stops at the ends.
    StepFxBeats(i8),
    /// Choose what the effect is on. A deck that does not exist is ignored.
    /// Repeats of the channel it leaves ring out.
    SetFxTarget(FxTarget),
    /// How close to a beat a newly set main or hot cue has to be, in seconds, to be
    /// stored on that beat. `0` stores the exact playhead. A value that is not
    /// a number, or below 0, is 0. Through the engine this applies to every
    /// deck. Memory cues and restored cues are never moved.
    SetCueSnap(f64),
    /// Snap settings. Through the engine this applies to every deck.
    SetQuantize(Quantize),
}
