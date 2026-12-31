//! A first beat grid: one tempo for the whole track, from the onset envelope.
//! The few tracks whose tempo changes get their beats one by one, in
//! `changes.rs`.
//!
//! This is the grid sync can lock to before a heavier model exists. It does
//! not open the sound card and it does not write the library. A caller copies
//! [`EstimatedGrid`] onto a deck. The picture of the track is [`waveform`],
//! measured separately from this tempo estimate. The key is
//! [`estimate_key`] and the replay-gain measurement is [`measure_loudness`].
//!
//! The envelope is the whole file, so a downbeat or a tempo that shows up
//! late still decides the grid. A long file sums that envelope a hop at a
//! time on more than one worker. The tempo is the beat frequency of that
//! envelope that is strongest together with its multiples, so a period that
//! is not a whole number of hops is not split between its two neighbours,
//! and a pattern that repeats every bar is not read at 3/4 or 5/4 of it.
//! Where the beat falls, and the last hundredths of the tempo, come from the
//! pattern of the beat in every section of the track, in `beat.rs`.

mod beat;
mod beat_template;
mod changes;
mod fft;
mod key;
mod loudness;
mod parts;
mod waveform;

pub use key::{estimate_key, Key};
pub use loudness::{measure_loudness, Loudness};
pub use parts::{find_parts, find_parts_along, Part, PartKind};
pub use waveform::{
    decode_waveform, encode_waveform, measure_waveform, Waveform, SLICES_PER_SECOND, WAVEFORM_MAGIC,
};

/// Which estimator measured a stored grid. The library keeps it with the
/// grid, and a grid from an older one is measured again.
///
/// 1 was a tempo of whole 5 ms hops with the grid on the first loud sound.
/// 2 refines the tempo against the whole file and fits the beat phase.
/// 3 puts the beat on the start of its attack, and lets a quiet intro's
/// beats start the grid.
/// 4 scores a tempo with its multiples, so a bar pattern is not read at 3/4
/// or 5/4 of the tempo.
/// 5 finds the beat by the pattern of the whole beat in every section, fits
/// one line through the sections, and takes a whole tempo when that fits.
/// 6 follows the beats of a track whose tempo clearly changes, in
/// `changes.rs`. Every other track gets the grid of 5.
pub const GRID_VERSION: i64 = 6;

/// A fixed grid. `origin_frame` is the first beat that has an attack under
/// it, on the phase that fits the onsets of the whole track.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EstimatedGrid {
    pub bpm: f64,
    pub origin_frame: f64,
}

/// Hops before a second worker is worth starting. Ten seconds at one hop
/// per 5 ms.
const PARALLEL_HOPS: usize = 2_000;

/// A fixed grid, and the frame of every beat when the track does not keep
/// that tempo. The first of those is the first beat of a bar, as in a fixed
/// grid.
#[derive(Debug, Clone, PartialEq)]
pub struct EstimatedBeats {
    pub grid: EstimatedGrid,
    pub changes: Option<Vec<f64>>,
}

/// The grid of [`estimate_grid`], and the beats one by one for the few tracks
/// whose tempo clearly changes.
pub fn estimate_beats(samples: &[f32], sample_rate: u32) -> Option<EstimatedBeats> {
    let Measured {
        grid,
        bands,
        attacks,
        hop,
    } = measure_grid(samples, sample_rate)?;
    let rate = f64::from(sample_rate);
    let changes = changes::follow(&bands, &attacks, hop, rate, grid.bpm, grid.origin_frame);
    Some(EstimatedBeats { grid, changes })
}

/// Estimate a single BPM and the frame of the first beat.
///
/// `samples` is mono, and the whole buffer is read. A downbeat after the
/// opening, or a tempo that only settles later, still moves the grid.
/// Returns nothing when the buffer is shorter than a second or has no
/// onsets, which is silence rather than a guess of 120.
pub fn estimate_grid(samples: &[f32], sample_rate: u32) -> Option<EstimatedGrid> {
    Some(measure_grid(samples, sample_rate)?.grid)
}

/// The grid, and what it was measured from.
struct Measured {
    grid: EstimatedGrid,
    bands: beat::Bands,
    /// In hops of `hop` samples.
    attacks: Vec<f64>,
    hop: f64,
}

fn measure_grid(samples: &[f32], sample_rate: u32) -> Option<Measured> {
    if sample_rate < 1_000 || samples.len() < sample_rate as usize {
        return None;
    }
    let Tempo {
        energy,
        hop,
        period,
    } = envelope_tempo(samples, sample_rate)?;
    let rate = f64::from(sample_rate);
    let hop = hop as f64;
    let attacks = log_flux(&energy);
    let bands = beat::Bands::measure(samples, sample_rate);
    let line = beat::beat_line(&bands, &attacks, hop, rate, period * hop);
    let bpm = whole_tempo(60.0 * rate / line.period, samples.len() as f64 / rate);
    let period = 60.0 * rate / bpm;
    // The line's beat is near the middle, so a tempo rounded here moves the
    // two ends by half the drift each.
    let first = first_beat(&attacks, period / hop, line.beat.rem_euclid(period) / hop);
    let grid = EstimatedGrid {
        bpm,
        origin_frame: first * hop,
    };
    Some(Measured {
        grid,
        bands,
        attacks,
        hop,
    })
}

/// The energy of each hop, the samples in a hop, and the beat in hops.
struct Tempo {
    energy: Vec<f64>,
    hop: usize,
    period: f64,
}

