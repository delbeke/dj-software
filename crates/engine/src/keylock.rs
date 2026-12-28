//! Time stretch that keeps the recorded pitch while the tempo fader moves.
//!
//! Unity tempo does not come through here: the plain reader already keeps
//! pitch when the fader is at 1, and it copies the file exactly.
//!
//! This is a phase vocoder that reads the file at random instead of as a
//! stream. Every [`HOP`] output frames it cuts a grain from around the point
//! the playhead is heading for, turns the phase of each part of the spectrum
//! so it continues the previous grain, and adds it to the output. Five things
//! keep a mix sounding like the recording:
//!
//! - Low, middle, and high frequencies use long, medium, and short grains.
//!   Bass notes need the length to stay apart, and hi-hats need to be short.
//! - The phase is turned per spectral peak, not per bin, and by the same
//!   amount in both channels. A note keeps its shape and its place in the
//!   stereo picture.
//! - An attack is copied from the file unturned, at the moment the playhead
//!   reaches it. A kick is the recorded kick, on the beat. Only a bass note
//!   that was already sounding carries on through it.
//! - Notes that were in step in the recording are kept in step. The harmonics
//!   of a voice drift apart when each is only made to continue itself, which
//!   sounds hollow. See [`Band::fall_in`].
//! - Well below the recorded speed, hiss gets a new phase in every grain. The
//!   grains overlap so much there that it would repeat itself and ring.
//!
//! The grain is built on the output's sample rate. A 44.1 kHz file on a 48 kHz
//! card is resampled on the way in, so the card's rate does not move the pitch.

use std::f32::consts::PI;
use std::sync::Arc;

use rustfft::{num_complex::Complex, Fft, FftPlanner};

use crate::sinc::{self, frames_needed, Sinc, HALF};

type C = Complex<f32>;

const ZERO: C = C { re: 0.0, im: 0.0 };
const ONE: C = C { re: 1.0, im: 0.0 };

/// Output frames between grains.
const HOP: usize = 256;
const BANDS: usize = 3;
/// Grain lengths in output frames, long to short, and the frequency where
/// each hands over to the next.
const SIZES: [usize; BANDS] = [4096, 2048, 1024];
const SPLITS: [f32; BANDS - 1] = [1_300.0, 4_500.0];
/// Ratio from a split to each end of its crossing.
const CROSSING: f32 = 1.2;
/// The longest grain. The stretcher reads this far ahead of the playhead.
const SPAN: usize = SIZES[0];
/// Output frames over which the sound before a reset gives way to the sound
/// after it.
const FADE: usize = 192;
/// Window of the attack detector, and the number of bands it listens in.
const EAR: usize = 512;
const EAR_BANDS: usize = 8;
/// How much of an attack's shift survives from one grain to the next. At 1 a
/// kick stays closest to the recording. Below 1 the shift fades once the
/// attack has passed, so the sound after it does not fall behind the playhead.
const KEEP: f32 = 0.8;
/// Grains the detector looks back over. What is not louder than all of them is
/// the flutter of a sound that goes on, not an attack.
const LOOK_BACK: usize = 5;
/// A band this far below the loudest one is not listened to, as a power ratio.
const MASK: f32 = 1e-4;
/// Rise in level, summed over the detector's bands, that is an attack.
const NOVELTY: f32 = 4.0;
/// Attacks that can be inside the longest grain at once.
const ONSETS: usize = 4;
/// Below this frequency an attack is copied only where it makes the sound
/// [`RISE`] times louder. A bass note cut and started anew loses its weight for
/// longer than the attack hides.
const BASS: f32 = 300.0;
const RISE: f32 = 2.0;
/// Frames over which a grain is split in front of an attack.
const SPLIT: usize = 64;
/// Output rate the grain lengths and the splits were chosen for. They are the
/// same number of frames at 44.1 kHz, which is close enough.
const NOMINAL_RATE: f32 = 48_000.0;
/// Source frames per output frame the buffers are sized for: a 192 kHz file
/// on a 44.1 kHz card.
const MAX_BASE: f64 = 4.4;
/// The grain's centre may slide towards its place by this much of a hop.
const CATCH_UP: f64 = 0.06;

/// How far each band may be from its place in time, in output frames, to keep
/// its parts in step.
const REACH: [f64; BANDS] = [480.0, 480.0, 120.0];
/// Share of the agreement a delay loses at the end of its reach.
const FAR: f32 = 0.5;
/// How much better another delay has to agree before a band moves to it.
const STAY: f32 = 0.05;
/// Most steps of one size from the best score to the best agreement.
const CLIMB: usize = 48;
/// Agreement from which a band is pulled into step, and at which it is pulled
/// the hardest. One voice is near 1. A chord has no delay that fits all of its
/// notes, and pulling at those would only detune them.
const IN_STEP: [f32; 2] = [0.55, 0.85];
/// The hardest pull, as a share of the frequency. This is 10 cents.
const PULL: f32 = 0.0058;

/// Slowing down by less than the first share leaves hiss alone. From the second
/// on, all of it is made anew.
const RENEW: [f32; 2] = [0.18, 0.4];
/// Bins of the longest grain on each side that decide whether a bin is hiss.
const AROUND: usize = 12;
/// Geometric over arithmetic mean of the power around a bin. White noise is at
/// 0.56. At the first value it counts as tone, at the second as hiss.
const FLATNESS: [f32; 2] = [0.25, 0.45];
/// How much of the last grain's judgement carries over.
const SETTLE: f32 = 0.7;
/// Hiss that an attack makes this much louder is part of the attack.
const BURST: f32 = 1.8;
/// Below this frequency nothing is taken for hiss.
const HISS_FROM: f32 = 1_000.0;

