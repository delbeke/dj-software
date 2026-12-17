//! Low Cut Echo: a copy of the music without its bass, repeated in time with
//! the beat and quieter each time.
//!
//! It sits after the channel fader and the crossfader. Pulling a fader down
//! cuts what goes in, and the repeats already made ring out over the mix.
//! Switching the effect off, or pointing it at another channel, does the same.
//!
//! The length is in beats of the channel it is on. When the length or the tempo
//! changes, the repeats are read from the new distance with a short crossfade,
//! so their pitch does not bend and nothing clicks.

use crate::command::FxTarget;
use crate::crossover::LOW_HZ;
use crate::eq::{highpass, Biquad, Glide};

/// The lengths the effect steps through, in beats. The same row as on a
/// Pioneer mixer.
pub const FX_BEATS: [f64; 10] = [
    0.0625, 0.125, 0.25, 0.5, 0.75, 1.0, 2.0, 4.0, 8.0, 16.0,
];
const ONE_BEAT: usize = 5;

/// The longest delay. 16 beats fit from 60 BPM up. A longer one is halved
/// until it fits, so it stays on the beat.
const MAX_SECONDS: f64 = 16.0;

/// How much of each repeat comes back in the next one, until the host says
/// otherwise: 8 dB less each time.
const FEEDBACK: f32 = 0.4;

/// At 1 the repeats would never die.
const MAX_FEEDBACK: f32 = 0.9;

/// The time a switch, the knob, or a new length takes to arrive.
const GLIDE_SECONDS: f32 = 0.01;

/// Repeats below this are over: -100 dBFS.
const SILENCE: f32 = 1e-5;

/// Until a grid names a tempo.
const DEFAULT_BPM: f64 = 120.0;

pub(crate) struct Echo {
    pub on: bool,
    pub depth: f32,
    feedback: f32,
    step: usize,
    pub target: FxTarget,
    rate: u32,
    bpm: f64,
    line: Vec<[f32; 2]>,
    /// The next slot of `line` to write.
    at: usize,
    /// Frames written since the line was last empty. Older slots are stale.
    written: usize,
    /// Frames in a row that were written as silence.
    quiet: usize,
    delay: usize,
    /// The delay being left, and how far the crossfade to `delay` is.
    leaving: usize,
    fade: Glide,
    /// How much of each deck, and then of the master sum, goes in.
    deck_in: Vec<Glide>,
    master_in: Glide,
    wet: Glide,
    dry: Glide,
    low_cut: [Biquad; 2],
}

impl Echo {
    pub fn new(decks: usize, rate: u32) -> Self {
        let frames = (MAX_SECONDS * f64::from(rate.max(1))) as usize + 1;
        let mut low_cut = [Biquad::new(); 2];
        for filter in &mut low_cut {
            filter.set(highpass(LOW_HZ, rate.max(1) as f32));
        }
        let mut echo = Self {
            on: false,
            depth: 0.5,
            feedback: FEEDBACK,
            step: ONE_BEAT,
            target: FxTarget::Master,
            rate: rate.max(1),
            bpm: DEFAULT_BPM,
            line: vec![[0.0; 2]; frames],
            at: 0,
            written: 0,
            quiet: 0,
            delay: 1,
            leaving: 1,
            fade: Glide::at(1.0),
            deck_in: vec![Glide::at(0.0); decks],
            master_in: Glide::at(0.0),
            wet: Glide::at(0.0),
            dry: Glide::at(1.0),
            low_cut,
        };
        echo.delay = echo.wanted_delay();
        echo
    }

    /// The same settings on a line for another sound card, with no repeats in
    /// it. Allocates.
    pub fn at_rate(&self, rate: u32) -> Self {
        let mut echo = Self::new(self.deck_in.len(), rate);
        echo.on = self.on;
        echo.depth = self.depth;
        echo.feedback = self.feedback;
        echo.step = self.step;
        echo.target = self.target;
        echo.bpm = self.bpm;
        echo
    }

    pub fn beats(&self) -> f64 {
        FX_BEATS[self.step]
    }

    /// The listed length nearest to `beats`.
    pub fn set_beats(&mut self, beats: f64) {
        if !beats.is_finite() || beats <= 0.0 {
            return;
        }
        let far = |step: usize| (FX_BEATS[step] / beats).log2().abs();
        self.step = (0..FX_BEATS.len())
            .min_by(|a, b| far(*a).total_cmp(&far(*b)))
            .unwrap_or(ONE_BEAT);
    }

    /// Go `steps` places along [`FX_BEATS`], and stop at its ends.
    pub fn step_beats(&mut self, steps: i8) {
        self.step = self
            .step
            .saturating_add_signed(isize::from(steps))
            .min(FX_BEATS.len() - 1);
    }

    pub fn set_depth(&mut self, depth: f32) {
        if depth.is_finite() {
            self.depth = depth.clamp(0.0, 1.0);
        }
    }