/// The tempo of the whole envelope. It says how long a beat is and not where
/// it falls.
fn envelope_tempo(samples: &[f32], sample_rate: u32) -> Option<Tempo> {
    // 5 ms hops. 48 kHz lands on an integer, so a click on a beat is one bin.
    let hop = (sample_rate / 200) as usize;
    if hop == 0 {
        return None;
    }
    let energy = hop_energy(samples, hop);
    if energy.len() < 8 {
        return None;
    }

    let mut flux = vec![0.0; energy.len()];
    flux[0] = energy[0];
    for index in 1..energy.len() {
        flux[index] = (energy[index] - energy[index - 1]).max(0.0);
    }
    let peak = flux.iter().copied().fold(0.0, f64::max);
    if peak <= 1e-12 {
        return None;
    }

    // Periods, in hops, of 70–180 BPM. A 120 BPM click also repeats at 60,
    // which is outside the window.
    let shortest = 60.0 * sample_rate as f64 / (180.0 * hop as f64);
    let longest = 60.0 * sample_rate as f64 / (70.0 * hop as f64);
    let coarse = strongest_period(&flux, shortest, longest)?;
    let period = refine_period(&flux, coarse);
    Some(Tempo {
        energy,
        hop,
        period,
    })
}

/// The grid of a track and the pattern of its beat, averaged over its
/// sections and folded from the first sample at the grid's tempo. It is what
/// `experiments/beat_template.py` learns the template from, and nothing in
/// the app calls it.
pub fn beat_pattern(samples: &[f32], sample_rate: u32) -> Option<(EstimatedGrid, Vec<f64>)> {
    let Measured { grid, bands, .. } = measure_grid(samples, sample_rate)?;
    let patterns = bands.patterns(60.0 * f64::from(sample_rate) / grid.bpm);
    let mean = (0..beat::PATTERN)
        .map(|index| patterns.iter().map(|p| p[index]).sum::<f64>() / patterns.len() as f64)
        .collect();
    Some((grid, mean))
}

/// How far, in seconds from the start of a track to its end, a tempo may
/// move to be a whole number.
const WHOLE_TEMPO_DRIFT: f64 = 0.015;

/// Dance music is made at a whole tempo, and the last few thousandths of a
/// BPM are below what the measurement can tell. The whole number is taken
/// when the grid ends up in the same place, so a tempo that is not whole
/// loses nothing by it.
fn whole_tempo(bpm: f64, seconds: f64) -> f64 {
    let whole = bpm.round();
    if ((whole / bpm - 1.0) * seconds).abs() <= WHOLE_TEMPO_DRIFT {
        whole
    } else {
        bpm
    }
}

/// How much louder each hop is than the one before, in log energy.
///
/// The tempo comes from the plain energy difference, where a loud bar counts
/// for more. Where the beat starts needs the ratio instead (Bello et al.
/// 2005, Dixon 2006): a kick whose bass swells for 80 ms after its click has
/// the largest energy step at the top of the swell, while the largest ratio
/// is the click, out of the quiet before it. The ratio also keeps a quiet
/// intro's beats in proportion to the loud drop. The floor, 30 dB under the
/// track's mean, keeps the noise in a silence from counting as attacks. The
/// file starts from that floor, so a beat on the first hop is an attack.
fn log_flux(energy: &[f64]) -> Vec<f64> {
    let mean = energy.iter().sum::<f64>() / energy.len().max(1) as f64;
    if mean <= 0.0 {
        return vec![0.0; energy.len()];
    }
    let floor = mean * 1e-3;
    let mut previous = floor.ln();
    energy
        .iter()
        .map(|value| {
            let level = (value + floor).ln();
            let rise = (level - previous).max(0.0);
            previous = level;
            rise
        })
        .collect()
}

/// The first beat of that phase that has an attack under it, in hops.
///
/// An intro of silence or a sound that is off the beat does not start the
/// grid, and a quiet intro whose beats are beats does. A beat counts when
/// the attack nearest it is four times the median attack between it and the
/// next beat, so it stands out from its own surroundings however loud the
/// rest of the track is, and when the three beats after it count too, so
/// one stray hit on the phase does not start the grid early. A track where
/// no run of four stands out falls back to the first beat with a third of
/// a typical beat's attack.
fn first_beat(flux: &[f64], period: f64, phase: f64) -> f64 {
    let reach = (period / 16.0).max(2.0);
    // A phase a hair under one period is a beat on the first frame.
    let start = if phase - period >= -reach {
        phase - period
    } else {
        phase
    };
    let mut beats = Vec::new();
    let mut beat = start;
    while beat < flux.len() as f64 {
        beats.push(beat);
        beat += period;
    }
    if beats.is_empty() {
        return phase;
    }
    (start + first_attack(flux, &beats, period) as f64 * period).max(0.0)
}

/// The same for `beats` that are given, about `period` hops apart.
fn first_attack(flux: &[f64], beats: &[f64], period: f64) -> usize {
    const RUN: usize = 4;
    let reach = (period / 16.0).max(2.0);
    let last = flux.len() - 1;
    let strength = |beat: f64| {
        let low = ((beat - reach).floor().max(0.0) as usize).min(last);
        let high = ((beat + reach).ceil().max(0.0) as usize).min(last);
        flux[low..=high].iter().copied().fold(0.0, f64::max)
    };
    let mut between = Vec::new();
    let mut background = |beat: f64| {
        let low = ((beat + reach).ceil().max(0.0) as usize).min(last);
        let high = ((beat + period - reach).floor().max(0.0) as usize).min(last);
        between.clear();
        between.extend_from_slice(&flux[low..=high.max(low)]);
        let middle = between.len() / 2;
        *between.select_nth_unstable_by(middle, f64::total_cmp).1
    };
    let strengths: Vec<f64> = beats.iter().map(|beat| strength(*beat)).collect();
    let stands_out: Vec<bool> = beats
        .iter()
        .zip(&strengths)
        .map(|(beat, value)| *value > 0.0 && *value >= 4.0 * background(*beat))
        .collect();
    let mut sorted = strengths.clone();
    sorted.sort_by(f64::total_cmp);
    let typical = match sorted[sorted.len() * 3 / 4] {
        value if value > 0.0 => value,
        _ => sorted[sorted.len() - 1],
    };
    (0..strengths.len().saturating_sub(RUN - 1))
        .find(|&index| {
            (index..index + RUN).all(|beat| stands_out[beat] && strengths[beat] >= typical / 6.0)
        })
        .or_else(|| strengths.iter().position(|value| *value >= typical / 3.0))
        .unwrap_or(0)
}