/// Grain buffers, reused. Built with the deck, so the callback does not allocate.
pub struct KeyLock {
    bands: [Band; BANDS],
    sinc: Sinc,
    scratch: Vec<C>,
    raw: Vec<[f32; 2]>,
    cut: Vec<[f32; 2]>,
    /// Sum of the grains so far. The first [`HOP`] frames are finished.
    sum: Vec<[f32; 2]>,
    hop_at: usize,
    primed: bool,
    start: Start,
    /// What was about to play when the stretcher was reset.
    tail: Vec<[f32; 2]>,
    tail_at: usize,
    /// The sound after the reset starts at full level instead of fading in.
    hard: bool,
    /// Source frames from the playhead to the centre of the newest grain.
    lead: f64,
    /// Source frames the playhead moved since the newest grain was cut.
    moved: f64,
    /// Source frames per output frame at the recorded speed.
    base: f64,
    onsets: [Onset; ONSETS],
    next_onset: usize,
    ear: Ear,
    hiss: Hiss,
}

/// Plans and buffers for the plain copy a reset starts from.
struct Start {
    forward: Arc<dyn Fft<f32>>,
    inverse: Arc<dyn Fft<f32>>,
    whole: Vec<C>,
    part: Vec<C>,
}

/// An attack inside, or just ahead of, the grains being cut.
#[derive(Clone, Copy)]
struct Onset {
    /// Output frames from the centre of the newest grain to the attack in the
    /// source, at the recorded speed.
    at: f64,
    /// Output frames from the centre of the newest grain to the moment the
    /// attack should be heard.
    due: f64,
    live: bool,
}

impl Onset {
    const NONE: Self = Self {
        at: 0.0,
        due: 0.0,
        live: false,
    };
}

/// One grain length, and the part of the spectrum it is responsible for.
///
/// A spectrum holds both channels: the left is the real part of the signal and
/// the right the imaginary part. Turning bin `k`, and bin `size - k` the other
/// way, turns both channels alike.
struct Band {
    size: usize,
    window: Vec<f32>,
    forward: Arc<dyn Fft<f32>>,
    inverse: Arc<dyn Fft<f32>>,
    /// Bins this band works on, and how loud it plays each of them.
    first: usize,
    last: usize,
    gain: Vec<f32>,
    /// Below this bin the turn is taken from the longer grain, so the two
    /// agree where they overlap.
    shared: usize,
    /// How much of each frame after a reset the coming grains leave uncovered.
    uncovered: Vec<f32>,
    /// The next grain is the first after a reset, and is played as it is.
    fresh: bool,
    /// The attack that splits the grain, as a slot of `rise`. The sound
    /// before it carries on, and the sound it brings in starts anew.
    split: Option<usize>,
    /// The grain up to the split.
    now: Vec<C>,
    /// The grain from the split on.
    new: Vec<C>,
    /// The source one hop before `now`, at the recorded speed.
    earlier: Vec<C>,
    /// The previous `now` and `new` as they were played.
    played: Vec<C>,
    played_new: Vec<C>,
    turn: Vec<C>,
    turn_new: Vec<C>,
    power: Vec<f32>,
    /// The peaks of this grain, left by [`Self::follow`].
    peaks: Vec<Peak>,
    /// Output frames by which the band is heard later than its place.
    delay: f64,
    reach: f64,
    /// Per attack, how much louder each bin is after it than before it.
    rise: [Vec<f32>; ONSETS],
}

/// A peak in the spectrum, and the bins around it that turn with it.
struct Peak {
    from: usize,
    until: usize,
    top: usize,
    /// Its frequency as an angle per frame. The bin alone is too coarse: in the
    /// bass, a tenth of a bin is a third of a semitone.
    angle: f64,
    loudness: f32,
}

/// Listens just ahead of the longest grain for an attack.
struct Ear {
    fft: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    work: Vec<C>,
    edges: [usize; EAR_BANDS + 1],
    /// Level at the last grains, the newest first.
    levels: [[f32; EAR_BANDS]; LOOK_BACK],
    /// Loudest band, fading.
    masked: f32,
    /// Rise in level at the last two grains, the older one first.
    novelty: [f32; 2],
}

impl KeyLock {
    pub fn new() -> Self {
        let mut planner = FftPlanner::new();
        let rate = NOMINAL_RATE;
        let bands: [Band; BANDS] =
            std::array::from_fn(|index| Band::new(index, rate, &mut planner));
        let start = Start {
            forward: planner.plan_fft_forward(2 * SPAN),
            inverse: planner.plan_fft_inverse(2 * SPAN),
            whole: vec![ZERO; 2 * SPAN],
            part: vec![ZERO; 2 * SPAN],
        };
        let ear = Ear::new(rate, &mut planner);
        let longest = bands
            .iter()
            .flat_map(|band| [&band.forward, &band.inverse])
            .chain([&start.forward, &start.inverse, &ear.fft])
            .map(|fft| fft.get_inplace_scratch_len())
            .max()
            .unwrap_or(0);
        Self {
            bands,
            sinc: Sinc::new(),
            scratch: vec![ZERO; longest],
            raw: vec![[0.0; 2]; frames_needed(2 * SPAN, MAX_BASE)],
            cut: vec![[0.0; 2]; 2 * SPAN],
            sum: vec![[0.0; 2]; SPAN],
            hop_at: HOP,
            primed: false,
            start,
            tail: vec![[0.0; 2]; FADE],
            tail_at: FADE,
            hard: false,
            lead: 0.0,
            moved: 0.0,
            base: 1.0,
            onsets: [Onset::NONE; ONSETS],
            next_onset: 0,
            ear,
            hiss: Hiss::new(),
        }
    }

    /// Start again from the playhead at the next render. What was about to
    /// play fades into it, so a loop edit does not click.
    pub fn reset(&mut self) {
        if self.primed {
            self.tail
                .copy_from_slice(&self.sum[self.hop_at..self.hop_at + FADE]);
            self.tail_at = 0;
            self.hard = false;
        }
        self.primed = false;
    }

