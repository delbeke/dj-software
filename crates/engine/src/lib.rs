//! The audio engine. It renders into a caller-supplied buffer, so tests and a
//! future sound-card callback drive it the same way. It does not open devices,
//! sockets, or the database.

mod audio;
mod command;
mod deck;
mod engine;
mod eq;
mod grid;
mod keylock;
mod sinc;
mod sync;

pub use audio::{
    decode, decode_streaming, Audio, DecodeError, LoadEpoch, LoadSlot, LoadTicket, CHUNK_FRAMES,
};
pub use command::{Command, CueSlot, EqBand, MEMORY_CUES};
pub use deck::Deck;
pub use dj_protocol::crossover;
pub use engine::Engine;
pub use grid::{matched_tempo, phase_error, BeatGrid, Division, Playhead, Quantize};
pub use sync::SyncMode;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
