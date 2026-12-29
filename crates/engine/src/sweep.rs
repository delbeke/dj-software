//! The knob with two sides and nothing at 12 o'clock, as the filter and the
//! noise hear it.
//!
//! Left of the centre is a low-pass and right of it a high-pass. The position
//! follows the knob over [`GLIDE_SECONDS`], the cutoff moves with it, and the
//! effect fades in and out over the same time. A turn from one side to the
//! other stops at the centre first, where the effect is not heard, so the
//! low-pass can be swapped for the high-pass there.

use crate::eq::{Coeffs, Glide};

/// How long the sweep takes to reach its knob, on each side of the centre.
const GLIDE_SECONDS: f32 = 0.01;

/// The knob position where the effect is out of the path.
pub(crate) const CENTRE: f32 = 0.5;

/// Half-travel (0 at the centre, 1 at either end) without the effect. A few
/// percent of the throw around the centre leaves the sound untouched.
const DEAD: f32 = 0.04;

/// While the sweep glides its cutoff is worked out once per this many frames.
/// The coefficients move in a straight line in between.
const STRETCH: usize = 32;

#[derive(Debug, Clone, Copy)]
pub(crate) enum Slope {
    Lowpass,
    Highpass,
}

/// The next frames of a sweep. See [`Sweep::stretch`].
pub(crate) struct Stretch {
    pub frames: usize,
    /// The effect comes in from bypass, so its filters have to start empty.
    pub entering: bool,
    pub coeffs: Coeffs,
    /// Added to the coefficients on each frame, while the sweep glides.
    pub step: Option<Coeffs>,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Sweep {
    /// Where to go. The centre while another effect has the knob.
    pub knob: f32,
    /// The half-travel after [`DEAD`] over which the effect fades in.
    fade: f32,
    /// The position as heard, following `knob`.
    at: Glide,
    /// How much of the effect is heard. It always arrives with `at` or before
    /// it, so a sweep that rests at the centre is dry.
    wet: Glide,
}

impl Sweep {
    pub fn new(fade: f32) -> Self {
        Self {
            knob: CENTRE,
            fade,
            at: Glide::at(CENTRE),
            wet: Glide::at(0.0),
        }
    }

    /// Be at the knob at once, while nothing is heard yet.
    pub fn jump(&mut self) {
        self.at = Glide::at(self.knob);
        self.wet = Glide::at(self.wet_at(self.knob));
    }

    /// The effect is in the path, or still on its way in or out.
    pub fn is_heard(&self) -> bool {
        self.at.left() > 0 || self.wet.now > 0.0 || self.wet_at(self.knob) > 0.0
    }

    /// The next frames, `room` at most, with the cutoff `design` gives for a
    /// side and a half-travel. Nothing when the effect is not heard. The caller
    /// asks [`Sweep::frame`] for each of them. A stretch ends where the glide
    /// does, so the glide rests at the centre before the slope changes.
    pub fn stretch(
        &mut self,
        room: usize,
        rate: f32,
        design: impl Fn(Slope, f32) -> Coeffs,
    ) -> Option<Stretch> {
        let entering = self.aim(rate);
        let left = self.at.left() as usize;
        if left == 0 && self.wet.now == 0.0 {
            return None;
        }
        // The centre belongs to both sides.
        let slope = if self.at.now.min(self.at.target) < CENTRE {
            Slope::Lowpass
        } else {
            Slope::Highpass
        };
        let at = |position: f32| design(slope, (position - CENTRE).abs() / CENTRE);
        let coeffs = at(self.at.now);
        if left == 0 {
            return Some(Stretch { frames: room, entering, coeffs, step: None });
        }
        let frames = room.min(STRETCH).min(left);
        let end = at(self.at.after(frames as u32));
        Some(Stretch { frames, entering, coeffs, step: Some(coeffs.step_to(end, frames)) })
    }

    /// Go one frame on, and say how much of the effect is heard in it.
    pub fn frame(&mut self) -> f32 {
        self.at.next();
        self.wet.next()
    }

    /// Point the glides at the knob, or at the centre when the knob is on the
    /// other side. True when the effect comes in from bypass.
    fn aim(&mut self, rate: f32) -> bool {
        let now = self.at.now;
        let crosses = (now - CENTRE) * (self.knob - CENTRE) < 0.0;
        let target = if crosses { CENTRE } else { self.knob };
        let entering = self.at.left() == 0 && target != now && self.wet.now == 0.0;
        let frames = (GLIDE_SECONDS * rate) as u32;
        self.at.aim(target, frames);
        self.wet.aim(self.wet_at(target), frames);
        entering
    }

    fn wet_at(&self, position: f32) -> f32 {
        let travel = (position - CENTRE).abs() / CENTRE;
        ((travel - DEAD) / self.fade).clamp(0.0, 1.0)
    }
}