    /// Start again somewhere else in the track. The landing is heard at full
    /// level at once, so a cue on a kick keeps its attack, and the old sound
    /// fades out under it.
    pub fn jump(&mut self) {
        self.reset();
        self.hard = true;
    }

    /// Forget everything, including the sound that would fade out.
    pub fn clear(&mut self) {
        self.primed = false;
        self.tail_at = FADE;
    }

    /// How far past the playhead the sound is already decided, in source
    /// frames. Empty before the first grain and after a reset.
    pub fn reach(&self) -> Option<f64> {
        self.primed
            .then_some(self.lead - self.moved + self.base * (SPAN / 2) as f64)
    }

    /// Write `output` at the original pitch. `start` is the source frame of
    /// the first sample, `step` is how far the playhead moves per output
    /// frame, and `base` is how far it would move at the recorded speed.
    /// Returns where the playhead ends, before any loop wrap.
    ///
    /// Each grain is placed from the deck's playhead, so the stretcher has no
    /// read head of its own to drift or to miss a loop wrap. `read` is asked
    /// for whole source frames, a run of them at a time.
    pub fn render(
        &mut self,
        output: &mut [[f32; 2]],
        start: f64,
        step: f64,
        base: f64,
        mut read: impl FnMut(f64) -> [f32; 2],
    ) -> f64 {
        let base = base.min(MAX_BASE);
        if (base - self.base).abs() > 1e-9 {
            self.reset();
            self.base = base;
        }
        for (index, frame) in output.iter_mut().enumerate() {
            let at = start + step * index as f64;
            if !self.primed {
                self.prime(at, &mut read);
            }
            if self.hop_at >= HOP {
                self.grain(at, step, &mut read);
            }
            *frame = self.sum[self.hop_at];
            self.hop_at += 1;
            self.moved += step;
        }
        self.fade_tail(output);
        start + step * output.len() as f64
    }

    /// Fade what a reset cut off into `output`.
    pub fn fade_tail(&mut self, output: &mut [[f32; 2]]) {
        for frame in output {
            let Some(old) = self.tail.get(self.tail_at) else {
                return;
            };
            self.tail_at += 1;
            let along = self.tail_at as f32 / (FADE + 1) as f32;
            let keep = if self.hard { 1.0 } else { along };
            frame[0] = frame[0] * keep + old[0] * (1.0 - along);
            frame[1] = frame[1] * keep + old[1] * (1.0 - along);
        }
    }

    /// Cut `len` output-rate frames from the source, starting at `from`.
    fn read_cut(&mut self, from: f64, len: usize, read: &mut impl FnMut(f64) -> [f32; 2]) {
        self.sinc.tune(self.base);
        let first = from.floor();
        let needed = frames_needed(len, self.base);
        for (index, frame) in self.raw[..needed].iter_mut().enumerate() {
            *frame = read(first - (HALF as f64 - 1.0) + index as f64);
        }
        for (index, frame) in self.cut[..len].iter_mut().enumerate() {
            let at = from - first + index as f64 * self.base;
            *frame = self.sinc.at(&self.raw[..needed], at);
        }
    }

    /// [`Self::read_cut`] with straight lines between the frames. It is much
    /// cheaper, and good enough to look for attacks in.
    fn read_rough(&mut self, from: f64, len: usize, read: &mut impl FnMut(f64) -> [f32; 2]) {
        let first = from.floor();
        let needed = frames_needed(len, self.base);
        for (index, frame) in self.raw[..needed].iter_mut().enumerate() {
            *frame = read(first + index as f64);
        }
        for (index, frame) in self.cut[..len].iter_mut().enumerate() {
            let at = from - first + index as f64 * self.base;
            let whole = at as usize;
            let along = (at - whole as f64) as f32;
            let (a, b) = (self.raw[whole], self.raw[whole + 1]);
            *frame = [a[0] + (b[0] - a[0]) * along, a[1] + (b[1] - a[1]) * along];
        }
    }

    /// Fill the sum with a plain copy of the file from `at`, as if grains had
    /// been playing at the recorded speed until now. The deck then starts at
    /// full level on the very frames of the file, and the grains take over.
    fn prime(&mut self, at: f64, read: &mut impl FnMut(f64) -> [f32; 2]) {
        let half = SPAN / 2;
        let size = 2 * SPAN;
        self.read_cut(at - self.base * half as f64, size, read);
        for (index, (slot, frame)) in self.start.whole.iter_mut().zip(&self.cut).enumerate() {
            let edge = index.min(size - 1 - index).min(half) as f32 / half as f32;
            let gain = 0.5 - 0.5 * (PI * edge).cos();
            *slot = C::new(frame[0] * gain, frame[1] * gain);
        }
        self.start
            .forward
            .process_with_scratch(&mut self.start.whole, &mut self.scratch);
        self.sum.fill([0.0; 2]);
        for band in &self.bands {
            let ratio = size / band.size;
            for (index, slot) in self.start.part.iter_mut().enumerate() {
                let mirrored = index.min(size - index);
                let low = band.gain[mirrored / ratio];
                let high = band.gain[(mirrored / ratio + 1).min(band.size / 2)];
                let along = (mirrored % ratio) as f32 / ratio as f32;
                let gain = low + (high - low) * along;
                *slot = self.start.whole[index] * (gain / size as f32);
            }
            self.start
                .inverse
                .process_with_scratch(&mut self.start.part, &mut self.scratch);
            for (index, frame) in self.sum.iter_mut().enumerate() {
                let sample = self.start.part[index + half] * band.uncovered[index];
                frame[0] += sample.re;
                frame[1] += sample.im;
            }
        }
        self.lead = self.base * half as f64;
        self.moved = 0.0;
        self.onsets = [Onset::NONE; ONSETS];
        self.ear.deafen();
        self.hop_at = HOP;
        for band in &mut self.bands {
            band.fresh = true;
            band.split = None;
        }
        self.primed = true;
    }

