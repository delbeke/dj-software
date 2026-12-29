//! Noise on the channel knob: white noise through a filter, on top of the
//! music. The music itself is left alone.
//!
//! From 12 o'clock it comes in over the first part of the turn. Further left a low-pass closes on
//! it until a rumble is left, further right a high-pass until only a thin hiss
//! is. The filter rings, so a sweep has a pitch to follow.
//!
//! It goes in before the EQ, so the EQ, TRIM, and the channel fader work on it
//! as on a track. It also sounds on a deck that is stopped or empty. Both
//! sides get the same noise, so it sits in the middle.

use crate::eq::{highpass_q, lowpass_q, Biquad, Coeffs, Glide};
use crate::sweep::{Slope, Sweep};

/// The half-travel over which the noise comes in, past the dead zone around
/// the centre. It is whole at 40% of the way.
const FADE: f32 = 0.36;

/// Cutoffs at the centre side of the sweep, and at a fully turned knob.
const LP_OPEN_HZ: f32 = 20_000.0;
const LP_CLOSED_HZ: f32 = 200.0;
const HP_OPEN_HZ: f32 = 40.0;
const HP_CLOSED_HZ: f32 = 10_000.0;

/// How much the filter rings at its cutoff: 12 dB. Pieter chose it by ear, over
/// none and 6 dB.
const RING: f32 = 4.0;

/// How long a new level takes to arrive.
const GLIDE_SECONDS: f32 = 0.01;

/// Until the host sets a level. About 10 dB under a track at -11 LUFS.
const LEVEL: f32 = 0.08;

#[derive(Debug, Clone, Copy)]
pub(crate) struct Noise {
    pub sweep: Sweep,
    filter: Biquad,
    level: Glide,
    /// The random numbers so far. Never 0, where they would stop.
    state: u32,
}

impl Noise {
    pub fn new() -> Self {
        Self {
            sweep: Sweep::new(FADE),
            filter: Biquad::new(),
            level: Glide::at(LEVEL),
            state: 0x9E37_79B9,
        }
    }

    /// Another sequence for each deck. Two decks with the same one would add up
    /// to a whistle instead of more noise.
    pub fn seed(&mut self, deck: u32) {
        self.state = 0x9E37_79B9u32.wrapping_mul(2 * deck + 1);
    }

    pub fn set_level(&mut self, level: f32, rate: u32) {
        if level.is_finite() {
            let frames = (GLIDE_SECONDS * rate as f32) as u32;
            self.level.aim(level.clamp(0.0, 1.0), frames);
        }
    }

    pub fn is_heard(&self) -> bool {
        self.sweep.is_heard()
    }

    /// Add the noise to `output`.
    pub fn add(&mut self, output: &mut [[f32; 2]], rate: u32) {
        let rate = rate as f32;
        let mut rest = output;
        while !rest.is_empty() {
            let design = |slope, travel| coeffs(slope, travel, rate);
            let Some(next) = self.sweep.stretch(rest.len(), rate, design) else {
                return;
            };
            if next.entering {
                self.filter.reset();
            }
            self.filter.set(next.coeffs);
            let (stretch, after) = rest.split_at_mut(next.frames);
            rest = after;
            for frame in stretch {
                if let Some(step) = next.step {
                    self.filter.add(step);
                }
                // Squared, like the taper of a volume fader. In a straight line
                // most of the fall would sit right beside the centre.
                let gain = self.sweep.frame().powi(2) * self.level.next();
                let white = self.white();
                let sound = self.filter.process(white) * gain;
                frame[0] += sound;
                frame[1] += sound;
            }
        }
    }

    /// The next random number, from -1 to 1.
    fn white(&mut self) -> f32 {
        self.state ^= self.state << 13;
        self.state ^= self.state >> 17;
        self.state ^= self.state << 5;
        self.state as i32 as f32 / 2_147_483_648.0
    }
}

/// White noise has as much power in every hertz, so a closing low-pass would
/// leave next to nothing. The gain in here gives back what it takes.
fn coeffs(slope: Slope, travel: f32, rate: f32) -> Coeffs {
    match slope {
        Slope::Lowpass => {
            let hz = LP_OPEN_HZ * (LP_CLOSED_HZ / LP_OPEN_HZ).powf(travel);
            // What a ringing low-pass lets through, as a width in hertz.
            let width = std::f32::consts::FRAC_PI_2 * RING * hz;
            let lost = (rate * 0.5 / width).max(1.0);
            lowpass_q(hz, RING, rate).scaled(lost.sqrt())
        }
        Slope::Highpass => {
            let hz = HP_OPEN_HZ * (HP_CLOSED_HZ / HP_OPEN_HZ).powf(travel);
            highpass_q(hz, RING, rate)
        }
    }
}
