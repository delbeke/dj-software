//! Per-deck isolator and filter.
//!
//! The isolator is a Linkwitz–Riley split at [`crate::crossover::LOW_HZ`] and
//! [`crate::crossover::HIGH_HZ`]. Those two numbers are the only pair: the
//! coloured waveform measures the same bands later, so a colour on screen is
//! the band this EQ turns down. A gain of 0 removes that band. All three
//! gains at 1 skip the filters, so a flat EQ plays the file back unchanged.
//!
//! The bands sum flat in level but not in phase, so switching between the file
//! and the isolator is a step in the sound. The two are crossfaded instead, and
//! a gain glides to its new value, both over [`GLIDE_SECONDS`].
//!
//! The low band is passed through the high split's allpass. Low, mid, and
//! high then add back to a flat signal when every gain is 1.
//!
//! The filter is a second control. The centre bypasses it. Toward 0 it
//! becomes a low-pass and the cutoff falls. Toward 1 it becomes a high-pass
//! and the cutoff rises. It is a second-order Butterworth, so a sine past
//! the cutoff falls and does not peak.
//!
//! The filter follows the knob without a click, which is in `sweep.rs`. The same
//! knob can play noise instead (`noise.rs`). The filter then goes back to its
//! centre, and the noise is added before the isolator.

use dj_protocol::{ColorFx, EqBand};
use crate::crossover::{HIGH_HZ, LOW_HZ};
use crate::noise::Noise;
use crate::sweep::{Slope, Sweep, CENTRE};

/// The half-travel over which the filter fades in, past the dead zone around
/// the centre.
const FILTER_FADE: f32 = 0.04;

/// How long a band gain takes to reach the knob, and how long the isolator
/// takes to fade in when the EQ leaves flat and out when it returns.
const GLIDE_SECONDS: f32 = 0.01;

