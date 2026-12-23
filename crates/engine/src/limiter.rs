//! The last stage before the sound card. It keeps the mix under full scale.
//!
//! The sound is held back by [`LOOKAHEAD_SECONDS`], so the gain is already down
//! when a peak comes out and nothing is clipped. Each frame asks for the gain
//! that brings it to [`CEILING`]. The lowest request in the window is held,
//! let go slowly, and averaged over the same window. The average is a smooth
//! ramp, and it can never be above the request of the frame that leaves.
//!
//! Both channels get the same gain, so the stereo image does not move. A mix
//! under the ceiling comes out unchanged, only later.

/// 1 dB under full scale. The wave between two samples can be higher than both.
pub(crate) const CEILING: f32 = 0.891_250_9;

const LOOKAHEAD_SECONDS: f64 = 0.003;
/// Slow next to a bass cycle, so a held bass note is turned down, not bent.
const RELEASE_SECONDS: f64 = 0.2;
/// How slowly the reported reduction falls, so a screen can show it.
const METER_SECONDS: f64 = 1.0;
/// The release ends here instead of creeping towards 1 for ever.
const OPEN: f64 = 0.999_99;

pub(crate) struct Limiter {
    /// The sound on its way out. As long as the window.
    held: Vec<[f32; 2]>,
    /// The released gain of each frame in the window.
    gains: Vec<f32>,
    sum: f64,
    /// Entries of `gains` below 1. With none the sound passes untouched.
    closed: usize,
    /// Rising requests and the frame each was made at, a ring. The first is
    /// the lowest in the window.
    asked: Vec<(u64, f32)>,
    first: usize,
    count: usize,
    frame: u64,
    /// Wide, because the last steps towards 1 are too small for an `f32`.
    gain: f64,
    release: f64,
    meter: f64,
    meter_release: f64,
}

impl Limiter {
    /// Allocates, so it belongs off the callback.
    pub(crate) fn new(rate: u32) -> Self {
        let rate = f64::from(rate.max(1));
        let window = ((rate * LOOKAHEAD_SECONDS) as usize).max(1);
        let share = |seconds: f64| 1.0 - (-1.0 / (rate * seconds)).exp();
        Self {
            held: vec![[0.0; 2]; window],
            gains: vec![1.0; window],
            sum: window as f64,
            closed: 0,
            asked: vec![(0, 1.0); window],
            first: 0,
            count: 0,
            frame: 0,
            gain: 1.0,
            release: share(RELEASE_SECONDS),
            meter: 1.0,
            meter_release: share(METER_SECONDS),
        }
    }

    #[cfg(test)]
    /// Frames between a sound going in and coming out.
    pub(crate) fn delay(&self) -> usize {
        self.held.len() - 1
    }

    /// The gain the mix was turned down to, falling back to 1 over a second.
    pub(crate) fn meter(&self) -> f32 {
        self.meter as f32
    }

    pub(crate) fn process(&mut self, buffer: &mut [[f32; 2]]) {
        for frame in buffer {
            *frame = self.next(*frame);
        }
    }

    fn next(&mut self, sound: [f32; 2]) -> [f32; 2] {
        let window = self.held.len();
        // A broken sample would stay in the running sum for good.
        let sound = sound.map(|sample| if sample.is_finite() { sample } else { 0.0 });
        let peak = sound[0].abs().max(sound[1].abs());
        let request = if peak > CEILING { CEILING / peak } else { 1.0 };
        let lowest = self.lowest(request);

        let mut gain = self.gain + (1.0 - self.gain) * self.release;
        if gain > OPEN {
            gain = 1.0;
        }
        self.gain = gain.min(f64::from(lowest));
        // Rounded down, so the average stays under the request.
        let released = self.gain as f32;
        let released = if f64::from(released) > self.gain { released.next_down() } else { released };

        let at = (self.frame % window as u64) as usize;
        let leaving = std::mem::replace(&mut self.gains[at], released);
        self.closed += usize::from(released < 1.0);
        self.closed -= usize::from(leaving < 1.0);
        self.held[at] = sound;
        self.frame += 1;
        let out = self.held[(at + 1) % window];

        self.meter += (1.0 - self.meter) * self.meter_release;
        if self.closed == 0 {
            self.sum = window as f64;
            return out;
        }
        self.sum += f64::from(released) - f64::from(leaving);
        let gain = self.sum / window as f64;
        self.meter = self.meter.min(gain);
        let gain = gain as f32;
        // Only rounding is left for the clamp to catch.
        out.map(|sample| (sample * gain).clamp(-CEILING, CEILING))
    }

