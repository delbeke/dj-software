//! Controller mappings. A MIDI message becomes an [`Output`] here, and the
//! engine only sees a [`dj_protocol::Command`]. Lights read the same [`State`]
//! the buttons toggle.

pub mod knob;
mod lights;
mod map;
mod midi;
#[cfg(test)]
#[path = "../../engine/tests/solo/mod.rs"]
mod solo;
mod state;
mod takeover;

pub use lights::{Board, Light};
pub use map::{Map, Output, Session};
pub use midi::{parse_midi, MidiMessage};
pub use state::State;
