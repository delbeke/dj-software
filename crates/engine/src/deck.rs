//! One deck. Playback position, tempo, and loop live here. Pitch lock is not
//! here yet: tempo currently changes pitch as well, the way a turntable does.
//! The stretcher will split those later.

use crate::audio::Audio;
use crate::command::Command;

/// How long the loop join is crossfaded, in seconds. Long enough to hide a
/// splice, short enough that a one-beat loop still has a clean middle.
const LOOP_FADE_SECONDS: f64 = 0.006;

/// A playing deck. `process` fills an output buffer and is the only way audio
/// leaves. It allocates nothing, so the same call can later run on the
/// sound-card callback.
#[derive(Debug, Default)]
pub struct Deck {
    audio: Option<Audio>,
    /// Position in source frames. Fractional because tempo is not always 1.
    position: f64,
    /// Source seconds per output second. 1 plays as recorded, 2 plays an
    /// octave up until key lock exists.
    tempo: f64,
    playing: bool,
    /// Inclusive start, exclusive end, in source frames.
    loop_region: Option<(f64, f64)>,
}

impl Deck {
    pub fn new() -> Self {
        Self {
            tempo: 1.0,
            ..Self::default()
        }
    }

    pub fn load(&mut self, audio: Audio) {
        self.audio = Some(audio);
        self.position = 0.0;
        self.playing = false;
        self.loop_region = None;
    }

    /// Apply a command from the audio thread. Callers outside that thread
    /// enqueue the command instead of calling this.
    pub fn apply(&mut self, command: Command) {
        match command {
            Command::Play => self.play(),
            Command::Pause => self.pause(),
            Command::SeekFrames(frames) => self.seek_frames(frames),
            Command::SetTempo(tempo) => self.set_tempo(tempo),
        }
    }

    pub fn play(&mut self) {
        self.playing = self.audio.is_some();
    }

    pub fn pause(&mut self) {
        self.playing = false;
    }

    pub fn is_playing(&self) -> bool {
        self.playing
    }

    pub fn set_tempo(&mut self, tempo: f64) {
        self.tempo = if tempo.is_finite() {
            tempo.max(0.0)
        } else {
            0.0
        };
    }

    pub fn tempo(&self) -> f64 {
        self.tempo
    }

    pub fn position_frames(&self) -> f64 {
        self.position
    }

    /// A seek that lands outside the active loop clears it. The loop should
    /// not drag the playhead back after the user jumped past it.
    pub fn seek_frames(&mut self, frames: f64) {
        let end = self.duration_frames();
        self.position = if frames.is_finite() {
            frames.clamp(0.0, end)
        } else {
            0.0
        };
        if let Some((start, loop_end)) = self.loop_region {
            if self.position < start || self.position >= loop_end {
                self.loop_region = None;
            }
        }
    }

    /// Loop from `start` up to (not including) `end`, in source frames.
    /// Returns false and changes nothing when the range is empty or outside
    /// the track.
    pub fn set_loop(&mut self, start: f64, end: f64) -> bool {
        let duration = self.duration_frames();
        if !start.is_finite() || !end.is_finite() || end <= start || start < 0.0 || end > duration {
            return false;
        }
        self.loop_region = Some((start, end));
        if self.position >= end || self.position < start {
            self.position = start;
        }
        true
    }

    pub fn clear_loop(&mut self) {
        self.loop_region = None;
    }

    pub fn loop_region(&self) -> Option<(f64, f64)> {
        self.loop_region
    }

    pub fn duration_frames(&self) -> f64 {
        self.audio
            .as_ref()
            .map(Audio::duration_frames)
            .unwrap_or(0.0)
    }

    /// Fill `output` with the next chunk of stereo audio at `output_rate`.
    /// One frame is one `[left, right]` pair.
    pub fn process(&mut self, output: &mut [[f32; 2]], output_rate: u32) {
        if !self.playing || output_rate == 0 {
            output.fill([0.0, 0.0]);
            return;
        }
        let Some(audio) = self.audio.as_ref() else {
            output.fill([0.0, 0.0]);
            self.playing = false;
            return;
        };
        if audio.frames.is_empty() || audio.sample_rate == 0 {
            output.fill([0.0, 0.0]);
            self.playing = false;
            return;
        }

        let step = self.tempo * (audio.sample_rate as f64 / output_rate as f64);
        let loop_region = self.loop_region;
        for frame in output.iter_mut() {
            if !self.playing {
                *frame = [0.0, 0.0];
                continue;
            }
            // The borrow of the audio ends before the playhead moves, so the
            // wrap can update the deck.
            *frame = read(self.audio.as_ref().unwrap(), self.position, loop_region);
            self.position += step;
            self.wrap_or_stop();
        }
    }

    fn wrap_or_stop(&mut self) {
        if let Some((start, end)) = self.loop_region {
            let len = end - start;
            if len > 0.0 && self.position >= end {
                let past = self.position - end;
                self.position = start + past.rem_euclid(len);
            }
            return;
        }
        if self.position >= self.duration_frames() {
            self.position = self.duration_frames();
            self.playing = false;
        }
    }
}

/// Read one stereo frame at `position`. Inside a loop, the first few
/// milliseconds of each lap blend in the audio that sits just past the out
/// point, so the join is a crossfade instead of a splice.
fn read(audio: &Audio, position: f64, loop_region: Option<(f64, f64)>) -> [f32; 2] {
    let Some((start, end)) = loop_region else {
        return read_linear(audio, position);
    };
    let len = end - start;
    if len <= 0.0 {
        return read_linear(audio, position);
    }
    let rel = (position - start).rem_euclid(len);
    let fade = (LOOP_FADE_SECONDS * audio.sample_rate as f64).min(len / 2.0);
    let head = read_linear(audio, start + rel);
    if fade > 0.0 && rel < fade {
        // t = 0 on the sample after the wrap, so that sample equals the audio
        // at the out point. t = 1 hands over to the loop head.
        let t = (rel / fade) as f32;
        let continued = read_linear(audio, end + rel);
        lerp(continued, head, t)
    } else {
        head
    }
}

fn read_linear(audio: &Audio, position: f64) -> [f32; 2] {
    let frames = &audio.frames;
    let last = frames.len() - 1;
    if position <= 0.0 {
        return frames[0];
    }
    if position >= last as f64 {
        return frames[last];
    }
    let index = position.floor() as usize;
    let fraction = (position - index as f64) as f32;
    lerp(frames[index], frames[index + 1], fraction)
}

fn lerp(a: [f32; 2], b: [f32; 2], t: f32) -> [f32; 2] {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]
}