    /// The lowest request in the window that ends with this one.
    fn lowest(&mut self, request: f32) -> f32 {
        let window = self.asked.len();
        if self.count > 0 && self.asked[self.first].0 + window as u64 <= self.frame {
            self.first = (self.first + 1) % window;
            self.count -= 1;
        }
        while self.count > 0 {
            let last = (self.first + self.count - 1) % window;
            if self.asked[last].1 < request {
                break;
            }
            self.count -= 1;
        }
        self.asked[(self.first + self.count) % window] = (self.frame, request);
        self.count += 1;
        self.asked[self.first].1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    fn sine(hz: f64, level: f32, frames: usize) -> Vec<[f32; 2]> {
        (0..frames)
            .map(|i| {
                let turn = std::f64::consts::TAU * hz * i as f64 / f64::from(RATE);
                [turn.sin() as f32 * level; 2]
            })
            .collect()
    }

    fn peak(frames: &[[f32; 2]]) -> f32 {
        frames.iter().flatten().fold(0.0, |top, s| top.max(s.abs()))
    }

    #[test]
    fn a_mix_under_the_ceiling_is_only_later() {
        let input = sine(440.0, 0.89, 9_600);
        let mut output = input.clone();
        let mut limiter = Limiter::new(RATE);
        limiter.process(&mut output);
        let delay = limiter.delay();
        assert_eq!(delay, 143);
        assert_eq!(output[delay..], input[..input.len() - delay]);
        assert!(output[..delay].iter().all(|frame| *frame == [0.0; 2]));
        assert_eq!(limiter.meter(), 1.0);
    }

    #[test]
    fn nothing_passes_the_ceiling() {
        // A deterministic mess: noise whose level jumps, and lone spikes.
        let mut seed = 7u32;
        let mut noise = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / (1 << 23) as f32 - 1.0
        };
        let mut output: Vec<[f32; 2]> = (0..96_000)
            .map(|i| {
                let level = [0.2, 6.0, 1.0, 2.5][(i / 1_700) % 4];
                let spike = if i % 5_003 == 0 { 20.0 } else { 0.0 };
                [noise() * level + spike, noise() * level]
            })
            .collect();
        Limiter::new(RATE).process(&mut output);
        assert!(peak(&output) <= CEILING, "{}", peak(&output));
    }

    #[test]
    fn a_held_bass_note_is_turned_down_and_not_bent() {
        let mut output = sine(50.0, 1.8, 96_000);
        Limiter::new(RATE).process(&mut output);
        // The part of the last second that is not the 50 Hz sine.
        let tail = &output[48_000..];
        let (mut a, mut b, mut power) = (0.0f64, 0.0f64, 0.0f64);
        for (i, frame) in tail.iter().enumerate() {
            let turn = std::f64::consts::TAU * 50.0 * i as f64 / f64::from(RATE);
            let sample = f64::from(frame[0]);
            a += sample * turn.sin();
            b += sample * turn.cos();
            power += sample * sample;
        }
        let pure = 2.0 * (a * a + b * b) / tail.len() as f64;
        let bent = 10.0 * ((power - pure) / pure).log10();
        assert!(bent < -30.0, "{bent:.1} dB");
    }

    #[test]
    fn it_opens_again_exactly() {
        let mut limiter = Limiter::new(RATE);
        limiter.process(&mut sine(100.0, 3.0, 4_800));
        assert!(limiter.meter() < 0.4);
        limiter.process(&mut vec![[0.0; 2]; 48_000 * 4]);
        let input = sine(440.0, 0.5, 4_800);
        let mut output = input.clone();
        limiter.process(&mut output);
        let delay = limiter.delay();
        assert_eq!(output[delay..], input[..input.len() - delay]);
    }

    #[test]
    fn a_broken_sample_does_not_stay() {
        let mut limiter = Limiter::new(RATE);
        limiter.process(&mut [[f32::NAN, f32::INFINITY]; 10]);
        let mut output = sine(440.0, 2.0, 4_800);
        limiter.process(&mut output);
        assert!(output.iter().flatten().all(|sample| sample.is_finite()));
        assert!(peak(&output) > 0.5);
    }
}