/// Hops summed into one block before the period search. The beat is a few
/// hertz and a block is 40 ms, so the sum keeps the beat and costs an eighth.
const REFINE_BLOCK: usize = 8;

/// The lag walk only knows whole hops: at 128 BPM a 5 ms hop is a third of
/// a BPM, and that error is most of a second by the end of a five-minute
/// track. This finds the period, in fractional hops, whose beat frequency is
/// strongest across the whole envelope.
///
/// The score is the magnitude of the envelope's Fourier component at one
/// beat per period. Its peak narrows as the file gets longer, so a long
/// track pins the tempo closer, which is what keeps its end on the grid.
fn refine_period(flux: &[f64], lag: f64) -> f64 {
    let blocks = tapered_blocks(flux);
    // Block `j` is centred on hop `j * REFINE_BLOCK` plus half a block.
    let centre = |index: usize| (index * REFINE_BLOCK) as f64 + REFINE_BLOCK as f64 * 0.5;
    let score = |period: f64| {
        let (mut re, mut im) = (0.0, 0.0);
        for (index, value) in blocks.iter().enumerate() {
            if *value == 0.0 {
                continue;
            }
            let turn = (centre(index) / period).fract();
            let (sin, cos) = (std::f64::consts::TAU * turn).sin_cos();
            re += value * cos;
            im += value * sin;
        }
        re * re + im * im
    };

    // The tapered main lobe is about twice period² / length hops wide. Step
    // a quarter of that so the walk cannot step over it, then close in.
    let length = flux.len().max(1) as f64;
    let lobe = 2.0 * lag * lag / length;
    let mut step = (lobe / 4.0).clamp(1e-4, 0.05);
    let (mut low, mut high) = (lag - 1.0, lag + 1.0);
    let mut best = lag;
    for _ in 0..3 {
        let count = ((high - low) / step).ceil() as usize;
        let mut best_score = f64::MIN;
        let mut scores = Vec::with_capacity(count + 1);
        for index in 0..=count {
            let period = low + index as f64 * step;
            let value = score(period);
            scores.push(value);
            if value > best_score {
                best_score = value;
                best = period;
            }
        }
        let at = ((best - low) / step).round() as usize;
        if at > 0 && at < scores.len() - 1 {
            best += step * parabola(scores[at - 1], scores[at], scores[at + 1]);
        }
        low = best - step;
        high = best + step;
        step /= 8.0;
    }
    best
}

/// The envelope in blocks of [`REFINE_BLOCK`] hops, under a Hann taper over
/// the file. Without the taper the edges of a short file leak the
/// envelope's own average into the beat's peak and lean it sideways; it
/// costs a lobe twice as wide.
fn tapered_blocks(flux: &[f64]) -> Vec<f64> {
    let count = flux.len().div_ceil(REFINE_BLOCK);
    flux.chunks(REFINE_BLOCK)
        .enumerate()
        .map(|(index, block)| {
            let turn = (index as f64 + 0.5) / count as f64;
            let taper = 0.5 - 0.5 * (std::f64::consts::TAU * turn).cos();
            taper * block.iter().sum::<f64>()
        })
        .collect()
}

/// Multiples of a candidate beat frequency that count towards it.
const HARMONICS: usize = 4;

/// The period, in hops, whose beat frequency and its multiples are
/// strongest in the whole envelope, between `shortest` and `longest`.
/// Nothing when the envelope has no such component.
///
/// A walk over whole-hop lags splits a period like 98.4 hops between lags
/// 98 and 99, and an unrelated lag can then score higher than either. The
/// spectrum of the envelope has one peak for that period wherever it falls.
/// It is padded so a bin is a small part of the peak, and [`refine_period`]
/// pins it from there.
///
/// A pattern that repeats every bar puts peaks at every quarter of the beat
/// frequency. In a 3-3-2 kick or a hip-hop beat the third or fifth of them
/// can be louder than the beat, which read as 3/4 or 5/4 of the tempo. A
/// beat also has peaks at twice, three and four times its frequency, and
/// those bar peaks do not, so each candidate is scored with its first
/// [`HARMONICS`] multiples. The score adds magnitudes, not power, so one
/// loud peak does not outvote the rest of the row.
fn strongest_period(flux: &[f64], shortest: f64, longest: f64) -> Option<f64> {
    let blocks = tapered_blocks(flux);
    let size = (blocks.len() * 4).next_power_of_two().max(1_024);
    let mut re = vec![0.0; size];
    let mut im = vec![0.0; size];
    re[..blocks.len()].copy_from_slice(&blocks);
    fft::fft(&mut re, &mut im);
    // Bin `k` is `k` cycles per `size` blocks.
    let hops = (size * REFINE_BLOCK) as f64;
    let low = (hops / longest).floor().max(1.0) as usize;
    let high = ((hops / shortest).ceil() as usize).min(size / 2 - 1);
    if low > high {
        return None;
    }
    let power = |bin: usize| re[bin] * re[bin] + im[bin] * im[bin];
    // Multiple `h` of bin `k` lies within h/2 bins of h·k, because `k`
    // itself is only known to half a bin.
    let score = |bin: usize| {
        let mut sum = power(bin).sqrt();
        for multiple in 2..=HARMONICS {
            let centre = (multiple * bin) as f64;
            let from = (centre - multiple as f64 / 2.0).round() as usize;
            let to = ((centre + multiple as f64 / 2.0).round() as usize).min(size / 2 - 1);
            if from > to {
                break;
            }
            sum += (from..=to).map(power).fold(0.0, f64::max).sqrt();
        }
        sum
    };
    let mut best = low;
    let mut best_score = score(low);
    for bin in low + 1..=high {
        let value = score(bin);
        if value > best_score {
            best = bin;
            best_score = value;
        }
    }
    if power(best) <= 1e-24 {
        return None;
    }
    let shift = parabola(power(best - 1), power(best), power(best + 1));
    let period = hops / (best as f64 + shift);
    Some(period.clamp(shortest, longest))
}

