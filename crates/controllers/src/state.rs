//! What the mapping reads back from the engine.
//!
//! A button that toggles needs to know the current value, a knob needs it for
//! soft takeover, and a light shows it. The host publishes these from the
//! callback as one snapshot; a test can answer from a plain struct. Every method
//! has the engine's starting value as its default, so a fake only writes what
//! it cares about.

use dj_protocol::{EqBand, SyncMode};

pub trait State {
    fn playing(&self, _deck: u8) -> bool {
        false
    }

    /// A file is on the deck, from its first decoded chunk, whether or not
    /// its length is known yet.
    fn loaded(&self, _deck: u8) -> bool {
        false
    }

    /// The tempo fader. `1.0` is the recorded speed, not the scratch rate.
    fn tempo(&self, _deck: u8) -> f64 {
        1.0
    }

    /// Counts the tempo changes the fader did not make: sync, or a glide.
    /// When it moves, the fader has to catch the tempo again.
    fn tempo_moves(&self, _deck: u8) -> u64 {
        0
    }

    /// Half the travel of the tempo faders, `0.08` for ±8%. Absent leaves
    /// each fader on the range its own row in the map names.
    fn tempo_range(&self) -> Option<f64> {
        None
    }

    /// Channel fader, `0` to `1`.
    fn gain(&self, _deck: u8) -> f64 {
        1.0
    }

    /// Peak of the deck before its channel fader. `1` is full scale.
    fn level(&self, _deck: u8) -> f64 {
        0.0
    }

    /// The TRIM knob as a gain. `1` is unity.
    fn trim(&self, _deck: u8) -> f64 {
        1.0
    }

    /// The deck is in the channel-cue sum.
    fn headphone_cue(&self, _deck: u8) -> bool {
        false
    }

    fn crossfader(&self) -> f64 {
        0.5
    }

    /// Isolator gain for one band. `1` is unity.
    fn eq(&self, _deck: u8, _band: EqBand) -> f64 {
        1.0
    }

    /// Filter position. `0.5` is bypass.
    fn filter(&self, _deck: u8) -> f64 {
        0.5
    }

    /// The effect on the filter knobs is switched on.
    fn color_fx_on(&self) -> bool {
        true
    }

    /// The effect is switched on.
    fn fx(&self) -> bool {
        false
    }

    /// Effect depth, `0` to `1`.
    fn fx_depth(&self) -> f64 {
        0.5
    }

    /// The master-cue button is on: the master sum reaches the cue mix.
    fn master_cue(&self) -> bool {
        false
    }

    /// Headphone cue mix. `0` is channel cues, `1` is the master.
    fn cue_mix(&self) -> f64 {
        0.0
    }

    /// A loop is on, rolling or latched.
    fn looping(&self, _deck: u8) -> bool {
        false
    }

    /// Length of the active loop in beats. Absent with no loop, or on a deck
    /// without a grid.
    fn loop_beats(&self, _deck: u8) -> Option<f64> {
        None
    }

    /// The playhead sits on the main cue, or CUE is held there and plays.
    fn at_main_cue(&self, _deck: u8) -> bool {
        false
    }

    /// The deck waits to start on the master's next cue.
    fn armed(&self, _deck: u8) -> bool {
        false
    }

    /// Beat sync, which is one state for both decks.
    fn sync(&self) -> SyncMode {
        SyncMode::Off
    }

    /// The pad mode the controller is in on this deck, as the map numbers
    /// its modes. Absent until the map knows it.
    fn pad_mode(&self, _deck: u8) -> Option<u8> {
        None
    }

    /// Pad `slot`, from 0, holds a hot cue.
    fn hot_cue(&self, _deck: u8, _slot: u8) -> bool {
        false
    }
}

/// Two loop lengths are the same pad when they are this close, in beats.
/// A loop set from the grid is exact; rounding a frame count is not.
pub(crate) const SAME_BEATS: f64 = 1e-3;

pub(crate) fn same_beats(a: f64, b: f64) -> bool {
    (a - b).abs() <= SAME_BEATS * b.abs().max(1.0)
}
