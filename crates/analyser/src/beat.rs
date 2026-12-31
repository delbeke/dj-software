//! Which part of the beat is the beat, and how the beat runs through the
//! track.
//!
//! The loudest rise in energy is often not the kick: an off-beat bass, or a
//! bass that swells back after the kick ducks it, rises further. So the beat
//! is not picked by one measure. The track is cut into sections of
//! [`SECTION_BEATS`], and each is folded onto one beat in [`BANDS`] frequency
//! bands. That pattern is compared with [`TEMPLATE`], the pattern a beat has
//! when its grid is right, at every place in the beat.
//!
//! Every section says where its beat is, and a straight line through those
//! places is the grid. A tempo that is a hundredth of a BPM out shows as a
//! line that leans, and a breakdown with no clear beat has little say.

use rustfft::num_complex::Complex32;
use rustfft::FftPlanner;

use crate::beat_template::TEMPLATE;
use crate::{parabola, worker_budget};

/// Frequency bands of a pattern.
pub(crate) const BANDS: usize = 24;
/// Places in one beat.
pub(crate) const BINS: usize = 24;
/// Numbers in a pattern: for each place and band, the level about its mean
/// and the rise about its mean.
pub(crate) const PATTERN: usize = BINS * BANDS * 2;

/// Edges of the bands in Hz.
const EDGES: [f64; BANDS + 1] = [
    25.0, 50.0, 75.0, 100.0, 130.0, 165.0, 200.0, 260.0, 330.0, 420.0, 540.0, 700.0, 900.0, 1150.0,
    1500.0, 1950.0, 2500.0, 3200.0, 4100.0, 5200.0, 6600.0, 8400.0, 10_500.0, 13_000.0, 16_000.0,
];

/// Beats in a section. Eight bars average out a fill, and are short enough
/// that a tempo 1% out still gives each section a clear beat.
const SECTION_BEATS: f64 = 32.0;

/// Frames of the band levels per second.
pub(crate) const FRAMES_PER_SECOND: u32 = 100;

/// The beat as a line: beats fall at `beat + n * period`, in samples.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Line {
    pub period: f64,
    /// A beat near the middle of the track.
    pub beat: f64,
}

/// The level of each band in dB, [`FRAMES_PER_SECOND`] times a second. Frame
/// `k` is centred on sample `k * step`.
pub(crate) struct Bands {
    levels: Vec<[f32; BANDS]>,
    step: f64,
}

