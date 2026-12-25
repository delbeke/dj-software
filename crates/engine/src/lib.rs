//! The audio engine. It renders into a caller-supplied buffer, so tests and a
//! future sound-card callback drive it the same way. It does not open devices,
//! sockets, or the database.

mod audio;
mod command;
mod deck;
mod decode;
mod echo;
mod engine;
mod eq;
mod grid;
mod keylock;
mod limiter;
mod sinc;
mod sync;

pub use audio::{Audio, CHUNK_FRAMES};
pub use command::{Command, CueSlot, EqBand, FxTarget, Pad, HOT_CUES, MEMORY_CUES};
pub use deck::Deck;
pub use decode::{decode, decode_streaming, DecodeError};
pub use dj_protocol::crossover;
pub use echo::FX_BEATS;
pub use engine::Engine;
pub use grid::{phase_error, BeatGrid, Division, Playhead, Quantize};
pub use sync::SyncMode;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
