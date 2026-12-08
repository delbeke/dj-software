//! The audio engine. It renders into a caller-supplied buffer, so tests and a
//! future sound-card callback drive it the same way. It does not open devices,
//! sockets, or the database.

mod audio;
mod command;
mod deck;

pub use audio::{decode, Audio, DecodeError};
pub use command::Command;
pub use deck::Deck;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
