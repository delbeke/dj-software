//! The audio engine. It renders into a caller-supplied buffer, so tests and a
//! future sound-card callback drive it the same way. It does not open devices,
//! sockets, or the database.

mod audio;
mod deck;
mod decode;
mod echo;
mod engine;
mod eq;
mod grid;
mod keylock;
mod limiter;
mod noise;
mod queue;
mod sinc;
mod sweep;
mod sync;

pub use audio::{Audio, CHUNK_FRAMES};
pub use deck::Deck;
pub use decode::{decode, decode_streaming, DecodeError};
// What a caller hands the engine and reads back. The types are messages, so
// they live in `protocol`, where a block that only sends them finds them too.
pub use dj_protocol::{
    crossover, BeatGrid, ColorFx, Command, CueSlot, Division, EqBand, FxTarget, Pad, Quantize, TempoMap,
    SyncMode, HOT_CUES, MEMORY_CUES,
};
pub use echo::FX_BEATS;
pub use engine::Engine;
pub use grid::{phase_error, Playhead};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
