//! Band-limited reads between source frames.
//!
//! A straight line between two frames dulls the top octave and folds it back
//! as noise. This weighs the 32 frames around the point instead.

use std::f64::consts::PI;

/// Frames on each side of the point.
pub(crate) const HALF: usize = 16;
pub(crate) const TAPS: usize = 2 * HALF;
/// Stored points between two frames. 44.1 kHz on a 48 kHz card steps by
/// 147/160 of a frame, so a read on this grid needs no blend between rows.
const PHASES: usize = 320;
/// The same, for a caller that wants to land on it.
pub(crate) const GRID: f64 = PHASES as f64;
/// Pass band as a share of the lower of the two rates.
const PASS: f64 = 0.96;

/// Frames a read of `len` points at `step` needs around its start.
pub(crate) fn frames_needed(len: usize, step: f64) -> usize {
    (len as f64 * step).ceil() as usize + TAPS + 2
}

#[derive(Debug, Clone)]
pub(crate) struct Sinc {
    /// One row of weights per phase, and one more so the last can blend.
    /// Each weight is there twice, for the left and the right channel.
    rows: Vec<[[f32; 2]; TAPS]>,
    window: Vec<[f32; TAPS]>,
    /// Source frames per output frame the rows were cut for. Above 1 the
    /// rows also keep out what the output rate cannot hold.
    step: f64,
}

impl Sinc {
    pub(crate) fn new() -> Self {
        let window = (0..=PHASES)
            .map(|phase| std::array::from_fn(|tap| kaiser(distance(phase, tap)) as f32))
            .collect();
        let mut sinc = Self {
            rows: vec![[[0.0; 2]; TAPS]; PHASES + 1],
            window,
            step: 0.0,
        };
        sinc.tune(1.0);
        sinc
    }

    /// Cut the rows for `step` source frames per output frame. Does nothing
    /// when they already fit, and never allocates.
    pub(crate) fn tune(&mut self, step: f64) {
        let step = step.max(1.0);
        if (step - self.step).abs() < 1e-9 {
            return;
        }
        self.step = step;
        let cutoff = PASS / step;
        for (phase, (row, window)) in self.rows.iter_mut().zip(&self.window).enumerate() {
            for (tap, (weight, window)) in row.iter_mut().zip(window).enumerate() {
                *weight = [sinc(distance(phase, tap) * cutoff) as f32 * window; 2];
            }
            let total: f32 = row.iter().map(|weight| weight[0]).sum();
            for weight in row.iter_mut() {
                *weight = [weight[0] / total; 2];
            }
        }
    }

    /// The point `at`, which is not negative, where `raw[HALF - 1]` is frame
    /// 0. Silence when `raw` does not reach around it. A point on a frame is
    /// that frame.
    pub(crate) fn at(&self, raw: &[[f32; 2]], at: f64) -> [f32; 2] {
        // A cast truncates, and `floor` is a slow call on a plain x86 build.
        let whole = at as usize;
        let Some(raw) = raw.get(whole..).and_then(|rest| rest.first_chunk::<TAPS>()) else {
            return [0.0; 2];
        };
        self.blend(raw, at - whole as f64)
    }

    /// The point `fraction` of a frame past `raw[HALF - 1]`.
    pub(crate) fn blend(&self, raw: &[[f32; 2]; TAPS], fraction: f64) -> [f32; 2] {
        let phase = fraction * GRID;
        let row = (phase + 0.5) as usize;
        if (phase - row as f64).abs() < 1e-3 {
            if self.step == 1.0 && row == 0 {
                return raw[HALF - 1];
            }
            if self.step == 1.0 && row == PHASES {
                return raw[HALF];
            }
            return weigh(raw, &self.rows[row]);
        }
        let low = phase as usize;
        let along = (phase - low as f64) as f32;
        let a = weigh(raw, &self.rows[low]);
        let b = weigh(raw, &self.rows[low + 1]);
        [a[0] + (b[0] - a[0]) * along, a[1] + (b[1] - a[1]) * along]
    }
}

/// Frames from the point at `phase` to the frame under `tap`.
fn distance(phase: usize, tap: usize) -> f64 {
    tap as f64 - (HALF as f64 - 1.0) - phase as f64 / GRID
}

fn weigh(raw: &[[f32; 2]; TAPS], row: &[[f32; 2]; TAPS]) -> [f32; 2] {
    // Four frames at a time, so the compiler can use wide registers.
    let mut sums = [0.0f32; 8];
    let raw = raw.as_flattened().chunks_exact(8);
    for (frames, weights) in raw.zip(row.as_flattened().chunks_exact(8)) {
        for lane in 0..8 {
            sums[lane] += frames[lane] * weights[lane];
        }
    }
    [
        sums[0] + sums[2] + sums[4] + sums[6],
        sums[1] + sums[3] + sums[5] + sums[7],
    ]
}

fn sinc(x: f64) -> f64 {
    if x.abs() < 1e-9 {
        return 1.0;
    }
    (x * PI).sin() / (x * PI)
}

/// Kaiser window, which reaches 0 at [`HALF`] frames from the point.
fn kaiser(distance: f64) -> f64 {
    const BETA: f64 = 8.0;
    let x = distance / HALF as f64;
    if x.abs() >= 1.0 {
        return 0.0;
    }
    bessel(BETA * (1.0 - x * x).sqrt()) / bessel(BETA)
}

fn bessel(x: f64) -> f64 {
    let quarter = x * x / 4.0;
    let mut term = 1.0;
    let mut total = 1.0;
    for k in 1..40 {
        term *= quarter / f64::from(k * k);
        total += term;
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 44.1 kHz on a 48 kHz card. The straight line this replaced lost more
    /// than a decibel here and left images 20 dB down.
    #[test]
    fn a_high_tone_survives_the_resample() {
        let sinc = Sinc::new();
        let wave = |at: f64| (2.0 * PI * 12_000.0 * at / 44_100.0).sin();
        let raw: Vec<[f32; 2]> = (0..4_000)
            .map(|i| [wave(i as f64 - (HALF as f64 - 1.0)) as f32; 2])
            .collect();
        for step in [147.0 / 160.0, 0.973] {
            let worst = (0..4_000)
                .map(|i| i as f64 * step)
                .map(|at| (f64::from(sinc.at(&raw, at)[0]) - wave(at)).abs())
                .fold(0.0, f64::max);
            assert!(worst < 0.001, "step {step} is off by {worst}");
        }
    }

    #[test]
    fn a_point_on_a_frame_is_that_frame() {
        let sinc = Sinc::new();
        let raw: Vec<[f32; 2]> = (0..64).map(|i| [i as f32 * 0.37, -(i as f32)]).collect();
        assert_eq!(sinc.at(&raw, 5.0), raw[5 + HALF - 1]);
    }
}