/// Offset of a peak between three equally spaced samples, in samples.
fn parabola(left: f64, middle: f64, right: f64) -> f64 {
    let denominator = left - 2.0 * middle + right;
    if denominator >= 0.0 {
        return 0.0;
    }
    (0.5 * (left - right) / denominator).clamp(-0.5, 0.5)
}

fn worker_budget() -> usize {
    static BUDGET: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *BUDGET.get_or_init(|| {
        std::thread::available_parallelism()
            .map(|cpus| cpus.get().clamp(1, 4))
            .unwrap_or(1)
    })
}

/// Mean square of each hop. Each hop is summed on its own, in sample order,
/// so splitting the file across workers does not change a bin.
fn hop_energy(samples: &[f32], hop: usize) -> Vec<f64> {
    let hops = samples.len() / hop;
    let threads = if hops < PARALLEL_HOPS {
        1
    } else {
        worker_budget().min(hops)
    };
    if threads == 1 {
        let mut energy = Vec::with_capacity(hops);
        for hop_samples in samples[..hops * hop].chunks_exact(hop) {
            energy.push(mean_square(hop_samples));
        }
        return energy;
    }
    let mut energy = vec![0.0; hops];
    let chunk = hops.div_ceil(threads);
    std::thread::scope(|scope| {
        for (chunk_index, out) in energy.chunks_mut(chunk).enumerate() {
            let start = chunk_index * chunk * hop;
            let end = start + out.len() * hop;
            let slice = &samples[start..end];
            scope.spawn(move || {
                for (slot, hop_samples) in out.iter_mut().zip(slice.chunks_exact(hop)) {
                    *slot = mean_square(hop_samples);
                }
            });
        }
    });
    energy
}

