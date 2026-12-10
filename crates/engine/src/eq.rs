//! Per-deck isolator and filter.
//!
//! The isolator is a Linkwitz–Riley split at [`crate::crossover::LOW_HZ`] and
//! [`crate::crossover::HIGH_HZ`]. Those two numbers are the only pair: the
//! coloured waveform measures the same bands later, so a colour on screen is
//! the band this EQ turns down. A gain of 0 removes that band. All three
//! gains at 1 skip the filters, so a flat EQ plays the file back unchanged.
//!
//! The low band is passed through the high split's allpass. Low, mid, and
//! high then add back to a flat signal when every gain is 1.
//!
//! The filter is a second control. The centre bypasses it. Toward 0 it
//! becomes a low-pass and the cutoff falls. Toward 1 it becomes a high-pass
//! and the cutoff rises. It is a second-order Butterworth, so a sine past
//! the cutoff falls and does not peak.

use crate::command::EqBand;
use crate::crossover::{HIGH_HZ, LOW_HZ};

/// Half-travel (0 at the centre, 1 at either end) that stays dry, and the
/// further half-travel over which the filter fades in. A few percent of the
/// throw around the centre leaves the file untouched.
const FILTER_FADE: f32 = 0.04;

/// Low-pass cutoff at the centre side of the sweep, and at a fully closed knob.
const LP_OPEN_HZ: f32 = 20_000.0;
const LP_CLOSED_HZ: f32 = 120.0;
/// High-pass cutoff at the centre side of the sweep, and at a fully closed knob.
const HP_OPEN_HZ: f32 = 40.0;
const HP_CLOSED_HZ: f32 = 10_000.0;

#[derive(Debug, Clone, Copy, PartialEq)]
struct Coeffs {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
}

impl Coeffs {
    fn wire() -> Self {
        Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Biquad {
    coeffs: Coeffs,
    z1: f32,
    z2: f32,
}

impl Biquad {
    fn new() -> Self {
        Self {
            coeffs: Coeffs::wire(),
            z1: 0.0,
            z2: 0.0,
        }
    }

    fn set(&mut self, coeffs: Coeffs) {
        self.coeffs = coeffs;
    }

    fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }

    fn process(&mut self, x: f32) -> f32 {
        let y = self.coeffs.b0 * x + self.z1;
        self.z1 = self.coeffs.b1 * x - self.coeffs.a1 * y + self.z2;
        self.z2 = self.coeffs.b2 * x - self.coeffs.a2 * y;
        y
    }
}

/// One Linkwitz–Riley split: two Butterworth low-passes and two high-passes.
#[derive(Debug, Clone, Copy)]
struct Split {
    lp: [Biquad; 2],
    hp: [Biquad; 2],
}

impl Split {
    fn new() -> Self {
        Self {
            lp: [Biquad::new(); 2],
            hp: [Biquad::new(); 2],
        }
    }

    fn design(&mut self, hz: f32, rate: f32) {
        let low = lowpass(hz, rate);
        let high = highpass(hz, rate);
        for stage in &mut self.lp {
            stage.set(low);
        }
        for stage in &mut self.hp {
            stage.set(high);
        }
    }

    fn process(&mut self, x: f32) -> (f32, f32) {
        let mut low = x;
        let mut high = x;
        for stage in &mut self.lp {
            low = stage.process(low);
        }
        for stage in &mut self.hp {
            high = stage.process(high);
        }
        (low, high)
    }