    /// Cut one grain, turn it, and add it to the sum.
    fn grain(&mut self, at: f64, step: f64, read: &mut impl FnMut(f64) -> [f32; 2]) {
        let half = (SPAN / 2) as f64;
        let before = self.lead;
        if !self.bands[0].fresh {
            self.sum.copy_within(HOP.., 0);
            self.sum[SPAN - HOP..].fill([0.0; 2]);
            // Aim for the point the playhead reaches when the grain's centre
            // is heard. Slide there instead of jumping, so a moved fader or a
            // fresh start never skips or repeats a piece of the track.
            let limit = CATCH_UP * HOP as f64 * self.base;
            self.lead += (step * half - self.lead).clamp(-limit, limit);
        }
        self.hop_at = 0;
        let centre = at + self.lead;
        let travelled = (self.moved + self.lead - before) / self.base;
        self.moved = 0.0;
        for onset in &mut self.onsets {
            onset.at -= travelled;
            onset.due -= HOP as f64;
            onset.live &= onset.at > -half;
        }
        self.listen(at, centre, step, read);

        // On the resampler's grid, or on whole frames when the rates match,
        // the read is exact. The grain moves by a fraction of a frame.
        let grid = if self.base == 1.0 { 1.0 } else { sinc::GRID };
        let snapped = (centre * grid).round() / grid;
        let from = snapped - self.base * (SPAN / 2 + HOP) as f64;
        self.read_cut(from, SPAN + HOP, read);
        // Share of the time by which this tempo is off the recorded one.
        let drift = (1.0 - step / self.base).abs().min(1.0) as f32;
        let slower = (1.0 - step / self.base) as f32;
        let slip = HOP as f64 - travelled;
        let amount = ((slower - RENEW[0]) / (RENEW[1] - RENEW[0])).clamp(0.0, 1.0);
        for index in 0..BANDS {
            if index == 1 {
                self.hiss.judge(&self.bands[0], amount);
            }
            let (longer, rest) = self.bands.split_at_mut(index);
            let band = &mut rest[0];
            let cut = &self.cut[..SPAN + HOP];
            band.carry_on(
                longer.last(),
                cut,
                &self.onsets,
                drift,
                slip,
                &mut self.scratch,
            );
            if self.hiss.amount > 0.0 {
                band.renew(&self.onsets, &mut self.hiss);
            }
            band.add_to(&mut self.sum, &mut self.scratch);
        }
    }

    /// Look for an attack just past the longest grain, and when there is one,
    /// find out which parts of the spectrum it brings in.
    fn listen(&mut self, at: f64, centre: f64, step: f64, read: &mut impl FnMut(f64) -> [f32; 2]) {
        // The ear hears an attack one hop late, so the block starts one hop
        // before its window. All of it is still outside the grain.
        let ahead = SPAN / 2;
        let from = centre + self.base * ahead as f64;
        self.read_rough(from, HOP + EAR, read);
        if !self.ear.hears(&self.cut[HOP..HOP + EAR], &mut self.scratch) {
            return;
        }
        let found = ahead + attack(&self.cut[..HOP + EAR]);
        let from = centre + self.base * (found as f64 - SPAN as f64);
        self.read_rough(from, 2 * SPAN, read);
        let slot = self.next_onset;
        self.next_onset = (slot + 1) % ONSETS;
        for band in &mut self.bands {
            band.compare(slot, &self.cut, &mut self.scratch);
        }
        let from_playhead = centre - at + found as f64 * self.base;
        self.onsets[slot] = Onset {
            at: found as f64,
            due: from_playhead / step - (SPAN / 2) as f64,
            live: true,
        };
    }
}

impl Band {
    fn new(index: usize, rate: f32, planner: &mut FftPlanner<f32>) -> Self {
        let size = SIZES[index];
        let window = hann(size);
        let hz = |bin: usize| bin as f32 * rate / size as f32;
        let gain: Vec<f32> = (0..=size / 2)
            .map(|bin| {
                let low = match index.checked_sub(1) {
                    Some(split) => crossing(hz(bin), SPLITS[split]),
                    None => 1.0,
                };
                let high = SPLITS
                    .get(index)
                    .map_or(0.0, |split| crossing(hz(bin), *split));
                low - high
            })
            .collect();
        let shared = index.checked_sub(1).map_or(0, |split| {
            let top = SPLITS[split] * CROSSING;
            ((top * size as f32 / rate).ceil() as usize).min(size / 2)
        });
        Self {
            size,
            forward: planner.plan_fft_forward(size),
            inverse: planner.plan_fft_inverse(size),
            first: gain.iter().position(|gain| *gain > 0.0).unwrap_or(0),
            last: gain.iter().rposition(|gain| *gain > 0.0).unwrap_or(0),
            gain,
            shared,
            uncovered: uncovered(&window),
            window,
            fresh: true,
            split: None,
            now: vec![ZERO; size],
            new: vec![ZERO; size],
            earlier: vec![ZERO; size],
            played: vec![ZERO; size],
            played_new: vec![ZERO; size],
            turn: vec![ONE; size / 2 + 1],
            turn_new: vec![ONE; size / 2 + 1],
            power: vec![0.0; size / 2 + 1],
            peaks: Vec::with_capacity(size / 2 + 1),
            delay: 0.0,
            reach: REACH[index],
            rise: std::array::from_fn(|_| vec![0.0; size / 2 + 1]),
        }
    }

    /// The bins to turn. Bin 0 and the top bin have no phase to turn.
    fn bins(&self) -> std::ops::RangeInclusive<usize> {
        self.first.max(1)..=self.last.min(self.size / 2 - 1)
    }

