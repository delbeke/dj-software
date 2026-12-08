//! Instructions for a deck. The sound-card thread applies these; everyone
//! else only pushes them onto a queue. Keeping the enum `Copy` means the
//! queue never allocates.

/// One change to apply at the start of the next audio buffer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Command {
    Play,
    Pause,
    /// Jump to this position in source frames.
    SeekFrames(f64),
    /// Source seconds per output second. `1.0` is the recorded speed.
    SetTempo(f64),
}