fn mean_square(samples: &[f32]) -> f64 {
    let mut sum = 0.0f64;
    for sample in samples {
        let value = *sample as f64;
        sum += value * value;
    }
    sum / samples.len() as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clicks(sample_rate: u32, bpm: f64, origin: usize, seconds: u32) -> Vec<f32> {
        let frames = (sample_rate * seconds) as usize;
        let mut samples = vec![0.0; frames];
        let period = (sample_rate as f64 * 60.0 / bpm).round() as usize;
        let mut frame = origin;
        while frame < frames {
            samples[frame] = 1.0;
            frame += period;
        }
        samples
    }

    #[test]
    fn a_click_track_at_120_lands_on_120() {
        let rate = 48_000;
        let grid = estimate_grid(&clicks(rate, 120.0, 0, 8), rate).expect("grid");
        assert!((grid.bpm - 120.0).abs() < 0.5, "bpm {}", grid.bpm);
        assert!(
            grid.origin_frame.abs() < 500.0,
            "origin {}",
            grid.origin_frame
        );
    }

    #[test]
    fn the_first_beat_can_sit_after_silence() {
        let rate = 48_000;
        let origin = 24_000;
        let grid = estimate_grid(&clicks(rate, 120.0, origin, 8), rate).expect("grid");
        assert!((grid.bpm - 120.0).abs() < 0.5, "bpm {}", grid.bpm);
        assert!(
            (grid.origin_frame - origin as f64).abs() < 500.0,
            "origin {}",
            grid.origin_frame
        );
    }

    /// A fractional tempo over a whole track. The grid's beat count from the
    /// first click to the last has to land on the last click, not a few
    /// hundred milliseconds beside it.
    #[test]
    fn a_fractional_tempo_stays_on_the_beat_for_six_minutes() {
        let rate = 44_100;
        for bpm in [123.37, 127.9, 90.25, 174.6] {
            let (samples, beats) = bursts(rate, bpm, 0.731, 360.0);
            let grid = estimate_grid(&samples, rate).expect("grid");
            let period = 60.0 * rate as f64 / grid.bpm;
            let first = beats[0];
            let last = *beats.last().unwrap();
            let count = ((last - first) / (60.0 * rate as f64 / bpm)).round();
            let drift = (count * period - (last - first)).abs() / rate as f64;
            assert!(
                drift < 0.005,
                "{bpm} BPM measured {} drifts {:.1} ms over {count} beats",
                grid.bpm,
                drift * 1_000.0
            );
        }
    }

    /// A short file has few beats to pin the tempo, and its edges must not
    /// lean the estimate: hops that land exactly on every click at 120, and
    /// a fractional tempo over twenty seconds.
    #[test]
    fn a_short_file_is_not_pulled_off_its_tempo() {
        let rate = 48_000;
        let grid = estimate_grid(&clicks(rate, 120.0, 0, 8), rate).expect("grid");
        assert!(
            (grid.bpm - 120.0).abs() < 0.01,
            "8 s at 120 read {}",
            grid.bpm
        );
        for bpm in [123.37, 97.5] {
            let (samples, _) = bursts(44_100, bpm, 0.2, 20.0);
            let grid = estimate_grid(&samples, 44_100).expect("grid");
            assert!(
                (grid.bpm - bpm).abs() < 0.02,
                "20 s at {bpm} read {}",
                grid.bpm
            );
        }
    }

    /// A short decaying tone at every beat, placed on the exact fractional
    /// frame, with a quiet bed of noise under it. Returns the beat frames.
    fn bursts(rate: u32, bpm: f64, start: f64, seconds: f64) -> (Vec<f32>, Vec<f64>) {
        let frames = (seconds * rate as f64) as usize;
        let mut samples: Vec<f32> = (0..frames)
            .map(|index| ((index.wrapping_mul(2_654_435_761) >> 7) % 1_000) as f32 * 2e-5 - 0.01)
            .collect();
        let period = 60.0 * rate as f64 / bpm;
        let mut beats = Vec::new();
        let mut beat = start * rate as f64;
        while beat < frames as f64 {
            add_burst(&mut samples, rate, beat, 0.8);
            beats.push(beat);
            beat += period;
        }
        (samples, beats)
    }

    fn add_burst(samples: &mut [f32], rate: u32, at: f64, amp: f32) {
        let begin = at.ceil() as usize;
        let length = rate as usize / 25;
        for offset in 0..length {
            let Some(slot) = samples.get_mut(begin + offset) else {
                break;
            };
            let t = (begin + offset) as f64 - at;
            let decay = (-t / (rate as f64 * 0.008)).exp();
            *slot += amp * (decay * (t / rate as f64 * 900.0 * std::f64::consts::TAU).sin()) as f32;
        }
    }

    #[test]
    fn silence_is_not_a_tempo() {
        let rate = 48_000;
        assert!(estimate_grid(&vec![0.0; rate as usize * 2], rate).is_none());
    }

    #[test]
    fn a_downbeat_after_the_opening_matches_the_full_file() {
        let rate = 48_000;
        for start in [50.0, 48.0, 47.5, 47.4] {
            let samples = train(rate, &[(120.0, start, 80.0, 1.0)]);
            let full = full_file_grid(&samples, rate).expect("full file");
            let grid = estimate_grid(&samples, rate).expect("grid");
            assert!(
                (full.bpm - 120.0).abs() < 0.5,
                "full file at {start}s is {}",
                full.bpm
            );
            let origin = start * rate as f64;
            assert!(
                (grid.origin_frame - origin).abs() < 500.0,
                "origin {} at {start}s",
                grid.origin_frame
            );
            same_grid(grid, full);
        }
    }

    #[test]
    fn a_tempo_that_settles_later_matches_the_full_file() {
        let rate = 48_000;
        let two_clicks = {
            let mut samples = vec![0.0; rate as usize * 120];
            samples[0] = 1.0;
            samples[(rate as f64 * 0.8) as usize] = 1.0;
            lay(&mut samples, rate, 120.0, 55.0, 120.0, 1.0);
            samples
        };
        let settled = full_file_grid(&two_clicks, rate).expect("full file");
        assert!(
            (settled.bpm - 120.0).abs() < 0.5,
            "two early clicks then 120 settled at {}",
            settled.bpm
        );
        same_grid(estimate_grid(&two_clicks, rate).expect("grid"), settled);

        let later_130 = train(rate, &[(90.0, 0.0, 20.0, 1.0), (130.0, 50.0, 120.0, 1.0)]);
        let full_130 = full_file_grid(&later_130, rate).expect("full file");
        assert!(
            (full_130.bpm - 130.4).abs() < 0.5,
            "90 then 130 settled at {}",
            full_130.bpm
        );
        same_grid(estimate_grid(&later_130, rate).expect("grid"), full_130);

        let later_fast = train(
            rate,
            &[(100.0, 0.0, 40.0, 1.0), (1_000.0 / 7.0, 40.0, 120.0, 1.0)],
        );
        let full_fast = full_file_grid(&later_fast, rate).expect("full file");
        assert!(
            (full_fast.bpm - 142.857).abs() < 0.5,
            "100 then 142.857 settled at {}",
            full_fast.bpm
        );
        same_grid(estimate_grid(&later_fast, rate).expect("grid"), full_fast);
    }

    /// A louder hit a minute in does not move the first beat there.
    #[test]
    fn a_louder_sample_later_in_the_file_keeps_the_first_beat() {
        let rate = 48_000;
        let mut samples = clicks(rate, 120.0, 0, 90);
        let at = 60 * rate as usize;
        samples[at] = 2.0;
        let full = full_file_grid(&samples, rate).expect("full file");
        let grid = estimate_grid(&samples, rate).expect("grid");
        same_grid(grid, full);
        assert!(
            grid.origin_frame.abs() < 500.0,
            "origin {}",
            grid.origin_frame
        );
    }

    /// A crash before the music, louder than any beat and off the beat. The
    /// grid starts on the first beat, and the beat at the end of the track
    /// is still under the grid.
    #[test]
    fn a_sound_before_the_first_beat_does_not_start_the_grid() {
        let rate = 44_100;
        for (bpm, start, crash) in [(126.5, 1.2, 0.37), (93.8, 2.05, 0.6), (140.0, 0.9, 0.1)] {
            let (mut samples, beats) = bursts(rate, bpm, start, 240.0);
            add_burst(&mut samples, rate, crash * rate as f64, 1.0);
            let grid = estimate_grid(&samples, rate).expect("grid");
            let error = (grid.origin_frame - beats[0]) / rate as f64;
            assert!(
                error.abs() < 0.003,
                "{bpm} BPM: first beat at {:.4}s, expected {start}s",
                grid.origin_frame / rate as f64
            );
            let period = 60.0 * rate as f64 / grid.bpm;
            let last = *beats.last().unwrap();
            let count = ((last - grid.origin_frame) / period).round();
            let end = (grid.origin_frame + count * period - last) / rate as f64;
            assert!(
                end.abs() < 0.005,
                "{bpm} BPM: grid is {:.1} ms off the last beat",
                end * 1_000.0
            );
        }
    }

    /// Beats on the even eighths with louder hits on the odd ones in the
    /// first bars only. The phase comes from the whole track, so the grid
    /// sits on the beat and not on the early off-beat hits.
    #[test]
    fn an_off_beat_intro_does_not_set_the_phase() {
        let rate = 44_100;
        let bpm = 124.0;
        let period = 60.0 * rate as f64 / bpm;
        let (mut samples, beats) = bursts(rate, bpm, 4.0, 180.0);
        for index in 0..8 {
            let at = 4.0 * rate as f64 - period * 0.5 - index as f64 * period;
            if at > 0.0 {
                add_burst(&mut samples, rate, at, 1.0);
            }
        }
        let grid = estimate_grid(&samples, rate).expect("grid");
        let offset = ((grid.origin_frame - beats[0]) / period).rem_euclid(1.0);
        let offset = offset.min(1.0 - offset) * period / rate as f64;
        assert!(
            offset < 0.003,
            "grid is {:.1} ms off the beat",
            offset * 1_000.0
        );
    }

    /// A house kick: a 2 ms click, then a 55 Hz bass that swells for 80 ms
    /// and dies away over 150 ms. Most of its energy arrives at the top of
    /// the swell, but the beat is where the click is.
    fn add_kick(samples: &mut [f32], rate: u32, at: f64, amp: f32) {
        let rate_f = rate as f64;
        let begin = at.ceil() as usize;
        let length = (0.25 * rate_f) as usize;
        for offset in 0..length {
            let Some(slot) = samples.get_mut(begin + offset) else {
                break;
            };
            let t = ((begin + offset) as f64 - at) / rate_f;
            let click = if t < 0.002 {
                (t * 3_000.0 * std::f64::consts::TAU).sin() * 0.3
            } else {
                0.0
            };
            let swell = if t < 0.08 {
                t / 0.08
            } else {
                (-(t - 0.08) / 0.05).exp()
            };
            let bass = swell * (t * 55.0 * std::f64::consts::TAU).sin();
            *slot += amp * (click + bass) as f32;
        }
    }

    /// Kicks from `start` for `seconds`, on a quiet noise bed, as frames of
    /// each kick's click.
    fn kicks(rate: u32, bpm: f64, start: f64, seconds: f64) -> (Vec<f32>, Vec<f64>) {
        let (mut samples, _) = bursts(rate, bpm, seconds, seconds);
        let period = 60.0 * rate as f64 / bpm;
        let mut beats = Vec::new();
        let mut beat = start * rate as f64;
        while beat < samples.len() as f64 {
            add_kick(&mut samples, rate, beat, 0.8);
            beats.push(beat);
            beat += period;
        }
        (samples, beats)
    }

    /// One bar of kicks repeated for `seconds` on a quiet noise bed. A hit is
    /// its place in the bar in 16th notes and its level.
    fn bar_pattern(rate: u32, bpm: f64, hits: &[(f64, f32)], seconds: f64) -> Vec<f32> {
        let (mut samples, _) = bursts(rate, bpm, seconds, seconds);
        let sixteenth = 15.0 * rate as f64 / bpm;
        let mut bar = 0.0;
        while bar < samples.len() as f64 {
            for (place, amp) in hits {
                add_kick(&mut samples, rate, bar + place * sixteenth, *amp);
            }
            bar += 16.0 * sixteenth;
        }
        samples
    }

    #[test]
    fn a_three_three_two_kick_is_not_read_at_three_quarters() {
        // Kicks on 1, the and of 2, and 4, with a lighter hit on 2. The bar's
        // third harmonic, 90 BPM, is louder than the beat itself.
        let rate = 48_000;
        let samples = bar_pattern(
            rate,
            120.0,
            &[(0.0, 0.8), (4.0, 0.4), (6.0, 0.8), (12.0, 0.8)],
            60.0,
        );
        let grid = estimate_grid(&samples, rate).unwrap();
        assert!((grid.bpm - 120.0).abs() < 0.2, "bpm {}", grid.bpm);
    }

    #[test]
    fn a_hip_hop_bar_is_not_read_at_five_quarters() {
        // A kick on 1, two late kicks, and lighter hits on 2 and 4. The bar's
        // fifth harmonic, 125 BPM, is louder than the beat itself.
        let rate = 44_100;
        let hits = [
            (0.0, 0.8),
            (4.0, 0.5),
            (7.0, 0.65),
            (10.0, 0.7),
            (12.0, 0.5),
        ];
        let samples = bar_pattern(rate, 100.0, &hits, 60.0);
        let grid = estimate_grid(&samples, rate).unwrap();
        assert!((grid.bpm - 100.0).abs() < 0.2, "bpm {}", grid.bpm);
    }

    fn offset_ms(grid: EstimatedGrid, beat: f64, rate: u32) -> f64 {
        let period = 60.0 * rate as f64 / grid.bpm;
        let offset = ((grid.origin_frame - beat) / period + 0.5).rem_euclid(1.0) - 0.5;
        offset * period / rate as f64 * 1_000.0
    }

    /// The energy of a swelling kick peaks 80 ms after its click. Version 2
    /// put the grid there; the beat is the click.
    #[test]
    fn a_swelling_kick_puts_the_grid_on_its_click() {
        let rate = 44_100;
        for (bpm, start) in [(124.0, 0.5), (128.0, 0.0213), (120.0, 1.9)] {
            let (samples, beats) = kicks(rate, bpm, start, 120.0);
            let grid = estimate_grid(&samples, rate).expect("grid");
            assert!(
                (grid.bpm - bpm).abs() < 0.01,
                "{bpm} BPM read as {}",
                grid.bpm
            );
            let error = (grid.origin_frame - beats[0]) / rate as f64 * 1_000.0;
            assert!(
                error.abs() < 4.0,
                "{bpm} BPM: first beat {error:.1} ms from the first click"
            );
        }
    }

    /// Hi-hats between the kicks start more sharply than the kick does, out
    /// of a quieter moment. The grid stays on the kick.
    #[test]
    fn sharp_hats_between_the_kicks_do_not_move_the_grid() {
        let rate = 44_100;
        let bpm = 126.0;
        let period = 60.0 * rate as f64 / bpm;
        let (mut samples, beats) = kicks(rate, bpm, 0.3, 120.0);
        for beat in &beats {
            for eighth in [0.5, 0.25, 0.75] {
                let at = beat + eighth * period;
                let begin = at.ceil() as usize;
                for offset in 0..(rate as usize / 100) {
                    if let Some(slot) = samples.get_mut(begin + offset) {
                        let noise = ((begin + offset).wrapping_mul(2_654_435_761) >> 9) % 1_000;
                        let decay = (-(offset as f64) / (rate as f64 * 0.002)).exp();
                        *slot += (noise as f64 / 1_000.0 - 0.5) as f32 * 0.6 * decay as f32;
                    }
                }
            }
        }
        let grid = estimate_grid(&samples, rate).expect("grid");
        let offset = offset_ms(grid, beats[0], rate);
        assert!(offset.abs() < 4.0, "grid is {offset:.1} ms off the kick");
    }

    /// A bass note of `length` seconds, swelling in over 60 ms.
    fn add_bass(samples: &mut [f32], rate: u32, at: f64, length: f64, amp: f32) {
        let begin = at.ceil() as usize;
        for offset in 0..(length * rate as f64) as usize {
            let Some(slot) = samples.get_mut(begin + offset) else {
                break;
            };
            let t = offset as f64 / rate as f64;
            let level = (t / 0.06).min(1.0) * ((length - t) / 0.02).clamp(0.0, 1.0);
            *slot += amp * (level * (t * 65.0 * std::f64::consts::TAU).sin()) as f32;
        }
    }

    /// A short kick under a bass that is louder and swells in between the
    /// kicks, as in most house. The bass has the largest step in energy, and
    /// version 4 put the grid on it.
    #[test]
    fn a_loud_bass_between_the_kicks_is_not_the_beat() {
        let rate = 44_100;
        for (bpm, place) in [(124.0, 0.5), (126.0, 0.3), (122.0, 0.4)] {
            let period = 60.0 * rate as f64 / bpm;
            let (mut samples, _) = bursts(rate, bpm, 120.0, 120.0);
            let start = 0.3 * rate as f64;
            let mut beat = start;
            while beat < samples.len() as f64 {
                for offset in 0..rate as usize / 8 {
                    if let Some(slot) = samples.get_mut(beat.ceil() as usize + offset) {
                        let t = offset as f64 / rate as f64;
                        let tone = (t * 55.0 + 4.0 * (1.0 - (-t * 40.0).exp())).fract();
                        let kick = (tone * std::f64::consts::TAU).sin() * (-t / 0.04).exp();
                        let noise = (offset.wrapping_mul(2_654_435_761) >> 9) % 1_000;
                        let click = (noise as f64 / 500.0 - 1.0) * (-t / 0.004).exp();
                        *slot += (0.35 * kick + 0.2 * click) as f32;
                    }
                }
                let left = (1.0 - place) * period / rate as f64;
                add_bass(&mut samples, rate, beat + place * period, left, 0.6);
                beat += period;
            }
            let grid = estimate_grid(&samples, rate).expect("grid");
            let offset = offset_ms(grid, start, rate);
            assert!(
                offset.abs() < 6.0,
                "bass at {place} of the beat: grid is {offset:.0} ms off the kick"
            );
        }
    }

    /// The second half has an off-beat bass and the first has none, which
    /// leaned the tempo a few hundredths of a BPM. The kick has to stay under
    /// the grid from the first beat to the last.
    #[test]
    fn a_bass_that_comes_in_halfway_does_not_lean_the_tempo() {
        let rate = 44_100;
        let bpm = 127.0;
        let period = 60.0 * rate as f64 / bpm;
        let (mut samples, beats) = kicks(rate, bpm, 0.3, 240.0);
        for beat in &beats[beats.len() / 2..] {
            let left = 0.6 * period / rate as f64;
            add_bass(&mut samples, rate, beat + 0.4 * period, left, 0.8);
        }
        let grid = estimate_grid(&samples, rate).expect("grid");
        assert_eq!(grid.bpm, bpm);
        for beat in [beats[0], beats[beats.len() - 1]] {
            let offset = offset_ms(grid, beat, rate);
            assert!(offset.abs() < 6.0, "grid is {offset:.1} ms off a kick");
        }
    }

    /// A first tempo half a percent out slips a sixth of a beat in every
    /// section. The sections say so, and the line through them is the tempo.
    #[test]
    fn the_sections_correct_a_tempo_that_is_out() {
        let rate = 44_100;
        let bpm = 126.0;
        let (samples, beats) = kicks(rate, bpm, 0.3, 240.0);
        let hop = rate as usize / 200;
        let attacks = log_flux(&hop_energy(&samples, hop));
        let bands = beat::Bands::measure(&samples, rate);
        for first in [125.41, 126.5, 126.0] {
            let period = 60.0 * rate as f64 / first;
            let line = beat::beat_line(&bands, &attacks, hop as f64, rate as f64, period);
            let grid = EstimatedGrid {
                bpm: 60.0 * rate as f64 / line.period,
                origin_frame: line.beat,
            };
            assert!((grid.bpm - bpm).abs() < 0.01, "{first} became {}", grid.bpm);
            let offset = offset_ms(grid, beats[beats.len() / 2], rate);
            assert!(offset.abs() < 6.0, "from {first}: {offset:.1} ms off");
        }
    }

    /// A tempo a hair from a whole one ends up in the same place, so the
    /// whole one is taken. One that really is not whole is left alone.
    #[test]
    fn only_a_tempo_that_ends_in_the_same_place_is_made_whole() {
        assert_eq!(whole_tempo(127.998, 300.0), 128.0);
        assert_eq!(whole_tempo(127.98, 300.0), 127.98);
        assert_eq!(whole_tempo(122.7, 200.0), 122.7);
    }

    /// An intro 20 dB under the drop. Its beats are beats, so the grid
    /// starts at the first of them and not at the drop.
    #[test]
    fn a_quiet_intro_starts_the_grid() {
        let rate = 44_100;
        let bpm = 124.0;
        let period = 60.0 * rate as f64 / bpm;
        let (mut samples, _) = bursts(rate, bpm, 200.0, 200.0);
        let start = 0.4 * rate as f64;
        let drop = 30.0 * rate as f64;
        let mut beat = start;
        while beat < samples.len() as f64 {
            let amp = if beat < drop { 0.08 } else { 0.8 };
            add_kick(&mut samples, rate, beat, amp);
            beat += period;
        }
        let grid = estimate_grid(&samples, rate).expect("grid");
        let error = (grid.origin_frame - start) / rate as f64 * 1_000.0;
        assert!(
            error.abs() < 4.0,
            "first beat {error:.1} ms from the intro's first kick"
        );
    }

    /// The tempo here settles on the later section, so the check is not a
    /// stationary click measured against its own opening. The batch reads a
    /// whole library this way, so three minutes of audio may not take a
    /// second.
    #[test]
    fn a_later_tempo_is_found_in_a_fraction_of_a_second() {
        let rate = 48_000;
        let samples = train(rate, &[(90.0, 0.0, 20.0, 1.0), (130.0, 50.0, 180.0, 1.0)]);
        let full = full_file_grid(&samples, rate).expect("full file");
        assert!(
            (full.bpm - 130.4).abs() < 0.5,
            "full file settled at {}",
            full.bpm
        );
        let started = std::time::Instant::now();
        let grid = estimate_grid(&samples, rate).expect("grid");
        let took = started.elapsed();
        same_grid(grid, full);
        assert!(took.as_secs_f64() < 1.0, "the estimate took {took:?}");
    }

    #[test]
    fn a_dense_envelope_matches_the_full_file() {
        let rate = 48_000;
        let mut samples = clicks(rate, 120.0, 0, 30);
        for (index, sample) in samples.iter_mut().enumerate() {
            *sample += ((index * 17) % 100) as f32 * 0.001;
        }
        let full = full_file_grid(&samples, rate).expect("full file");
        same_grid(estimate_grid(&samples, rate).expect("grid"), full);
    }

    /// The lag walk's tempo is whole hops, so the refined tempo is within
    /// half a BPM of it. The walk's first beat is the first loud sound, which
    /// is the old placement, so only the tempo is compared.
    fn same_grid(grid: EstimatedGrid, full: EstimatedGrid) {
        assert!(
            (grid.bpm - full.bpm).abs() < 0.5,
            "bpm {} full {}",
            grid.bpm,
            full.bpm
        );
    }

    /// (bpm, start second, end second, amplitude), laid as impulses.
    fn train(rate: u32, parts: &[(f64, f64, f64, f32)]) -> Vec<f32> {
        let end = parts.iter().map(|part| part.2).fold(0.0, f64::max);
        let mut samples = vec![0.0; (end * rate as f64).round() as usize];
        for &(bpm, start, stop, amp) in parts {
            lay(&mut samples, rate, bpm, start, stop, amp);
        }
        samples
    }

    fn lay(samples: &mut [f32], rate: u32, bpm: f64, start: f64, end: f64, amp: f32) {
        let period = (rate as f64 * 60.0 / bpm).round() as usize;
        if period == 0 {
            return;
        }
        let mut frame = (start * rate as f64).round() as usize;
        let last = ((end * rate as f64).round() as usize).min(samples.len());
        while frame < last {
            samples[frame] = amp;
            frame += period;
        }
    }

    /// The direct walk: every hop, then every lag across the whole envelope.
    fn full_file_grid(samples: &[f32], sample_rate: u32) -> Option<EstimatedGrid> {
        if sample_rate < 1_000 || samples.len() < sample_rate as usize {
            return None;
        }
        let hop = (sample_rate / 200) as usize;
        if hop == 0 {
            return None;
        }
        let mut energy = Vec::new();
        let mut offset = 0;
        while offset + hop <= samples.len() {
            let mut sum = 0.0f64;
            for sample in &samples[offset..offset + hop] {
                let value = *sample as f64;
                sum += value * value;
            }
            energy.push(sum / hop as f64);
            offset += hop;
        }
        if energy.len() < 8 {
            return None;
        }
        let mut flux = vec![0.0; energy.len()];
        flux[0] = energy[0];
        for index in 1..energy.len() {
            flux[index] = (energy[index] - energy[index - 1]).max(0.0);
        }
        let peak = flux.iter().copied().fold(0.0, f64::max);
        if peak <= 1e-12 {
            return None;
        }
        let min_lag = (60.0 * sample_rate as f64 / (180.0 * hop as f64)).floor() as usize;
        let max_lag = (60.0 * sample_rate as f64 / (70.0 * hop as f64)).ceil() as usize;
        let min_lag = min_lag.max(1);
        let max_lag = max_lag.min(flux.len() - 1);
        if min_lag > max_lag {
            return None;
        }
        let mut best_lag = min_lag;
        let mut best = f64::MIN;
        for lag in min_lag..=max_lag {
            let mut correlation = 0.0;
            let mut count = 0;
            let mut index = 0;
            while index + lag < flux.len() {
                correlation += flux[index] * flux[index + lag];
                index += 1;
                count += 1;
            }
            if count > 0 {
                correlation /= count as f64;
            }
            if correlation > best {
                best = correlation;
                best_lag = lag;
            }
        }
        if best <= 0.0 {
            return None;
        }
        let first = flux
            .iter()
            .position(|value| *value > peak * 0.5)
            .unwrap_or(0);
        Some(EstimatedGrid {
            bpm: 60.0 * sample_rate as f64 / (best_lag as f64 * hop as f64),
            origin_frame: (first * hop) as f64,
        })
    }
}