    /// Cut this band's grain and turn it so it continues the previous one. It is
    /// left in `earlier`. `cut` is the longest grain with one hop of source
    /// before it. `slip` is how many frames less than a hop the source moved.
    fn carry_on(
        &mut self,
        longer: Option<&Band>,
        cut: &[[f32; 2]],
        onsets: &[Onset; ONSETS],
        drift: f32,
        slip: f64,
        scratch: &mut [C],
    ) {
        let size = self.size;
        let inset = (SPAN - size) / 2;
        self.choose_split(onsets);
        let edge = self
            .split
            .map(|slot| (onsets[slot].at + (size / 2) as f64).round() as usize);

        let (forward, window) = (&*self.forward, &self.window);
        let grain = &cut[HOP + inset..][..size];
        transform(forward, window, grain, &mut self.now, scratch);
        if let Some(edge) = edge {
            self.new.copy_from_slice(&self.now);
            transform_before(forward, window, grain, edge, &mut self.now, scratch);
            for (new, old) in self.new.iter_mut().zip(&self.now) {
                *new -= old;
            }
        }
        if self.fresh {
            self.fresh = false;
            self.turn.fill(ONE);
            self.delay = 0.0;
        } else {
            let grain = &cut[inset..][..size];
            let edge = edge.map_or(usize::MAX, |edge| edge + HOP);
            transform_before(forward, window, grain, edge, &mut self.earlier, scratch);
            self.follow(drift);
            self.fall_in(slip, scratch);
        }
        if let Some(slot) = self.split {
            self.copy_attack(slot, onsets[slot]);
        }
        if let Some(longer) = longer {
            let ratio = longer.size / size;
            let same = longer.split == self.split;
            for bin in self.first..self.shared {
                self.turn[bin] = longer.turn[bin * ratio];
                self.turn_new[bin] = if same {
                    longer.turn_new[bin * ratio]
                } else {
                    self.turn[bin]
                };
            }
        }

        // `earlier` is done with, so it carries the grain that is heard.
        self.earlier.fill(ZERO);
        for bin in self.bins() {
            let mirror = size - bin;
            let turn = self.turn[bin];
            self.played[bin] = self.now[bin] * turn;
            self.played[mirror] = self.now[mirror] * turn.conj();
            let (mut low, mut high) = (self.played[bin], self.played[mirror]);
            if edge.is_some() {
                let turn = self.turn_new[bin];
                self.played_new[bin] = self.new[bin] * turn;
                self.played_new[mirror] = self.new[mirror] * turn.conj();
                low += self.played_new[bin];
                high += self.played_new[mirror];
            }
            self.earlier[bin] = low * self.gain[bin];
            self.earlier[mirror] = high * self.gain[bin];
        }
        for bin in [0, size / 2] {
            let new = if edge.is_some() { self.new[bin] } else { ZERO };
            self.earlier[bin] = (self.now[bin] + new) * self.gain[bin];
        }
    }

    /// Add the grain in `earlier` to the sound.
    fn add_to(&mut self, sum: &mut [[f32; 2]], scratch: &mut [C]) {
        let size = self.size;
        let inset = (SPAN - size) / 2;
        self.inverse
            .process_with_scratch(&mut self.earlier, scratch);
        let scale = overlap(size) / size as f32;
        let heard = self.earlier.iter().zip(&self.window);
        for (frame, (sample, w)) in sum[inset..].iter_mut().zip(heard) {
            frame[0] += sample.re * w * scale;
            frame[1] += sample.im * w * scale;
        }
    }

    /// Grains of a slowed track overlap with the same hiss in them, and hearing
    /// it several times in a row sounds metallic. Give hiss a new phase in every
    /// grain, and a level from a bin nearby, so no two grains repeat it.
    fn renew(&mut self, onsets: &[Onset; ONSETS], hiss: &mut Hiss) {
        let size = self.size;
        let ratio = SPAN / size;
        // Grains that do not agree add up in power, not in level.
        let inside = onsets.map(|onset| onset.live && onset.at.abs() < (size / 2) as f64);
        let louder = (size as f32 / HOP as f32).sqrt();
        let (first, last) = self.bins().into_inner();
        for bin in first..=last {
            let share = hiss.share[bin * ratio];
            let attacked = (0..ONSETS).any(|slot| inside[slot] && self.rise[slot][bin] > BURST);
            if share <= 0.0 || attacked {
                continue;
            }
            let (turn, pick) = hiss.draw();
            let from = (bin + pick).saturating_sub(2).clamp(first, last);
            let keep = (1.0 - share).sqrt();
            let gain = share.sqrt() * louder * self.gain[bin];
            let mirror = size - bin;
            self.earlier[bin] = self.earlier[bin] * keep + self.now[from] * turn * gain;
            self.earlier[mirror] =
                self.earlier[mirror] * keep + self.now[size - from] * turn.conj() * gain;
        }
    }

    /// Split at the newest attack that is inside the grain. The sound of the
    /// previous one is then part of what carries on.
    fn choose_split(&mut self, onsets: &[Onset; ONSETS]) {
        let size = self.size as f64;
        let inside = |onset: &Onset| onset.live && onset.at < size / 2.0 && onset.at >= 0.0;
        let split = (0..ONSETS)
            .filter(|slot| inside(&onsets[*slot]))
            .max_by(|a, b| onsets[*a].at.total_cmp(&onsets[*b].at));
        if split != self.split {
            if self.split.is_some() {
                for (played, new) in self.played.iter_mut().zip(&self.played_new) {
                    *played += new;
                }
            }
            self.split = split;
        }
    }

