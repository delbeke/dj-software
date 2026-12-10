//! Time stretch that keeps the recorded pitch while the tempo fader moves.
//!
//! Unity tempo does not come through here: the linear reader already keeps
//! pitch when the fader is at 1, and it copies the file exactly. This path is
//! a waveform-similarity overlap-add. It is reset on a seek, and a loop wrap
//! is just another read, so the stretch state survives the join.

const WIN: usize = 1024;
const HOP: usize = WIN / 2;
/// How far, in source frames, a new grain may slide to line its phase up.
const SEARCH: isize = 64;

/// Reused grain buffers. Built with the deck, so the callback does not allocate.
#[derive(Clone)]
pub struct KeyLock {
    window: [f32; WIN],
    /// Windowed second half of the previous grain, waiting for the next one.
    tail: [[f32; 2]; HOP],
    /// Unwindowed second half, which the next grain tries to resemble.
    raw_tail: [[f32; 2]; HOP],
    overlap: [[f32; 2]; HOP],
    hop_at: usize,
    hop_ready: bool,
    primed: bool,
    /// Source frame where the current grain started. The reads for that grain
    /// run ahead of this by the window and the phase search.
    grain_at: Option<f64>,
}

impl KeyLock {
    pub fn new() -> Self {
        let mut window = [0.0; WIN];
        for (index, sample) in window.iter_mut().enumerate() {
            let phase = 2.0 * std::f64::consts::PI * index as f64 / WIN as f64;
            *sample = (0.5 - 0.5 * phase.cos()) as f32;
        }
        Self {
            window,
            tail: [[0.0; 2]; HOP],
            raw_tail: [[0.0; 2]; HOP],
            overlap: [[0.0; 2]; HOP],
            hop_at: 0,
            hop_ready: false,
            primed: false,
            grain_at: None,
        }
    }

    pub fn reset(&mut self) {
        self.tail = [[0.0; 2]; HOP];
        self.raw_tail = [[0.0; 2]; HOP];
        self.overlap = [[0.0; 2]; HOP];
        self.hop_at = 0;
        self.hop_ready = false;
        self.primed = false;
        self.grain_at = None;
    }

    /// Furthest source frame the current grain may have read, including the
    /// phase-search window. Empty before the first grain and after a reset.
    /// A loop edit still past this point has not entered the grain.
    pub fn fed_through(&self) -> Option<f64> {
        self.grain_at
            .map(|at| at + (SEARCH as f64) + (WIN as f64) - 1.0)
    }

    /// Write `output` at the original pitch. `start` is the source frame of
    /// the first sample, and `step` is how far the playhead moves per output
    /// frame. Returns where the playhead ends, before any loop wrap.
    ///
    /// Each grain is read from the deck's playhead at the frame it starts, so
    /// the stretcher has no read head of its own to drift or to miss a loop wrap.
    pub fn render(
        &mut self,
        output: &mut [[f32; 2]],
        start: f64,
        step: f64,
        mut read_at: impl FnMut(f64) -> [f32; 2],
    ) -> f64 {
        for (index, frame) in output.iter_mut().enumerate() {
            if !self.hop_ready {
                self.build_hop(start + step * index as f64, &mut read_at);
            }
            *frame = self.overlap[self.hop_at];
            self.hop_at += 1;
            if self.hop_at >= HOP {
                self.hop_ready = false;
            }
        }
        start + step * output.len() as f64
    }

    fn build_hop(&mut self, at: f64, read_at: &mut impl FnMut(f64) -> [f32; 2]) {
        self.grain_at = Some(at);
        let offset = if self.primed {
            self.search(at, read_at)
        } else {
            0.0
        };
        let mut raw = [[0.0; 2]; WIN];
        for (index, sample) in raw.iter_mut().enumerate() {
            *sample = read_at(at + offset + index as f64);
        }
        for index in 0..HOP {
            let windowed = [
                raw[index][0] * self.window[index],
                raw[index][1] * self.window[index],
            ];
            // The first grain after a reset is heard unwindowed. Hann windows
            // at half overlap sum to one, so this is what a previous grain's
            // tail would have added up to, and the deck starts at full level
            // instead of fading in from silence.
            self.overlap[index] = if self.primed {
                [
                    self.tail[index][0] + windowed[0],
                    self.tail[index][1] + windowed[1],
                ]
            } else {
                raw[index]
            };
            let second = index + HOP;
            self.tail[index] = [
                raw[second][0] * self.window[second],
                raw[second][1] * self.window[second],
            ];
            self.raw_tail[index] = raw[second];
        }
        self.hop_at = 0;
        self.hop_ready = true;
        self.primed = true;
    }

    /// Slide the grain so its start resembles the previous grain's end.
    fn search(&self, at: f64, read_at: &mut impl FnMut(f64) -> [f32; 2]) -> f64 {
        let mut best = 0isize;
        let mut best_score = f64::MIN;
        let mut offset = -SEARCH;
        while offset <= SEARCH {
            let score = self.similarity(at, offset, read_at);
            if score > best_score {
                best_score = score;
                best = offset;
            }
            offset += 4;
        }
        let coarse = best;
        let mut offset = coarse - 3;
        while offset <= coarse + 3 {
            if offset != coarse && (-SEARCH..=SEARCH).contains(&offset) {
                let score = self.similarity(at, offset, read_at);
                if score > best_score {
                    best_score = score;
                    best = offset;
                }
            }
            offset += 1;
        }
        best as f64
    }

    fn similarity(&self, at: f64, offset: isize, read_at: &mut impl FnMut(f64) -> [f32; 2]) -> f64 {
        let mut score = 0.0f64;
        for (index, tail) in self.raw_tail.iter().enumerate() {
            let sample = read_at(at + offset as f64 + index as f64);
            score += sample[0] as f64 * tail[0] as f64;
            score += sample[1] as f64 * tail[1] as f64;
        }
        score
    }
}

impl std::fmt::Debug for KeyLock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("KeyLock")
    }
}