    pub fn set_feedback(&mut self, feedback: f32) {
        if feedback.is_finite() {
            self.feedback = feedback.clamp(0.0, MAX_FEEDBACK);
        }
    }

    fn wanted_delay(&self) -> usize {
        let mut seconds = self.beats() * 60.0 / self.bpm;
        while seconds > MAX_SECONDS {
            seconds /= 2.0;
        }
        ((seconds * f64::from(self.rate)).round() as usize).clamp(1, self.line.len() - 1)
    }

    /// Point the glides at the controls, before each chunk. `bpm` is the tempo
    /// heard on the target. Without one the last tempo stays. False when the
    /// effect has nothing to add, and the mix has to stay as it is.
    pub fn aim(&mut self, bpm: Option<f64>) -> bool {
        if let Some(bpm) = bpm.filter(|bpm| bpm.is_finite() && *bpm > 0.0) {
            self.bpm = bpm;
        }
        let frames = (GLIDE_SECONDS * self.rate as f32) as u32;
        let wanted = self.wanted_delay();
        let idle = self.is_idle();
        if idle {
            if !self.on {
                return false;
            }
            // Nothing is heard yet, so the knob and the length apply at once.
            self.written = 0;
            self.quiet = 0;
            self.delay = wanted;
            self.fade = Glide::at(1.0);
            self.wet = Glide::at(self.depth);
            self.dry = Glide::at(dry_level(self.depth));
            for filter in &mut self.low_cut {
                filter.reset();
            }
        } else if self.on && self.fade.now >= 1.0 && wanted != self.delay {
            // Once off, the tail keeps its length: a longer one would bring
            // back music from before the switch.
            self.leaving = self.delay;
            self.delay = wanted;
            self.fade = Glide::at(0.0);
            self.fade.aim(1.0, frames);
        }
        for (index, gate) in self.deck_in.iter_mut().enumerate() {
            let open = self.on && self.target == FxTarget::Deck(index as u8);
            gate.aim(if open { 1.0 } else { 0.0 }, frames);
        }
        let open = self.on && self.target == FxTarget::Master;
        self.master_in.aim(if open { 1.0 } else { 0.0 }, frames);
        self.wet.aim(self.depth, frames);
        self.dry.aim(dry_level(self.depth), frames);
        true
    }

    /// Nothing goes in and the last repeat has died.
    fn is_idle(&self) -> bool {
        let shut = |gate: &Glide| gate.now == 0.0 && gate.target == 0.0;
        self.deck_in.iter().all(shut)
            && shut(&self.master_in)
            && (self.written == 0 || self.quiet > self.delay.max(self.leaving))
    }

    /// Take one frame of `deck` after its faders, and return what is left of
    /// it in the mix. What goes in is added to `feed`.
    pub fn insert(&mut self, deck: usize, sample: [f32; 2], feed: &mut [f32; 2]) -> [f32; 2] {
        let gate = self.deck_in[deck].next();
        split(sample, gate, self.dry.now, feed)
    }

    /// One frame of the mix: `sum` of the decks, plus the repeats.
    pub fn finish(&mut self, sum: [f32; 2], mut feed: [f32; 2]) -> [f32; 2] {
        let gate = self.master_in.next();
        let kept = split(sum, gate, self.dry.now, &mut feed);
        self.dry.next();
        let wet = self.wet.next();

        let fade = self.fade.next();
        let mut repeat = self.read(self.delay);
        if fade < 1.0 {
            let old = self.read(self.leaving);
            for side in 0..2 {
                repeat[side] = old[side] + (repeat[side] - old[side]) * fade;
            }
        }
        let next: [f32; 2] = std::array::from_fn(|side| {
            self.low_cut[side].process(feed[side] + repeat[side] * self.feedback)
        });
        self.line[self.at] = next;
        self.at = (self.at + 1) % self.line.len();
        self.written = (self.written + 1).min(self.line.len());
        if next[0].abs().max(next[1].abs()) < SILENCE {
            self.quiet = self.quiet.saturating_add(1);
        } else {
            self.quiet = 0;
        }
        [kept[0] + repeat[0] * wet, kept[1] + repeat[1] * wet]
    }

    fn read(&self, delay: usize) -> [f32; 2] {
        if delay > self.written {
            return [0.0; 2];
        }
        let length = self.line.len();
        self.line[(self.at + length - delay) % length]
    }
}

/// The original stays whole up to the middle of the knob, then makes way for
/// the repeats. Fully right, only the repeats are left.
fn dry_level(depth: f32) -> f32 {
    (2.0 * (1.0 - depth)).min(1.0)
}

fn split(sample: [f32; 2], gate: f32, dry: f32, feed: &mut [f32; 2]) -> [f32; 2] {
    feed[0] += sample[0] * gate;
    feed[1] += sample[1] * gate;
    let keep = 1.0 - gate * (1.0 - dry);
    [sample[0] * keep, sample[1] * keep]
}