    /// Turn each peak, and the bins around it, so the source one hop earlier
    /// would have matched the grain that was played then. At the recorded
    /// speed the source moves one hop as well, so the peak carries on.
    fn follow(&mut self, drift: f32) {
        let size = self.size;
        // An attack crosses half a grain, and drifts this far on the way if
        // it is followed from the first frame. Half of that is enough.
        let widest = PI * 0.5 * drift;
        let (first, last) = self.bins().into_inner();
        for bin in first..=last {
            self.power[bin] = self.now[bin].norm_sqr() + self.now[size - bin].norm_sqr();
        }
        let power = &self.power;
        let is_peak = |bin: usize| {
            let here = power[bin];
            (bin.saturating_sub(2).max(first)..bin).all(|other| power[other] < here)
                && (bin + 1..=(bin + 2).min(last)).all(|other| power[other] <= here)
        };
        self.peaks.clear();
        let mut from = first;
        let mut peak = (first..=last).find(|bin| is_peak(*bin));
        while from <= last {
            let next = peak.and_then(|peak| (peak + 1..=last).find(|bin| is_peak(*bin)));
            // The region ends at the quietest bin between the two peaks.
            let until = match peak.zip(next) {
                Some((peak, next)) => (peak + 1..next)
                    .min_by(|a, b| power[*a].total_cmp(&power[*b]))
                    .unwrap_or(next),
                None => last + 1,
            };
            // A steady tone is off by one angle across its region. An attack
            // is off by a moment in time, which is an angle that grows with
            // the bin. Fit both, so neither is smeared.
            let mut slope = ZERO;
            let mut last = ZERO;
            for bin in from..until {
                let off = self.played[bin] * self.earlier[bin].conj()
                    + self.played[size - bin].conj() * self.earlier[size - bin];
                self.turn[bin] = off;
                slope += off * last.conj();
                last = off;
            }
            let per_bin = (slope.arg() * KEEP).clamp(-widest, widest);
            let step = C::from_polar(1.0, per_bin);
            let mut along = ONE;
            let mut total = ZERO;
            for off in &self.turn[from..until] {
                total += off * along.conj();
                along *= step;
            }
            let length = total.norm();
            let mut turn = if length > 1e-12 { total / length } else { ONE };
            for slot in &mut self.turn[from..until] {
                *slot = turn;
                turn *= step;
            }
            let top = peak.unwrap_or(from);
            let moved = self.now[top] * self.earlier[top].conj()
                + self.now[size - top].conj() * self.earlier[size - top];
            let by_bin = 2.0 * std::f64::consts::PI * top as f64 / size as f64;
            let whole = C::from_polar(1.0, (by_bin * HOP as f64) as f32);
            let off = (moved * whole.conj()).arg();
            self.peaks.push(Peak {
                from,
                until,
                top,
                angle: (by_bin + f64::from(off) / HOP as f64).max(0.0),
                loudness: (from..until)
                    .map(|bin| self.power[bin].sqrt() * self.gain[bin])
                    .sum(),
            });
            from = until;
            peak = next;
        }
    }

    /// Bring the peaks back in step with each other.
    ///
    /// [`Self::follow`] lets every peak continue itself, so after a while the
    /// harmonics of one voice no longer line up. If the whole band were a plain
    /// copy of the file, only heard `d` frames late, every turn would follow
    /// from `d`. Find the `d` that explains the turns best, and pull each peak
    /// towards it, slowly enough that nothing sounds out of tune.
    fn fall_in(&mut self, slip: f64, scratch: &mut [C]) {
        let size = self.size;
        let (first, last) = self.bins().into_inner();
        // The inverse transform of the turns is their agreement with every
        // delay at once. `earlier` is free until the grain is put together.
        self.earlier.fill(ZERO);
        let mut total = 0.0;
        for bin in first..=last {
            let weight = self.power[bin].sqrt() * self.gain[bin];
            self.earlier[bin] = self.turn[bin] * weight;
            total += weight;
        }
        self.delay -= slip;
        if total < 1e-6 {
            return;
        }
        self.inverse
            .process_with_scratch(&mut self.earlier, scratch);
        let (agreed, reach) = (&self.earlier, self.reach);
        let score = |delay: f64| {
            let near = 1.0 - FAR * (delay / reach).powi(2) as f32;
            agreed[(delay as i64).rem_euclid(size as i64) as usize].re / total * near
        };
        let mut best = f32::MIN;
        if self.delay.abs() <= reach {
            best = score(self.delay.round()) + STAY;
        }
        let mut moved = None;
        let most = reach as i64;
        for delay in -most..=most {
            let score = score(delay as f64);
            if score > best {
                best = score;
                moved = Some(delay as f64);
            }
        }
        if let Some(mut delay) = moved {
            // The best score is a little nearer to 0 than the best agreement.
            // Left there, every move would turn a bass note the same way, and
            // that is a change of pitch.
            let mut agreement = self.agreement(delay);
            for step in [1.0, 0.25, 0.0625] {
                for way in [step, -step] {
                    for _ in 0..CLIMB {
                        let next = self.agreement(delay + way);
                        if next <= agreement {
                            break;
                        }
                        agreement = next;
                        delay += way;
                    }
                }
            }
            self.delay = delay;
        }
        let agreement = self.agreement(self.delay) / total;
        let pull = ((agreement - IN_STEP[0]) / (IN_STEP[1] - IN_STEP[0])).clamp(0.0, 1.0);
        for peak in &self.peaks {
            let aim = C::from_polar(1.0, (-peak.angle * self.delay) as f32);
            // A steady turn per hop is a change of frequency.
            let most = PULL * pull * (peak.angle * HOP as f64) as f32;
            let off = (aim * self.turn[peak.top].conj()).arg();
            let turn = C::from_polar(1.0, off.clamp(-most, most));
            for slot in &mut self.turn[peak.from..peak.until] {
                *slot *= turn;
            }
        }
    }

    /// How well a plain copy `delay` frames late explains the turns, summed
    /// over the loudness of the peaks.
    fn agreement(&self, delay: f64) -> f32 {
        self.peaks
            .iter()
            .map(|peak| {
                let along = C::from_polar(1.0, (peak.angle * delay) as f32);
                (self.turn[peak.top] * along).re * peak.loudness
            })
            .sum()
    }

