//! Messages shared by every block. A block is defined by these messages, not
//! by the language it is written in. The host refuses a peer whose protocol
//! version does not match.

use serde::{Deserialize, Serialize};

mod command;
pub mod crossover;
mod grid;

pub use command::{
    ColorFx, Command, CueSlot, EqBand, FxTarget, Pad, SyncMode, HOT_CUES, MEMORY_CUES,
};
pub use grid::{BeatGrid, Division, Quantize, Stretch, TempoMap};

/// Bump this when a message changes shape in a way an old peer would misread.
pub const PROTOCOL_VERSION: u32 = 1;

/// Where one deck is, for a screen that draws the playhead.
///
/// `position` is a source frame. `speed` is source frames per second, and it
/// is zero while the deck is paused. The position was true at `LiveState::at`.
/// The screen extrapolates from there and caps that guess at 0.3 seconds.
///
/// `slip_position` is the unheard playhead while a slip is running, in the
/// same frames. It is absent otherwise. The screen moves it with `speed` and
/// does not wrap it inside the loop the audible head is held in.
///
/// `loop_in` is a loop in that is waiting for its loop out, in the same
/// frames. It is absent once the loop is on, and `loop_start` holds it then.
///
/// `firing_cue` is the stored cue on this deck that will start the armed
/// deck, in the same frames. It is absent unless this deck is the leader and
/// a cue is still ahead. The screen marks that frame.
///
/// `tempo` is the tempo fader, source seconds per output second: `1.0` is
/// the recorded speed and `1.02` is 2% faster. Sync writes it as well.
/// A jog, a nudge, or a scratch does not change it.
///
/// `cues` is every cue the deck holds right now, so a cue set on the
/// controller is marked before it reaches the catalogue. The main cue comes
/// first, then the pads, then the memory cues.
///
/// `grid` is the grid the deck plays on, which an edit moves before the
/// catalogue has it. On a `flexible` one the tempo changes along the track, and
/// `grid` is the part under the playhead: its BPM, and an origin from which
/// counting beats gives the right numbers in that part. `gliding` is true while its tempo is on its way to
/// another.
///
/// `fader` is where the hardware tempo fader points, `-1` at the slow end and
/// `1` at the fast end. Times `LiveState::tempo_range`, plus one, it is a
/// tempo. It is absent until the controller has reported the fader or it
/// has moved.
///
/// `fader_down` is true while the channel fader is closed, so the deck cannot
/// be heard on the main output. Only then does the host take a `Seek`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeckState {
    pub track_id: Option<i64>,
    pub position: f64,
    pub speed: f64,
    pub playing: bool,
    pub sample_rate: u32,
    pub duration: f64,
    pub tempo: f64,
    pub loop_start: Option<f64>,
    pub loop_end: Option<f64>,
    pub loop_in: Option<f64>,
    pub slip_position: Option<f64>,
    pub firing_cue: Option<f64>,
    pub cues: Vec<CuePoint>,
    pub grid: Option<BeatGrid>,
    pub flexible: bool,
    pub key_lock: bool,
    pub gliding: bool,
    pub fader: Option<f64>,
    pub fader_down: bool,
    pub gain: GainState,
}

/// What is added to a deck before its channel fader, in dB. `auto` brings the
/// track to the common loudness, and is 0 while auto gain is off. `trim` is
/// the TRIM knob, absent when it is fully left and the deck is silent.
/// `measured` is false while the track is not analysed and `auto` is a guess.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct GainState {
    pub auto: Option<f64>,
    pub trim: Option<f64>,
    pub measured: bool,
}

/// One cue on a deck. `kind` is `main`, `hot`, or `memory`. `slot` is the
/// pad or memory slot from 0, and absent on the main cue. `frame` is the
/// exact source frame. `end_frame` is set on a pad that holds a loop: `frame`
/// is its in point and `end_frame` its out point. `auto` is set on a loop
/// that turns on when the playhead reaches it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CuePoint {
    pub kind: &'static str,
    pub slot: Option<u8>,
    pub frame: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_frame: Option<f64>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub auto: bool,
}

/// Both decks, plus a counter that moves only when a deck takes a new file.
///
/// `browse` is every click of the controller's browse knob since the host
/// started, clockwise positive. `browse_presses` counts presses of that knob.
/// `loads` counts the load button presses per
/// deck. They are totals, not events, so a screen that misses a message still
/// moves by the right amount: it acts on the change since the last one it saw.
///
/// `at` is when the sound card asked for the buffer the decks are shown after,
/// and `sent` when the message left. Both are milliseconds on a clock of the
/// host that only a restart sets back. The screen finds the distance to its
/// own clock from `sent`, and then knows when a position was true, however
/// long the message took.
///
/// `master` is the deck that leads the mix, absent until one plays. `sync` is
/// `off`, `semi`, or `on` for both decks.
/// `crossfader` is whether the crossfader is in the mix, not where it stands.
/// `load_lock` is whether a deck that plays refuses another track.
/// `auto_gain` is whether tracks are brought to one loudness. `limit_db` is how
/// far the limiter turns the main output down, falling back over a second.
/// `late` counts the buffers that reached the sound card too late, since the
/// start. `load` is the share of its time the audio callback needs, 1 for all.
/// `tempo_range` is half the travel of the tempo faders: `0.08` is ±8%.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveState {
    pub revision: u64,
    pub at: f64,
    pub sent: f64,
    pub decks: Vec<DeckState>,
    pub browse: i64,
    pub browse_presses: u64,
    pub loads: Vec<u64>,
    pub master: Option<u8>,
    pub sync: SyncMode,
    pub tempo_range: f64,
    pub quantize: Quantize,
    pub color_fx: ColorFxState,
    pub fx: FxState,
    pub crossfader: bool,
    pub load_lock: bool,
    pub auto_gain: bool,
    pub limit_db: f64,
    pub late: u64,
    pub load: f32,
}

