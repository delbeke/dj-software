//! Controller mappings. A MIDI message becomes an [`Output`] here, and the
//! engine only sees a [`dj_protocol::Command`]. Lights read the same [`State`]
//! the buttons toggle.

mod file;
pub mod knob;
mod learn;
mod lights;
mod map;
mod midi;
#[cfg(test)]
#[path = "../../engine/tests/solo/mod.rs"]
mod solo;
mod state;
mod takeover;

pub use file::{LightRow, MapFile, Row};
pub use learn::{Control, Kind, Learn};
pub use lights::{Board, Light};
pub use map::{Map, Output, Session};
pub use midi::{parse_midi, MidiMessage};
pub use state::State;