    /// The attack is copied from the file, only shifted to the moment it is
    /// due. Every grain that holds the attack then agrees about it, which is
    /// what keeps it sharp. A bass note that was sounding already carries on
    /// as it was.
    fn copy_attack(&mut self, slot: usize, onset: Onset) {
        let shift = onset.due - onset.at;
        let per_bin = -2.0 * std::f64::consts::PI * shift / self.size as f64;
        let bass = (BASS * self.size as f32 / NOMINAL_RATE) as usize;
        self.delay = shift;
        for bin in self.bins() {
            self.turn_new[bin] = if bin >= bass || self.rise[slot][bin] > RISE {
                let angle = (per_bin * bin as f64) as f32;
                C::new(angle.cos(), angle.sin())
            } else {
                self.turn[bin]
            };
        }
    }

    /// Compare the sound after the middle of `cut` with the sound before it.
    fn compare(&mut self, slot: usize, cut: &[[f32; 2]], scratch: &mut [C]) {
        let size = self.size;
        let forward = &*self.forward;
        let old = &cut[SPAN - size..SPAN];
        transform(forward, &self.window, old, &mut self.earlier, scratch);
        let new = &cut[SPAN..][..size];
        transform(forward, &self.window, new, &mut self.now, scratch);
        let around = |spectrum: &[C], bin: usize| {
            (bin - 1..=bin + 1)
                .map(|bin| spectrum[bin].norm_sqr() + spectrum[(size - bin) % size].norm_sqr())
                .sum::<f32>()
        };
        // About -90 dB, so noise in a silence does not count as a sound.
        let floor = (size as f32 * 1e-5).powi(2);
        for bin in self.bins() {
            let ratio = (around(&self.now, bin) + floor) / (around(&self.earlier, bin) + floor);
            self.rise[slot][bin] = ratio.sqrt();
        }
    }
}

/// Tells hiss from tone in the longest grain, which sees the finest detail.
struct Hiss {
    /// How much of the hiss is made anew at this tempo.
    amount: f32,
    flat: Vec<f32>,
    /// Per bin of the longest grain, how much of it is made anew.
    share: Vec<f32>,
    /// Running sums of the power and of its logarithm.
    sums: Vec<[f32; 2]>,
    circle: Vec<C>,
    seed: u32,
}

impl Hiss {
    fn new() -> Self {
        Self {
            amount: 0.0,
            flat: vec![0.0; SPAN / 2 + 1],
            share: vec![0.0; SPAN / 2 + 1],
            sums: vec![[0.0; 2]; SPAN / 2 + 1],
            circle: (0..256)
                .map(|step| C::from_polar(1.0, step as f32 * PI / 128.0))
                .collect(),
            seed: 0x9E37_79B9,
        }
    }

    fn judge(&mut self, longest: &Band, amount: f32) {
        if amount <= 0.0 {
            if self.amount > 0.0 {
                self.flat.fill(0.0);
            }
            self.amount = 0.0;
            return;
        }
        self.amount = amount;
        let first = (HISS_FROM * SPAN as f32 / NOMINAL_RATE) as usize;
        let split = longest.split.is_some();
        let top = SPAN / 2;
        for bin in first - AROUND..top {
            let mirror = SPAN - bin;
            let (mut low, mut high) = (longest.now[bin], longest.now[mirror]);
            if split {
                low += longest.new[bin];
                high += longest.new[mirror];
            }
            let power = low.norm_sqr() + high.norm_sqr() + 1e-9;
            self.sums[bin] = [power, power.ln()];
        }
        let width = (2 * AROUND + 1) as f32;
        let mut sum = [0.0f64; 2];
        for bin in first - AROUND..first + AROUND {
            sum[0] += self.sums[bin][0] as f64;
            sum[1] += self.sums[bin][1] as f64;
        }
        for bin in first..top - AROUND {
            sum[0] += self.sums[bin + AROUND][0] as f64;
            sum[1] += self.sums[bin + AROUND][1] as f64;
            let flat = (sum[1] as f32 / width).exp() * width / sum[0] as f32;
            sum[0] -= self.sums[bin - AROUND][0] as f64;
            sum[1] -= self.sums[bin - AROUND][1] as f64;
            self.flat[bin] += (flat - self.flat[bin]) * (1.0 - SETTLE);
            let along = (self.flat[bin] - FLATNESS[0]) / (FLATNESS[1] - FLATNESS[0]);
            self.share[bin] = along.clamp(0.0, 1.0) * amount;
        }
    }

    /// A random turn, and a random pick from 0 to 4.
    fn draw(&mut self) -> (C, usize) {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 17;
        self.seed ^= self.seed << 5;
        let pick = (self.seed >> 8) % 5;
        (self.circle[(self.seed >> 24) as usize], pick as usize)
    }
}

impl Ear {
    fn new(rate: f32, planner: &mut FftPlanner<f32>) -> Self {
        let edges = [
            0.0, 90.0, 190.0, 400.0, 1_000.0, 2_500.0, 5_000.0, 9_000.0, 16_000.0,
        ];
        Self {
            fft: planner.plan_fft_forward(EAR),
            window: hann(EAR),
            work: vec![ZERO; EAR],
            edges: edges.map(|hz: f32| ((hz * EAR as f32 / rate).round() as usize).min(EAR / 2)),
            levels: [[f32::MAX; EAR_BANDS]; LOOK_BACK],
            masked: 0.0,
            novelty: [0.0; 2],
        }
    }

    fn deafen(&mut self) {
        self.levels = [[f32::MAX; EAR_BANDS]; LOOK_BACK];
        self.novelty = [0.0; 2];
    }

