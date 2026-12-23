//! Sound-card output. The callback owns the deck. Commands arrive through a
//! wait-free queue and are applied at the start of the buffer, before any
//! sample is written. The callback itself allocates nothing.

use dj_engine::{Command, Deck, Engine};
use rtrb::Consumer;

/// A command aimed at one deck. The crossfader, the cue mix, the master-cue
/// button, the effect, and clearing the arm ignore the deck number. Choosing the master
/// uses it as the leader.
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
/// button gates that master sum. The channel-cue sum is every deck whose
/// headphone cue is on, after its EQ and filter and before the fader and the
/// crossfader. With none on, that side is silence, so the button off leaves
/// the pair silent and the button on leaves 0 silent, 1 equal to main, and
/// 0.5 half the master. With a deck cued, the button only silences the master
/// side. Any channel after the headphone pair stays silent.
///
/// Both sums have been through a limiter, so the pair and the main output
/// stay under full scale, and both are 3 ms late.
pub fn render_engine(
    engine: &mut Engine,
    commands: &mut Consumer<Directed>,
    data: &mut [f32],
    channels: u16,
) {
    while let Ok(message) = commands.pop() {
        engine.apply(message.deck as usize, message.command);
    }
    let cue_mix = engine.cue_mix();
    let master_amount = if engine.master_cue() { cue_mix } else { 0.0 };
    let cue_amount = 1.0 - cue_mix;

    let channels = channels.max(1) as usize;
    if data.len() < channels {
        return;
    }
    let frames = data.len() / channels;
    let mut master = [[0.0f32; 2]; CHUNK];
    let mut cue = [[0.0f32; 2]; CHUNK];
    let mut written = 0;
    while written < frames {
        let count = (frames - written).min(CHUNK);
        engine.process_limited(&mut master[..count], &mut cue[..count]);
        for (offset, frame) in master[..count].iter().enumerate() {
            let cued = cue[offset];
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
                    data[base + 2] = cued[0] * cue_amount + frame[0] * master_amount;
                    data[base + 3] = cued[1] * cue_amount + frame[1] * master_amount;
                }
            }
        }
        written += count;
    }
}