/// The effect on the filter knobs. `list` is whether the list to choose from is
/// open, which the controller does and the screen shows.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ColorFxState {
    pub on: bool,
    pub effect: ColorFx,
    pub list: bool,
}

/// The effect, Low Cut Echo. `depth` is 0 for the original alone and 1 for the
/// repeats alone. `beats` is the time between two repeats. `deck` is the
/// channel it is on, and absent on the whole mix.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct FxState {
    pub on: bool,
    pub depth: f64,
    pub beats: f64,
    pub deck: Option<u8>,
}

/// What a key on the autoplay bar asks. A press that comes too late, when
/// autoplay has ended, does nothing.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(tag = "to", rename_all = "camelCase", deny_unknown_fields)]
pub enum AutoplayAsk {
    Play { on: bool },
    Next,
    /// The start of this track, or the track before it in the first seconds.
    Previous,
    /// Whether the playlist starts again at the top.
    Repeat { on: bool },
    /// Whether this track is the last one.
    Stop { on: bool },
    /// Put the bar away after the end.
    Close,
}

/// What the screen asks of the decks: one text frame each, on the socket that
/// carries [`LiveState`]. Values are absolute, so a message that arrives twice
/// changes nothing. An edit names the track it was made for, and is dropped
/// when the deck has moved on to another.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(
    tag = "do",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum Control {
    Quantize {
        snap: Quantize,
    },
    TempoRange {
        range: f64,
    },
    Crossfader {
        on: bool,
    },
    /// Whether a deck that plays refuses another track.
    LoadLock {
        on: bool,
    },
    /// Whether tracks are brought to one loudness. A deck that plays follows
    /// once it stops.
    AutoGain {
        on: bool,
    },
    Autoplay {
        ask: AutoplayAsk,
    },
    /// Start the deck, or pause it.
    Play {
        deck: u8,
        track_id: i64,
        on: bool,
    },
    /// Go to the main cue and pause there.
    ReturnToCue {
        deck: u8,
        track_id: i64,
    },
    /// Jump to a stored cue. A playing deck plays on from it.
    JumpCue {
        deck: u8,
        track_id: i64,
        mark: CueSlot,
    },
    /// A loop of this many beats from the playhead. Without beats the loop
    /// that is on ends.
    BeatLoop {
        deck: u8,
        track_id: i64,
        beats: Option<f64>,
    },
    /// Move the playhead to `frame`. Dropped unless the channel fader is down.
    /// One that was `chosen` from a menu is no stray click, so there a paused
    /// deck is enough.
    Seek {
        deck: u8,
        track_id: i64,
        frame: f64,
        #[serde(default)]
        chosen: bool,
    },
    KeyLock {
        deck: u8,
        on: bool,
    },
    Master {
        deck: u8,
    },
    /// Move the tempo to `tempo` over `beats`. No beats is at once.
    Glide {
        deck: u8,
        tempo: f64,
        beats: f64,
    },
    StopGlide {
        deck: u8,
    },
    /// The whole grid. Without one the deck has no grid. On a track whose tempo
    /// changes this puts one tempo in its place.
    Grid {
        deck: u8,
        track_id: i64,
        grid: Option<BeatGrid>,
    },
    /// Give a track back the changing tempo that a `Grid` took from it since it
    /// was loaded.
    FollowTempos {
        deck: u8,
        track_id: i64,
    },
    /// Put a mark. An `end_frame` makes a pad hold a loop.
    Mark {
        deck: u8,
        track_id: i64,
        mark: CueSlot,
        frame: f64,
        #[serde(default)]
        end_frame: Option<f64>,
        #[serde(default)]
        auto: bool,
    },
    ClearMark {
        deck: u8,
        track_id: i64,
        mark: CueSlot,
    },
}

/// What a block is. Sent in the handshake so the host knows which role the
/// peer is taking over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockKind {
    Host,
    Engine,
    Library,
    Analyser,
    Controllers,
    Show,
    Ui,
}

/// First message in either direction. In-process blocks use the same struct
/// as external ones, so the check is identical.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Handshake {
    pub version: u32,
    pub block: BlockKind,
}

impl Handshake {
    pub fn new(block: BlockKind) -> Self {
        Self {
            version: PROTOCOL_VERSION,
            block,
        }
    }

    /// Two peers can talk when they speak the same version. The role is not
    /// part of compatibility: a library does not have to be the same kind as
    /// the engine it answers.
    pub fn is_compatible(self, other: Handshake) -> bool {
        self.version == other.version
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_peer_on_the_same_version_is_accepted() {
        let host = Handshake::new(BlockKind::Host);
        let library = Handshake::new(BlockKind::Library);
        assert!(host.is_compatible(library));
    }

    #[test]
    fn a_peer_on_another_version_is_refused() {
        let host = Handshake::new(BlockKind::Host);
        let old = Handshake {
            version: PROTOCOL_VERSION + 1,
            block: BlockKind::Analyser,
        };
        assert!(!host.is_compatible(old));
    }
}