    fn reset(&mut self) {
        for stage in &mut self.lp {
            stage.reset();
        }
        for stage in &mut self.hp {
            stage.reset();
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum Slope {
    Lowpass,
    Highpass,
}

#[derive(Debug, Clone, Copy)]
struct Channel {
    low: Split,
    high: Split,
    /// Phase of the high split, applied to the low band so the three bands sum flat.
    align: Biquad,
    filter: Biquad,
}

impl Channel {
    fn new() -> Self {
        Self {
            low: Split::new(),
            high: Split::new(),
            align: Biquad::new(),
            filter: Biquad::new(),
        }
    }

    fn design_crossover(&mut self, rate: f32) {
        self.low.design(LOW_HZ, rate);
        self.high.design(HIGH_HZ, rate);
        self.align.set(allpass(HIGH_HZ, rate));
    }

    fn design_filter(&mut self, slope: Slope, cutoff: f32, rate: f32) {
        let coeffs = match slope {
            Slope::Lowpass => lowpass(cutoff, rate),
            Slope::Highpass => highpass(cutoff, rate),
        };
        self.filter.set(coeffs);
    }

    fn isolate(&mut self, x: f32, low: f32, mid: f32, high: f32) -> f32 {
        let (low_band, rest) = self.low.process(x);
        let (mid_band, high_band) = self.high.process(rest);
        let low_band = self.align.process(low_band);
        low_band * low + mid_band * mid + high_band * high
    }

    fn reset(&mut self) {
        self.low.reset();
        self.high.reset();
        self.align.reset();
        self.filter.reset();
    }
}

/// EQ and filter for one deck. The state is built with the deck, so applying
/// it on the callback does not allocate.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Tone {
    left: Channel,
    right: Channel,
    rate: u32,
    low: f32,
    mid: f32,
    high: f32,
    filter: f32,
    filter_ready: bool,
}

impl Tone {
    pub(crate) fn new() -> Self {
        Self {
            left: Channel::new(),
            right: Channel::new(),
            rate: 0,
            low: 1.0,
            mid: 1.0,
            high: 1.0,
            filter: 0.5,
            filter_ready: false,
        }
    }

    /// Drop filter memory from the previous file. The knob positions stay.
    pub(crate) fn reset_state(&mut self) {
        self.left.reset();
        self.right.reset();
        self.rate = 0;
        self.filter_ready = false;
    }

    pub(crate) fn set_eq(&mut self, band: EqBand, gain: f32) {
        if !gain.is_finite() {
            return;
        }
        let gain = gain.max(0.0);
        match band {
            EqBand::Low => self.low = gain,
            EqBand::Mid => self.mid = gain,
            EqBand::High => self.high = gain,
        }
    }

    pub(crate) fn eq(&self, band: EqBand) -> f32 {
        match band {
            EqBand::Low => self.low,
            EqBand::Mid => self.mid,
            EqBand::High => self.high,
        }
    }

    pub(crate) fn set_filter(&mut self, position: f32) {
        if !position.is_finite() {
            return;
        }
        let position = position.clamp(0.0, 1.0);
        if position != self.filter {
            self.filter = position;
            self.filter_ready = false;
        }
    }

    pub(crate) fn filter(&self) -> f32 {
        self.filter
    }

    /// Let the filter memory die while the deck is silent. The samples are
    /// discarded: a paused deck stays silent, and the next play does not
    /// inherit a stored ring from the previous one.
    pub(crate) fn drain(&mut self, frames: usize, rate: u32) {
        if rate == 0 || frames == 0 || self.is_bypassed() {
            return;
        }
        let mut chunk = [[0.0f32; 2]; 32];
        let mut left = frames;
        while left > 0 {
            let count = left.min(chunk.len());
            chunk[..count].fill([0.0, 0.0]);
            self.apply(&mut chunk[..count], rate);
            left -= count;
        }
    }

    /// Shape `output` in place. A flat EQ and a centred filter return without
    /// writing, so those samples stay identical to the file.
    pub(crate) fn apply(&mut self, output: &mut [[f32; 2]], rate: u32) {
        if rate == 0 || output.is_empty() || self.is_bypassed() {
            return;
        }
        let flat = self.low == 1.0 && self.mid == 1.0 && self.high == 1.0;
        let wet = filter_wet(self.filter);
        self.ensure_crossover(rate);
        if wet == 0.0 {
            self.left.filter.reset();
            self.right.filter.reset();
        } else if !self.filter_ready {
            self.design_filter();
            self.filter_ready = true;
        }
        let low = self.low;
        let mid = self.mid;
        let high = self.high;
        for frame in output.iter_mut() {
            if !flat {
                frame[0] = self.left.isolate(frame[0], low, mid, high);
                frame[1] = self.right.isolate(frame[1], low, mid, high);
            }
            if wet > 0.0 {
                let left = frame[0];
                let right = frame[1];
                let filtered_left = self.left.filter.process(left);
                let filtered_right = self.right.filter.process(right);
                frame[0] = left + (filtered_left - left) * wet;
                frame[1] = right + (filtered_right - right) * wet;
            }
        }
    }

    fn is_bypassed(&self) -> bool {
        self.low == 1.0 && self.mid == 1.0 && self.high == 1.0 && filter_wet(self.filter) == 0.0
    }

    fn ensure_crossover(&mut self, rate: u32) {
        if self.rate == rate {
            return;
        }
        let hz = rate as f32;
        self.left.design_crossover(hz);
        self.right.design_crossover(hz);
        self.rate = rate;
        self.filter_ready = false;
    }

    fn design_filter(&mut self) {
        let rate = self.rate as f32;
        let (slope, cutoff) = filter_shape(self.filter);
        self.left.design_filter(slope, cutoff, rate);
        self.right.design_filter(slope, cutoff, rate);
    }
}

fn filter_wet(position: f32) -> f32 {
    let travel = (position - 0.5).abs() * 2.0;
    ((travel - FILTER_FADE) / FILTER_FADE).clamp(0.0, 1.0)
}

fn filter_shape(position: f32) -> (Slope, f32) {
    if position < 0.5 {
        let t = (0.5 - position) / 0.5;
        let cutoff = LP_OPEN_HZ * (LP_CLOSED_HZ / LP_OPEN_HZ).powf(t);
        (Slope::Lowpass, cutoff)
    } else {
        let t = (position - 0.5) / 0.5;
        let cutoff = HP_OPEN_HZ * (HP_CLOSED_HZ / HP_OPEN_HZ).powf(t);
        (Slope::Highpass, cutoff)
    }
}

fn angular(hz: f32, rate: f32) -> (f32, f32) {
    let hz = hz.clamp(1.0, rate * 0.45);
    let w0 = std::f32::consts::TAU * hz / rate;
    let alpha = w0.sin() / (2.0 * std::f32::consts::FRAC_1_SQRT_2);
    (w0.cos(), alpha)
}

fn normalize(b0: f32, b1: f32, b2: f32, a0: f32, a1: f32, a2: f32) -> Coeffs {
    let inv = 1.0 / a0;
    Coeffs {
        b0: b0 * inv,
        b1: b1 * inv,
        b2: b2 * inv,
        a1: a1 * inv,
        a2: a2 * inv,
    }
}

fn lowpass(hz: f32, rate: f32) -> Coeffs {
    let (cos, alpha) = angular(hz, rate);
    normalize(
        (1.0 - cos) * 0.5,
        1.0 - cos,
        (1.0 - cos) * 0.5,
        1.0 + alpha,
        -2.0 * cos,
        1.0 - alpha,
    )
}

fn highpass(hz: f32, rate: f32) -> Coeffs {
    let (cos, alpha) = angular(hz, rate);
    normalize(
        (1.0 + cos) * 0.5,
        -(1.0 + cos),
        (1.0 + cos) * 0.5,
        1.0 + alpha,
        -2.0 * cos,
        1.0 - alpha,
    )
}

fn allpass(hz: f32, rate: f32) -> Coeffs {
    let (cos, alpha) = angular(hz, rate);
    normalize(
        1.0 - alpha,
        -2.0 * cos,
        1.0 + alpha,
        1.0 + alpha,
        -2.0 * cos,
        1.0 - alpha,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rms_tail(samples: &[f32]) -> f64 {
        let start = samples.len() / 4;
        let tail = &samples[start..];
        let power: f64 = tail.iter().map(|sample| f64::from(*sample).powi(2)).sum();
        (power / tail.len() as f64).sqrt()
    }

    #[test]
    fn the_isolator_is_built_from_the_shared_crossover() {
        let rate = 48_000.0;
        let mut channel = Channel::new();
        channel.design_crossover(rate);
        assert_eq!(channel.low.lp[0].coeffs, lowpass(LOW_HZ, rate));
        assert_eq!(channel.low.lp[1].coeffs, lowpass(LOW_HZ, rate));
        assert_eq!(channel.low.hp[0].coeffs, highpass(LOW_HZ, rate));
        assert_eq!(channel.high.lp[0].coeffs, lowpass(HIGH_HZ, rate));
        assert_eq!(channel.high.hp[0].coeffs, highpass(HIGH_HZ, rate));
        assert_eq!(channel.align.coeffs, allpass(HIGH_HZ, rate));
    }

    #[test]
    fn a_split_sums_to_its_allpass() {
        let rate = 48_000.0;
        for hz in [LOW_HZ, HIGH_HZ] {
            let mut split = Split::new();
            split.design(hz, rate);
            let mut align = Biquad::new();
            align.set(allpass(hz, rate));
            let mut worst = 0.0f32;
            for i in 0..8_000 {
                let x = ((i * 17) % 100) as f32 / 50.0 - 1.0;
                let (low, high) = split.process(x);
                worst = worst.max((low + high - align.process(x)).abs());
            }
            assert!(worst < 1.0e-4, "{hz} Hz split drifted by {worst}");
        }
    }

    #[test]
    fn unity_gains_keep_the_level_across_the_bands() {
        let rate = 48_000.0;
        let probes = [
            LOW_HZ * 0.3,
            LOW_HZ,
            (LOW_HZ * HIGH_HZ).sqrt(),
            HIGH_HZ,
            HIGH_HZ * 2.5,
        ];
        for freq in probes {
            let mut channel = Channel::new();
            channel.design_crossover(rate);
            let mut rendered = Vec::with_capacity(16_000);
            for i in 0..16_000 {
                let x = (std::f32::consts::TAU * freq * i as f32 / rate).sin();
                rendered.push(channel.isolate(x, 1.0, 1.0, 1.0));
            }
            let level = rms_tail(&rendered);
            assert!(
                (level - std::f64::consts::FRAC_1_SQRT_2).abs() < 0.04,
                "{freq} Hz came out at {level}"
            );
        }
    }

    #[test]
    fn a_sine_below_the_low_split_is_cut_with_the_low_band() {
        let rate = 48_000.0;
        let freq = LOW_HZ * 0.3;
        let mut killed = Channel::new();
        let mut open = Channel::new();
        killed.design_crossover(rate);
        open.design_crossover(rate);
        let mut killed_samples = Vec::with_capacity(16_000);
        let mut open_samples = Vec::with_capacity(16_000);
        for i in 0..16_000 {
            let x = (std::f32::consts::TAU * freq * i as f32 / rate).sin();
            killed_samples.push(killed.isolate(x, 0.0, 1.0, 1.0));
            open_samples.push(open.isolate(x, 1.0, 1.0, 1.0));
        }
        let killed_level = rms_tail(&killed_samples);
        let open_level = rms_tail(&open_samples);
        assert!(open_level > 0.5, "open {open_level}");
        assert!(
            killed_level < open_level * 0.05,
            "killed {killed_level} open {open_level}"
        );
    }
}
