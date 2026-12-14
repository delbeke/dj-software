//! Messages shared by every block. A block is defined by these messages, not
//! by the language it is written in. The host refuses a peer whose protocol
//! version does not match.

use serde::Serialize;

pub mod crossover;

/// Bump this when a message changes shape in a way an old peer would misread.
pub const PROTOCOL_VERSION: u32 = 1;

/// Where one deck is, for a screen that draws the playhead.
///
/// `position` is a source frame. `speed` is source frames per second, and it
/// is zero while the deck is paused. The screen extrapolates between messages
/// and caps that guess at a tenth of a second.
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
/// the recorded speed and `1.02` is 2% faster. Sync writes it when it engages.
/// A jog, a nudge, or a scratch does not change it.
///
/// `cues` is every cue the deck holds right now, so a cue set on the
/// controller is marked before it reaches the catalogue. The main cue comes
/// first, then the pads, then the memory cues.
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
}

/// One cue on a deck. `kind` is `main`, `hot`, or `memory`. `slot` is the
/// pad or memory slot from 0, and absent on the main cue. `frame` is the
/// exact source frame. `end_frame` is set on a pad that holds a loop: `frame`
/// is its in point and `end_frame` its out point.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CuePoint {
    pub kind: &'static str,
    pub slot: Option<u8>,
    pub frame: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_frame: Option<f64>,
}

/// Both decks, plus a counter that moves only when a deck takes a new file.
///
/// `browse` is every click of the controller's browse knob since the host
/// started, clockwise positive. `loads` counts the load button presses per
/// deck. They are totals, not events, so a screen that misses a message still
/// moves by the right amount: it acts on the change since the last one it saw.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LiveState {
    pub revision: u64,
    pub decks: Vec<DeckState>,
    pub browse: i64,
    pub loads: Vec<u64>,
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
