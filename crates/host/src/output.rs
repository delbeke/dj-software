//! Sound-card output. The callback owns the deck. Commands arrive through a
//! wait-free queue and are applied at the start of the buffer, before any
//! sample is written. The callback itself allocates nothing.

use dj_engine::{Command, Deck, Engine};
use rtrb::Consumer;

/// A command aimed at one deck. The crossfader, the cue mix, and the master-cue
/// button ignore the deck number.
#[derive(Debug, Clone, Copy)]
pub struct Directed {
    pub deck: u8,
    pub command: Command,
}

/// Stereo frames rendered in one stack buffer. Large enough for a typical
/// WASAPI period, small enough to stay off the heap.
const CHUNK: usize = 256;

/// Drain `commands`, then write `channels` interleaved samples into `data`.
///
/// This is the body of the sound-card callback, split out so tests can run it
/// without opening a device.
pub fn render_callback(
    deck: &mut Deck,
    commands: &mut Consumer<Command>,
    data: &mut [f32],
    channels: u16,
    output_rate: u32,
) {
    while let Ok(command) = commands.pop() {
        deck.apply(command);
    }

    let channels = channels.max(1) as usize;
    if data.len() < channels {
        return;
    }
    let frames = data.len() / channels;
    let mut chunk = [[0.0f32; 2]; CHUNK];
    let mut written = 0;
    while written < frames {
        let count = (frames - written).min(CHUNK);
        deck.process(&mut chunk[..count], output_rate);
        for (offset, frame) in chunk[..count].iter().enumerate() {
            let base = (written + offset) * channels;
            if channels == 1 {
                data[base] = 0.5 * (frame[0] + frame[1]);
            } else {
                data[base] = frame[0];
                data[base + 1] = frame[1];
                for sample in &mut data[base + 2..base + channels] {
                    *sample = 0.0;
                }
            }
        }
        written += count;
    }
}

/// Same chunking as [`render_callback`], for a mix of several decks.
///
/// Channels 1–2 are the master sum. Channels 3–4 are the headphones:
/// `(1 - cue_mix) * channel_cues + cue_mix * gated_master`. The master-cue
/// button gates that master sum, and channel cues are silence until a
/// per-deck cue exists. The button off leaves the pair silent at every knob
/// position. The button on leaves 0 silent, 1 equal to main, and 0.5 half
/// the master. Any channel after the headphone pair stays silent.
pub fn render_engine(
    engine: &mut Engine,
    commands: &mut Consumer<Directed>,
    data: &mut [f32],
    channels: u16,
) {
    while let Ok(message) = commands.pop() {
        engine.apply(message.deck as usize, message.command);
    }
    // Channel cues are silence, so the blend reduces to the gated master
    // scaled by the cue mix.
    let master_amount = if engine.master_cue() {
        engine.cue_mix()
    } else {
        0.0
    };

    let channels = channels.max(1) as usize;
    if data.len() < channels {
        return;
    }
    let frames = data.len() / channels;
    let mut chunk = [[0.0f32; 2]; CHUNK];
    let mut written = 0;
    while written < frames {
        let count = (frames - written).min(CHUNK);
        engine.process(&mut chunk[..count]);
        for (offset, frame) in chunk[..count].iter().enumerate() {
            let base = (written + offset) * channels;
            if channels == 1 {
                data[base] = 0.5 * (frame[0] + frame[1]);
            } else {
                data[base] = frame[0];
                data[base + 1] = frame[1];
                for sample in &mut data[base + 2..base + channels] {
                    *sample = 0.0;
                }
                if channels >= 4 {
                    data[base + 2] = frame[0] * master_amount;
                    data[base + 3] = frame[1] * master_amount;
                }
            }
        }
        written += count;
    }
}