impl Bands {
    pub(crate) fn measure(samples: &[f32], sample_rate: u32) -> Self {
        let step = (sample_rate / FRAMES_PER_SECOND) as usize;
        // 46 ms at 44.1 kHz: enough to tell a kick at 50 Hz from the bass.
        let size = if sample_rate > 60_000 { 4_096 } else { 2_048 };
        let window: Vec<f32> = (0..size)
            .map(|index| 0.5 - 0.5 * (std::f32::consts::TAU * index as f32 / size as f32).cos())
            .collect();
        let fft = FftPlanner::<f32>::new().plan_fft_forward(size);
        let edges = EDGES.map(|edge| {
            ((edge * size as f64 / f64::from(sample_rate)).round() as usize).clamp(1, size / 2)
        });
        let mut levels = vec![[0.0; BANDS]; samples.len() / step];
        // Whole pairs of frames per worker, because one FFT measures two.
        let share = levels.len().div_ceil(worker_budget()).next_multiple_of(2);
        std::thread::scope(|scope| {
            for (index, out) in levels.chunks_mut(share.max(2)).enumerate() {
                let (window, edges, fft) = (&window, &edges, &fft);
                let first = index * share.max(2);
                scope.spawn(move || {
                    let mut buffer = vec![Complex32::default(); size];
                    let mut scratch = vec![Complex32::default(); fft.get_inplace_scratch_len()];
                    for (pair, two) in out.chunks_mut(2).enumerate() {
                        let centre = (first + pair * 2) * step;
                        for (index, (slot, weight)) in buffer.iter_mut().zip(window).enumerate() {
                            let sample = |centre: usize| {
                                (centre + index)
                                    .checked_sub(size / 2)
                                    .and_then(|at| samples.get(at))
                                    .map_or(0.0, |sample| sample * weight)
                            };
                            *slot = Complex32::new(sample(centre), sample(centre + step));
                        }
                        fft.process_with_scratch(&mut buffer, &mut scratch);
                        measure_pair(&buffer, edges, two);
                    }
                });
            }
        });
        Self {
            levels,
            step: step as f64,
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.levels.len()
    }

    /// How well a beat of each of these lengths, in frames, fits at each
    /// frame. It is the score of one beat of a pattern, without the folding.
    pub(crate) fn fit(&self, periods: &[f64]) -> Vec<Vec<f32>> {
        const ROW: usize = BANDS * 2;
        let frames = self.levels.len();
        // The template about its mean, so the level of the music itself counts for
        // nothing.
        let mut wanted = [[0.0f32; ROW]; BINS];
        for column in 0..ROW {
            let mean = (0..BINS)
                .map(|bin| TEMPLATE[bin * ROW + column])
                .sum::<f32>()
                / BINS as f32;
            for bin in 0..BINS {
                wanted[bin][column] = TEMPLATE[bin * ROW + column] - mean;
            }
        }
        let mut heard = vec![[0.0f32; ROW]; frames];
        let mut previous = self.levels.first().copied().unwrap_or([0.0; BANDS]);
        for (row, levels) in heard.iter_mut().zip(&self.levels) {
            for band in 0..BANDS {
                row[band * 2] = levels[band] / 6.0;
                row[band * 2 + 1] = (levels[band] - previous[band]).clamp(0.0, 20.0) / 2.0;
            }
            previous = *levels;
        }
        let mut out = vec![Vec::new(); periods.len()];
        let share = periods.len().div_ceil(worker_budget()).max(1);
        std::thread::scope(|scope| {
            for (rows, periods) in out.chunks_mut(share).zip(periods.chunks(share)) {
                let (wanted, heard) = (&wanted, &heard);
                scope.spawn(move || {
                    for (out, period) in rows.iter_mut().zip(periods) {
                        let length = period.round() as usize;
                        let kernel: Vec<[f32; ROW]> = (0..length)
                            .map(|frame| {
                                let place = frame as f64 / length as f64 * BINS as f64;
                                let low = place as usize;
                                let part = (place - low as f64) as f32;
                                std::array::from_fn(|column| {
                                    (wanted[low][column] * (1.0 - part)
                                        + wanted[(low + 1) % BINS][column] * part)
                                        * (BINS as f32 / length as f32)
                                })
                            })
                            .collect();
                        *out = (0..heard.len())
                            .map(|at| {
                                let mut sums = [0.0f32; 8];
                                for (row, wanted) in heard[at..].iter().zip(&kernel) {
                                    for (row, wanted) in
                                        row.chunks_exact(8).zip(wanted.chunks_exact(8))
                                    {
                                        for lane in 0..8 {
                                            sums[lane] += row[lane] * wanted[lane];
                                        }
                                    }
                                }
                                sums.iter().sum()
                            })
                            .collect();
                    }
                });
            }
        });
        out
    }

    /// Each section folded onto one beat of `period` samples, counted from
    /// the first sample. What is left after the last whole section belongs to
    /// that section.
    pub(crate) fn patterns(&self, period: f64) -> Vec<Vec<f64>> {
        let beats = self.levels.len() as f64 * self.step / period;
        let sections = ((beats / SECTION_BEATS) as usize).max(1);
        let mut sums = vec![vec![0.0f64; PATTERN]; sections];
        let mut weights = vec![[0.0f64; BINS]; sections];
        let mut previous = self.levels.first().copied().unwrap_or([0.0; BANDS]);
        for (index, levels) in self.levels.iter().enumerate() {
            let beat = index as f64 * self.step / period;
            let section = ((beat / SECTION_BEATS) as usize).min(sections - 1);
            let place = beat.fract() * BINS as f64;
            let low = place as usize % BINS;
            let part = place - place.floor();
            for (bin, weight) in [(low, 1.0 - part), ((low + 1) % BINS, part)] {
                weights[section][bin] += weight;
                let row = &mut sums[section][bin * BANDS * 2..(bin + 1) * BANDS * 2];
                for band in 0..BANDS {
                    let rise = (levels[band] - previous[band]).clamp(0.0, 20.0);
                    row[band * 2] += weight * f64::from(levels[band]);
                    row[band * 2 + 1] += weight * f64::from(rise);
                }
            }
            previous = *levels;
        }
        for (sum, weight) in sums.iter_mut().zip(&weights) {
            for (row, weight) in sum.chunks_mut(BANDS * 2).zip(weight) {
                row.iter_mut().for_each(|value| *value /= weight.max(1e-3));
            }
            for column in 0..BANDS * 2 {
                let mean = (0..BINS)
                    .map(|bin| sum[bin * BANDS * 2 + column])
                    .sum::<f64>()
                    / BINS as f64;
                // Levels move by about 6 dB in a beat and rises by about 2.
                let scale = if column % 2 == 0 { 6.0 } else { 2.0 };
                for bin in 0..BINS {
                    let value = &mut sum[bin * BANDS * 2 + column];
                    *value = (*value - mean) / scale;
                }
            }
        }
        sums
    }
}

/// Two real frames went through one FFT, as its real and imaginary input.
/// Their spectra come apart by symmetry.
fn measure_pair(spectrum: &[Complex32], edges: &[usize; BANDS + 1], out: &mut [[f32; BANDS]]) {
    let size = spectrum.len();
    let norm = (size * size) as f32 / 16.0;
    for band in 0..BANDS {
        let low = edges[band];
        let high = edges[band + 1].max(low + 1);
        let mut power = [0.0f32; 2];
        for bin in low..high {
            let (here, mirror) = (spectrum[bin], spectrum[size - bin].conj());
            power[0] += (here + mirror).norm_sqr() * 0.25;
            power[1] += (here - mirror).norm_sqr() * 0.25;
        }
        for (levels, power) in out.iter_mut().zip(power) {
            levels[band] = (power / norm + 1e-10).log10() * 10.0;
        }
    }
}

/// How well the beat fits at each place of a pattern.
fn score(pattern: &[f64]) -> [f64; BINS] {
    let row = BANDS * 2;
    std::array::from_fn(|place| {
        (0..BINS)
            .map(|bin| {
                let heard = &pattern[(place + bin) % BINS * row..][..row];
                let wanted = &TEMPLATE[bin * row..][..row];
                heard
                    .iter()
                    .zip(wanted)
                    .map(|(a, b)| a * f64::from(*b))
                    .sum::<f64>()
            })
            .sum()
    })
}

/// Steps between two places when sections are lined up.
const FINE: usize = 8;
/// How much better, per section, a leaning line has to fit than a level one.
/// The tempo from the envelope is usually right to a few hundredths of a BPM,
/// and [`attack_line`] takes care of those.
const LEAN_GAIN: f64 = 0.15;

/// The line the beat follows through the sections: its place in the beat at
/// the middle of the track, and how far it moves from one section to the
/// next, both in beats.
///
/// The scores of all sections are added up along each line. A section with a
/// clear beat has a high peak, so it decides, and one without is nearly flat.
fn section_line(scores: &[[f64; BINS]]) -> (f64, f64) {
    const PLACES: usize = BINS * FINE;
    let fine: Vec<Vec<f64>> = scores
        .iter()
        .map(|score| {
            (0..PLACES)
                .map(|place| {
                    let part = (place % FINE) as f64 / FINE as f64;
                    let low = place / FINE;
                    score[low] * (1.0 - part) + score[(low + 1) % BINS] * part
                })
                .collect()
        })
        .collect();
    let middle = (scores.len() as f64 - 1.0) / 2.0;
    let along = |slip: f64| {
        let mut sum = [0.0f64; PLACES];
        for (index, row) in fine.iter().enumerate() {
            let shift = ((index as f64 - middle) * slip * PLACES as f64).round() as i64;
            let shift = shift.rem_euclid(PLACES as i64) as usize;
            for (place, slot) in sum.iter_mut().enumerate() {
                *slot += row[(place + shift) % PLACES];
            }
        }
        let best = (0..PLACES).fold(0, |a, b| if sum[b] > sum[a] { b } else { a });
        (sum[best], best as f64 / PLACES as f64)
    };
    let level = along(0.0);
    if scores.len() < 4 {
        return (level.1, 0.0);
    }
    let step = 2.0 / (PLACES as f64 * scores.len() as f64 / 2.0);
    let count = (0.45 / step) as i64;
    let mut best = (level.0, level.1, 0.0);
    for index in -count..=count {
        let slip = index as f64 * step;
        let (sum, place) = along(slip);
        if sum > best.0 {
            best = (sum, place, slip);
        }
    }
    if best.0 - level.0 > LEAN_GAIN * scores.len() as f64 {
        (best.1, best.2)
    } else {
        (level.1, 0.0)
    }
}

/// Seconds either side of the beat an attack is looked for. A bass that
/// swells back 55 ms after the kick is outside.
const REACH: f64 = 0.035;
/// How far, in seconds, the attack usually is from the place the pattern
/// gives. A place is about 20 ms wide.
const SPREAD: f64 = 0.02;
/// Seconds per step in the attack search.
const ATTACK_STEP: f64 = 0.0025;
/// The most a track drifts off the first tempo from start to end, in seconds.
const DRIFT: f64 = 0.08;

/// Moves the line onto the attacks: the offset and the drift over the whole
/// track that have the most attack under them in all sections together.
fn attack_line(attacks: &[f64], hop: f64, rate: f64, line: Line, sections: usize) -> Line {
    let steps = ((REACH + DRIFT / 2.0) / ATTACK_STEP).ceil() as i64 + 4;
    let width = (2 * steps + 1) as usize;
    let length = attacks.len() as f64 * hop;
    let mut rows = vec![vec![0.0f64; width]; sections];
    for (index, attack) in attacks.iter().enumerate() {
        if *attack == 0.0 {
            continue;
        }
        let at = index as f64 * hop;
        let from = (at - line.beat) / line.period;
        let offset = (from - from.round()) * line.period / rate / ATTACK_STEP + steps as f64;
        if offset < 0.0 || offset >= (width - 1) as f64 {
            continue;
        }
        let section = ((at / length * sections as f64) as usize).min(sections - 1);
        let low = offset as usize;
        let part = offset - low as f64;
        rows[section][low] += attack * (1.0 - part);
        rows[section][low + 1] += attack * part;
    }
    // A hop is two steps, so an attack is spread over about three hops.
    let kernel = [0.06, 0.12, 0.2, 0.24, 0.2, 0.12, 0.06];
    let mut mean = 0.0;
    for row in &mut rows {
        *row = (0..width)
            .map(|at| {
                kernel
                    .iter()
                    .enumerate()
                    .filter_map(|(index, weight)| {
                        Some(weight * row.get((at + index).checked_sub(3)?)?)
                    })
                    .sum()
            })
            .collect();
        mean += row.iter().sum::<f64>();
    }
    if mean <= 0.0 {
        return line;
    }
    let reach = (REACH / ATTACK_STEP) as i64;
    let drifts = if sections < 4 {
        0
    } else {
        (DRIFT / ATTACK_STEP) as i64
    };
    let mut best = (0.0, 0.0, 0.0);
    // The smallest drift first, so a tie keeps the tempo.
    for drift in (0..=drifts).flat_map(|drift| [drift, -drift]) {
        let sum = |offset: i64| -> f64 {
            rows.iter()
                .enumerate()
                .map(|(index, row)| {
                    let along = (index as f64 + 0.5) / sections as f64 - 0.5;
                    let at = offset + steps + (along * drift as f64).round() as i64;
                    row.get(at as usize).copied().unwrap_or(0.0)
                })
                .sum()
        };
        for offset in -reach..=reach {
            let here = sum(offset);
            let away = offset as f64 * ATTACK_STEP / SPREAD;
            let value = here * (away * away * -0.5).exp();
            if value > best.0 {
                let shift = parabola(sum(offset - 1), here, sum(offset + 1));
                best = (value, offset as f64 + shift, drift as f64);
            }
        }
    }
    let (_, offset, drift) = best;
    let period = line.period * (1.0 + drift * ATTACK_STEP * rate / length);
    // The offset was measured at the middle of the track.
    let middle = length / 2.0;
    let beat = line.beat + ((middle - line.beat) / line.period).round() * line.period;
    Line {
        period,
        beat: beat + offset * ATTACK_STEP * rate,
    }
}

/// Where the beats fall, from a first `period` in samples and the attack
/// envelope in hops of `hop` samples.
pub(crate) fn beat_line(bands: &Bands, attacks: &[f64], hop: f64, rate: f64, period: f64) -> Line {
    let length = bands.levels.len() as f64 * bands.step;
    let mut period = period;
    let mut pass = 0;
    loop {
        let scores: Vec<_> = bands.patterns(period).iter().map(|p| score(p)).collect();
        let (place, slip) = section_line(&scores);
        // A tempo that was out blurred the sections it was measured from, so
        // they are folded again at the better one.
        if slip != 0.0 && pass < 2 {
            period *= 1.0 + slip / SECTION_BEATS;
            pass += 1;
            continue;
        }
        let middle = (length / 2.0 / period - place).round();
        let line = Line {
            period,
            beat: (middle + place) * period,
        };
        return attack_line(attacks, hop, rate, line, scores.len());
    }
}