/// Low-pass cutoff at the centre side of the sweep, and at a fully closed knob.
const LP_OPEN_HZ: f32 = 20_000.0;
const LP_CLOSED_HZ: f32 = 120.0;
/// High-pass cutoff at the centre side of the sweep, and at a fully closed knob.
const HP_OPEN_HZ: f32 = 40.0;
const HP_CLOSED_HZ: f32 = 10_000.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Coeffs {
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

    /// The step that reaches `end` from here in `frames`. Every point on a line
    /// between two stable filters is a stable filter.
    pub(crate) fn step_to(self, end: Self, frames: usize) -> Self {
        let share = 1.0 / frames as f32;
        Self {
            b0: (end.b0 - self.b0) * share,
            b1: (end.b1 - self.b1) * share,
            b2: (end.b2 - self.b2) * share,
            a1: (end.a1 - self.a1) * share,
            a2: (end.a2 - self.a2) * share,
        }
    }

    fn add(&mut self, step: Self) {
        self.b0 += step.b0;
        self.b1 += step.b1;
        self.b2 += step.b2;
        self.a1 += step.a1;
        self.a2 += step.a2;
    }

    /// The same filter, `gain` times as loud.
    pub(crate) fn scaled(self, gain: f32) -> Self {
        Self {
            b0: self.b0 * gain,
            b1: self.b1 * gain,
            b2: self.b2 * gain,
            ..self
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Biquad {
    coeffs: Coeffs,
    z1: f32,
    z2: f32,
}

impl Biquad {
    pub(crate) fn new() -> Self {
        Self {
            coeffs: Coeffs::wire(),
            z1: 0.0,
            z2: 0.0,
        }
    }

    pub(crate) fn set(&mut self, coeffs: Coeffs) {
        self.coeffs = coeffs;
    }

    /// Move the coefficients by one step of [`Coeffs::step_to`].
    pub(crate) fn add(&mut self, step: Coeffs) {
        self.coeffs.add(step);
    }

    pub(crate) fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }

    pub(crate) fn process(&mut self, x: f32) -> f32 {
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

    fn isolate(&mut self, x: f32, low: f32, mid: f32, high: f32) -> f32 {
        let (low_band, rest) = self.low.process(x);
        let (mid_band, high_band) = self.high.process(rest);
        let low_band = self.align.process(low_band);
        low_band * low + mid_band * mid + high_band * high
    }

    fn reset_isolator(&mut self) {
        self.low.reset();
        self.high.reset();
        self.align.reset();
    }

    fn reset(&mut self) {
        self.reset_isolator();
        self.filter.reset();
    }
}

/// A value that moves to its target in a straight line, one step per frame.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Glide {
    pub(crate) now: f32,
    pub(crate) target: f32,
    step: f32,
    left: u32,
}

impl Glide {
    pub(crate) fn at(value: f32) -> Self {
        Self {
            now: value,
            target: value,
            step: 0.0,
            left: 0,
        }
    }

    /// Head for `target` over `frames`. The same target again changes nothing.
    pub(crate) fn aim(&mut self, target: f32, frames: u32) {
        if target != self.target {
            self.target = target;
            self.left = frames.max(1);
            self.step = (target - self.now) / self.left as f32;
        }
    }

    /// Frames until it arrives. 0 at rest.
    pub(crate) fn left(&self) -> u32 {
        self.left
    }

    /// Where the glide is `frames` from now.
    pub(crate) fn after(&self, frames: u32) -> f32 {
        if frames >= self.left {
            self.target
        } else {
            self.now + self.step * frames as f32
        }
    }

    pub(crate) fn next(&mut self) -> f32 {
        if self.left > 0 {
            self.left -= 1;
            // The last step lands exactly, so a gain of 1 really is 1.
            self.now = if self.left == 0 {
                self.target
            } else {
                self.now + self.step
            };
        }
        self.now
    }
}

/// EQ, and filter or noise, for one deck. The state is built with the deck, so applying
/// it on the callback does not allocate.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Tone {
    left: Channel,
    right: Channel,
    rate: u32,
    low: f32,
    mid: f32,
    high: f32,
    /// The gains as heard, following `low`, `mid`, and `high`.
    heard: [Glide; 3],
    /// How much of the isolator is heard: 0 is the file, 1 is the three bands.
    isolator: Glide,
    /// Nothing has been heard since the load, so the knobs apply at once.
    fresh: bool,
    /// The channel knob, and what it plays.
    knob: f32,
    color: ColorFx,
    color_on: bool,
    sweep: Sweep,
    noise: Noise,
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
            heard: [Glide::at(1.0); 3],
            isolator: Glide::at(0.0),
            fresh: true,
            knob: CENTRE,
            color: ColorFx::Filter,
            color_on: true,
            sweep: Sweep::new(FILTER_FADE),
            noise: Noise::new(),
        }
    }

    /// Drop filter memory from the previous file. The knob positions stay.
    /// Noise goes on through a load, and so does what it passes through.
    pub(crate) fn reset_state(&mut self) {
        if self.noise.is_heard() {
            return;
        }
        self.left.reset();
        self.right.reset();
        self.rate = 0;
        self.fresh = true;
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
        self.knob = position.clamp(0.0, 1.0);
        self.hand_over_knob();
    }

    pub(crate) fn filter(&self) -> f32 {
        self.knob
    }

    pub(crate) fn set_color(&mut self, color: ColorFx) {
        self.color = color;
        self.hand_over_knob();
    }

    pub(crate) fn set_color_on(&mut self, on: bool) {
        self.color_on = on;
        self.hand_over_knob();
    }

    /// The effect that has the knob follows it, and the other goes to its
    /// centre. Switched off, both do. They glide, so a switch with the knob
    /// turned does not click.
    fn hand_over_knob(&mut self) {
        let (filter, noise) = match self.color {
            _ if !self.color_on => (CENTRE, CENTRE),
            ColorFx::Filter => (self.knob, CENTRE),
            ColorFx::Noise => (CENTRE, self.knob),
        };
        self.sweep.knob = filter;
        self.noise.sweep.knob = noise;
    }

    pub(crate) fn seed_noise(&mut self, deck: u32) {
        self.noise.seed(deck);
    }

    pub(crate) fn set_noise_level(&mut self, level: f32) {
        self.noise.set_level(level, self.rate);
    }

    /// A buffer without a track in it. `output` is silence, and noise is still
    /// put in it. Without noise the filter memory dies: the samples are
    /// discarded, so a paused deck stays silent, and the next play does not
    /// inherit a stored ring from the previous one.
    pub(crate) fn idle(&mut self, output: &mut [[f32; 2]], rate: u32) {
        if self.noise.is_heard() {
            self.apply(output, rate);
            return;
        }
        if rate == 0 || output.is_empty() || self.is_bypassed() {
            return;
        }
        let mut chunk = [[0.0f32; 2]; 32];
        let mut left = output.len();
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
        if rate == 0 || output.is_empty() {
            return;
        }
        self.aim(rate);
        if self.is_bypassed() {
            return;
        }
        let isolating = self.isolator_is_heard();
        self.ensure_crossover(rate);
        self.noise.add(output, rate);
        if isolating {
            for frame in output.iter_mut() {
                let [low, mid, high] = self.heard.each_mut().map(Glide::next);
                let amount = self.isolator.next();
                let left = self.left.isolate(frame[0], low, mid, high);
                let right = self.right.isolate(frame[1], low, mid, high);
                if amount == 1.0 {
                    *frame = [left, right];
                } else if amount > 0.0 {
                    frame[0] += (left - frame[0]) * amount;
                    frame[1] += (right - frame[1]) * amount;
                }
            }
        }
        self.apply_filter(output);
    }

    /// The filter, one stretch of its sweep at a time.
    fn apply_filter(&mut self, output: &mut [[f32; 2]]) {
        let rate = self.rate as f32;
        let mut rest = output;
        while !rest.is_empty() {
            let design = |slope, travel| filter_coeffs(slope, travel, rate);
            let Some(next) = self.sweep.stretch(rest.len(), rate, design) else {
                return;
            };
            let filters = [&mut self.left.filter, &mut self.right.filter];
            let (stretch, after) = rest.split_at_mut(next.frames);
            rest = after;
            for filter in filters {
                if next.entering {
                    filter.reset();
                }
                filter.set(next.coeffs);
            }
            for frame in stretch {
                let wet = self.sweep.frame();
                for (sample, channel) in frame.iter_mut().zip([&mut self.left, &mut self.right]) {
                    if let Some(step) = next.step {
                        channel.filter.add(step);
                    }
                    let filtered = channel.filter.process(*sample);
                    if wet > 0.0 {
                        *sample += (filtered - *sample) * wet;
                    }
                }
            }
        }
    }

    fn is_flat(&self) -> bool {
        self.low == 1.0 && self.mid == 1.0 && self.high == 1.0
    }

    /// The isolator is in the path, or still fading out of it.
    fn isolator_is_heard(&self) -> bool {
        self.isolator.now > 0.0 || self.isolator.target > 0.0
    }

    fn is_bypassed(&self) -> bool {
        self.is_flat()
            && !self.isolator_is_heard()
            && !self.sweep.is_heard()
            && !self.noise.is_heard()
    }

    /// Point the isolator's glides at the knobs. An isolator coming in from bypass starts
    /// with empty filters, since what they last held is from an earlier turn.
    fn aim(&mut self, rate: u32) {
        let gains = [self.low, self.mid, self.high];
        let amount = if self.is_flat() { 0.0 } else { 1.0 };
        if self.fresh {
            self.fresh = false;
            self.heard = gains.map(Glide::at);
            self.isolator = Glide::at(amount);
            self.sweep.jump();
            return;
        }
        if amount > 0.0 && !self.isolator_is_heard() {
            self.left.reset_isolator();
            self.right.reset_isolator();
        }
        let frames = glide_frames(rate);
        for (glide, gain) in self.heard.iter_mut().zip(gains) {
            glide.aim(gain, frames);
        }
        self.isolator.aim(amount, frames);
    }

    fn ensure_crossover(&mut self, rate: u32) {
        if self.rate == rate {
            return;
        }
        let hz = rate as f32;
        self.left.design_crossover(hz);
        self.right.design_crossover(hz);
        self.rate = rate;
    }
}