    /// True one hop after a peak in how fast the level rises.
    fn hears(&mut self, frames: &[[f32; 2]], scratch: &mut [C]) -> bool {
        transform(&*self.fft, &self.window, frames, &mut self.work, scratch);
        let mut energy = [0.0f32; EAR_BANDS];
        for (band, energy) in energy.iter_mut().enumerate() {
            *energy = (self.edges[band]..self.edges[band + 1])
                .map(|bin| self.work[bin].norm_sqr() + self.work[(EAR - bin) % EAR].norm_sqr())
                .sum();
        }
        // What is far below the rest of the mix is masked by it. That hides
        // the ripple of a decaying bass note in the empty bands above it.
        let loudest = energy.iter().copied().fold(0.0, f32::max);
        self.masked = loudest.max(self.masked * 0.7);
        let floor = (EAR as f32 * 3e-4).powi(2) + self.masked * MASK;
        let mut novelty = 0.0;
        let mut levels = [0.0; EAR_BANDS];
        for (band, level) in levels.iter_mut().enumerate() {
            *level = (energy[band] + floor).ln();
            let before = self.levels.iter().map(|levels| levels[band]);
            novelty += (*level - before.fold(f32::MIN, f32::max)).max(0.0);
        }
        self.levels.rotate_right(1);
        self.levels[0] = levels;
        let [older, last] = self.novelty;
        self.novelty = [last, novelty];
        last > NOVELTY && last >= older && last > novelty
    }
}

fn transform(
    fft: &dyn Fft<f32>,
    window: &[f32],
    frames: &[[f32; 2]],
    into: &mut [C],
    scratch: &mut [C],
) {
    for ((slot, frame), w) in into.iter_mut().zip(frames).zip(window) {
        *slot = C::new(frame[0] * w, frame[1] * w);
    }
    fft.process_with_scratch(into, scratch);
}

/// [`transform`] of the frames before `edge`.
fn transform_before(
    fft: &dyn Fft<f32>,
    window: &[f32],
    frames: &[[f32; 2]],
    edge: usize,
    into: &mut [C],
    scratch: &mut [C],
) {
    for (index, ((slot, frame), w)) in into.iter_mut().zip(frames).zip(window).enumerate() {
        let w = match edge.saturating_sub(index) {
            0 => 0.0,
            left if left >= SPLIT => *w,
            left => w * left as f32 / SPLIT as f32,
        };
        *slot = C::new(frame[0] * w, frame[1] * w);
    }
    fft.process_with_scratch(into, scratch);
}

/// The frame where the level jumps the most, in steps of 32.
fn attack(frames: &[[f32; 2]]) -> usize {
    const STEP: usize = 32;
    let mut energy = [1e-6f32; (HOP + EAR) / STEP];
    let mut last = frames[0];
    for (slot, block) in energy.iter_mut().zip(frames.chunks_exact(STEP)) {
        for frame in block {
            for channel in 0..2 {
                // Mostly the difference, so a hi-hat over a bass note counts.
                let edge = frame[channel] - last[channel];
                *slot += edge * edge + 0.002 * frame[channel] * frame[channel];
            }
            last = *frame;
        }
    }
    let mut best = (0.0, 0);
    for index in 2..energy.len() - 1 {
        let ratio = (energy[index] + energy[index + 1]) / (energy[index - 1] + energy[index - 2]);
        if ratio > best.0 {
            best = (ratio, index);
        }
    }
    best.1 * STEP
}

/// Scale that makes the squared windows of overlapping grains add to one.
fn overlap(size: usize) -> f32 {
    HOP as f32 / (size as f32 * 0.375)
}

/// How much of each frame after a reset the coming grains do not cover yet.
fn uncovered(window: &[f32]) -> Vec<f32> {
    let inset = (SPAN - window.len()) / 2;
    (0..SPAN)
        .map(|index| {
            let covered: f32 = (0..=index / HOP)
                .filter_map(|grain| window.get((index - grain * HOP).checked_sub(inset)?))
                .map(|w| w * w)
                .sum();
            1.0 - covered * overlap(window.len())
        })
        .collect()
}

/// 0 below the split, 1 above it, and a smooth crossing on a log scale.
fn crossing(hz: f32, split: f32) -> f32 {
    let along = (hz.max(1.0) / split * CROSSING).ln() / (2.0 * CROSSING.ln());
    0.5 - 0.5 * (PI * along.clamp(0.0, 1.0)).cos()
}

fn hann(size: usize) -> Vec<f32> {
    (0..size)
        .map(|index| 0.5 - 0.5 * (2.0 * PI * index as f32 / size as f32).cos())
        .collect()
}

impl std::fmt::Debug for KeyLock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("KeyLock")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two seconds of a chord with some hiss, and `kicks` thumps in it.
    fn attacks_heard(kicks: usize) -> usize {
        let mut seed = 1u32;
        let mut frames: Vec<[f32; 2]> = (0..96_000)
            .map(|index| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let hiss = (seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5;
                let t = index as f32 / NOMINAL_RATE;
                let chord: f32 = [110.0, 164.8, 196.0, 246.9, 293.7, 440.0, 1_318.5]
                    .map(|hz: f32| (2.0 * PI * hz * t).sin())
                    .iter()
                    .sum();
                [chord * 0.05 + hiss * 0.02; 2]
            })
            .collect();
        for kick in 0..kicks {
            for index in 0..9_600 {
                let t = index as f32 / NOMINAL_RATE;
                let thump = (2.0 * PI * (50.0 * t + 5.4 * (1.0 - (-t / 0.03).exp()))).sin();
                frames[6_000 + kick * 24_000 + index][0] += thump * (-t / 0.05).exp() * 0.8;
            }
        }
        let mut planner = FftPlanner::new();
        let mut ear = Ear::new(NOMINAL_RATE, &mut planner);
        let mut scratch = vec![ZERO; ear.fft.get_inplace_scratch_len()];
        (0..(frames.len() - EAR) / HOP)
            .filter(|hop| ear.hears(&frames[hop * HOP..][..EAR], &mut scratch))
            .count()
    }

    /// The flutter of a held chord used to count as dozens of attacks a
    /// second, and each one broke up the notes.
    #[test]
    fn only_attacks_are_heard_as_attacks() {
        assert_eq!(attacks_heard(0), 0);
        assert_eq!(attacks_heard(3), 3);
    }
}