fn glide_frames(rate: u32) -> u32 {
    (GLIDE_SECONDS * rate as f32) as u32
}

/// `travel` is 0 at the centre and 1 at either end.
fn filter_coeffs(slope: Slope, travel: f32, rate: f32) -> Coeffs {
    match slope {
        Slope::Lowpass => lowpass(LP_OPEN_HZ * (LP_CLOSED_HZ / LP_OPEN_HZ).powf(travel), rate),
        Slope::Highpass => highpass(HP_OPEN_HZ * (HP_CLOSED_HZ / HP_OPEN_HZ).powf(travel), rate),
    }
}

/// The `q` of a second-order Butterworth, which does not peak.
const FLAT: f32 = std::f32::consts::FRAC_1_SQRT_2;

fn angular(hz: f32, q: f32, rate: f32) -> (f32, f32) {
    let hz = hz.clamp(1.0, rate * 0.45);
    let w0 = std::f32::consts::TAU * hz / rate;
    let alpha = w0.sin() / (2.0 * q);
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
    lowpass_q(hz, FLAT, rate)
}

/// A low-pass that rings at its cutoff by `q` as a gain.
pub(crate) fn lowpass_q(hz: f32, q: f32, rate: f32) -> Coeffs {
    let (cos, alpha) = angular(hz, q, rate);
    normalize(
        (1.0 - cos) * 0.5,
        1.0 - cos,
        (1.0 - cos) * 0.5,
        1.0 + alpha,
        -2.0 * cos,
        1.0 - alpha,
    )
}

pub(crate) fn highpass(hz: f32, rate: f32) -> Coeffs {
    highpass_q(hz, FLAT, rate)
}

/// A high-pass that rings at its cutoff by `q` as a gain.
pub(crate) fn highpass_q(hz: f32, q: f32, rate: f32) -> Coeffs {
    let (cos, alpha) = angular(hz, q, rate);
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
    let (cos, alpha) = angular(hz, FLAT, rate);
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
