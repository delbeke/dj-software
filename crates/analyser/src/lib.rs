//! A first beat grid: one tempo for the whole track, from the onset envelope.
//!
//! This is the grid sync can lock to before a heavier model exists. It does
//! not open the sound card and it does not write the library. A caller copies
//! [`EstimatedGrid`] onto a deck. The picture of the track is [`waveform`],
//! measured separately from this tempo estimate. The key is
//! [`estimate_key`] and the replay-gain measurement is [`measure_loudness`].
//!
//! The envelope is the whole file, so a downbeat or a tempo that shows up
//! late still decides the grid. A long file sums that envelope a hop at a
//! time on more than one worker, and a sparse onset train does not multiply
//! the zeros.

mod key;
mod loudness;
mod waveform;

pub use key::{estimate_key, Key};
pub use loudness::{measure_loudness, Loudness};
pub use waveform::{
    decode_waveform, encode_waveform, measure_waveform, Waveform, SLICES_PER_SECOND, WAVEFORM_MAGIC,
};

/// Which estimator measured a stored grid. The library keeps it with the
/// grid, and a grid from an older one is measured again.
///
/// 1 was a tempo of whole 5 ms hops with the grid on the first loud sound.
/// 2 refines the tempo against the whole file and fits the beat phase.
pub const GRID_VERSION: i64 = 2;

/// A fixed grid. `origin_frame` is the first beat that has an onset under
/// it, on the phase that fits the onsets of the whole track.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EstimatedGrid {
    pub bpm: f64,
    pub origin_frame: f64,
}

/// Hops before a second worker is worth starting. Ten seconds at one hop
/// per 5 ms.
const PARALLEL_HOPS: usize = 2_000;

/// Estimate a single BPM and the frame of the first beat.
///
/// `samples` is mono, and the whole buffer is read. A downbeat after the
/// opening, or a tempo that only settles later, still moves the grid.
/// Returns nothing when the buffer is shorter than a second or has no
/// onsets, which is silence rather than a guess of 120.
pub fn estimate_grid(samples: &[f32], sample_rate: u32) -> Option<EstimatedGrid> {
    if sample_rate < 1_000 || samples.len() < sample_rate as usize {
        return None;
    }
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

    // Lags that correspond to 70–180 BPM. The shortest strong period in that
    // range is the beat; a 120 BPM click also correlates at 60, which is
    // outside the window.
    let min_lag = (60.0 * sample_rate as f64 / (180.0 * hop as f64)).floor() as usize;
    let max_lag = (60.0 * sample_rate as f64 / (70.0 * hop as f64)).ceil() as usize;
    let min_lag = min_lag.max(1);
    let max_lag = max_lag.min(flux.len() - 1);
    if min_lag > max_lag {
        return None;
    }

    let (best_lag, best) = best_lag(&flux, min_lag, max_lag);
    if best <= 0.0 {
        return None;
    }
    let period = refine_period(&flux, best_lag as f64);
    let bpm = 60.0 * sample_rate as f64 / (period * hop as f64);
    let phase = beat_phase(&flux, period);
    let first = first_beat(&flux, period, phase);
    Some(EstimatedGrid {
        bpm,
        origin_frame: first * hop as f64,
    })
}

/// Where in the period the beats fall, in hops from the start of the file.
///
/// Every onset in the track is folded onto one period, so a beat that comes
/// back every period piles up and a one-off sound does not. Hop `k` is
/// placed at its start. An attack late in a hop also raises the next hop,
/// so the centre would put the grid after the transient; the start puts it
/// on the transient or just before.
fn beat_phase(flux: &[f64], period: f64) -> f64 {
    // Half-hop bins, each onset split between its two nearest bins.
    let bins = (period * 2.0).ceil().max(4.0) as usize;
    let mut fold = vec![0.0; bins];
    for (index, value) in flux.iter().enumerate() {
        if *value == 0.0 {
            continue;
        }
        let at = (index as f64 / period).fract() * bins as f64;
        let low = at.floor();
        let weight = at - low;
        let low = low as usize % bins;
        fold[low] += value * (1.0 - weight);
        fold[(low + 1) % bins] += value * weight;
    }
    // Smooth over about a hop, around the circle, so an onset that lands on
    // either side of a hop boundary still counts as one beat.
    let kernel = [0.06, 0.24, 0.4, 0.24, 0.06];
    let smooth: Vec<f64> = (0..bins)
        .map(|bin| {
            kernel
                .iter()
                .enumerate()
                .map(|(offset, weight)| weight * fold[(bin + bins + offset - 2) % bins])
                .sum()
        })
        .collect();
    let mut best = 0;
    for bin in 1..bins {
        if smooth[bin] > smooth[best] {
            best = bin;
        }
    }
    let shift = parabola(
        smooth[(best + bins - 1) % bins],
        smooth[best],
        smooth[(best + 1) % bins],
    );
    ((best as f64 + shift) / bins as f64).rem_euclid(1.0) * period
}

/// The first beat of that phase that has an onset under it, in hops.
///
/// An intro of silence or a sound that is off the beat does not start the
/// grid. A beat counts when the onset nearest it is at least a third of a
/// typical beat in this track, so one loud hit later does not raise the bar.
fn first_beat(flux: &[f64], period: f64, phase: f64) -> f64 {
    let reach = (period / 16.0).max(2.0);
    let strength = |beat: f64| {
        let low = (beat - reach).floor().max(0.0) as usize;
        let high = ((beat + reach).ceil() as usize).min(flux.len() - 1);
        flux[low..=high].iter().copied().fold(0.0, f64::max)
    };
    // A phase a hair under one period is a beat on the first frame.
    let start = if phase - period >= -reach {
        phase - period
    } else {
        phase
    };
    let mut strengths = Vec::new();
    let mut beat = start;
    while beat < flux.len() as f64 {
        strengths.push(strength(beat));
        beat += period;
    }
    if strengths.is_empty() {
        return phase;
    }
    let mut sorted = strengths.clone();
    sorted.sort_by(f64::total_cmp);
    let typical = match sorted[sorted.len() * 3 / 4] {
        value if value > 0.0 => value,
        _ => sorted[sorted.len() - 1],
    };
    let index = strengths
        .iter()
        .position(|value| *value >= typical / 3.0)
        .unwrap_or(0);
    (start + index as f64 * period).max(0.0)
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
    // A Hann taper over the file. Without it the edges of a short file
    // leak the envelope's own average into the beat's peak and lean it
    // sideways; the taper costs a lobe twice as wide.
    let count = flux.len().div_ceil(REFINE_BLOCK);
    let blocks: Vec<f64> = flux
        .chunks(REFINE_BLOCK)
        .enumerate()
        .map(|(index, block)| {
            let turn = (index as f64 + 0.5) / count as f64;
            let taper = 0.5 - 0.5 * (std::f64::consts::TAU * turn).cos();
            taper * block.iter().sum::<f64>()
        })
        .collect();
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

/// The same mean product the direct lag walk computes. Zero bins add nothing,
/// so an onset train sums the pairs and leaves the rest alone. A dense
/// envelope splits the lag range across workers; each lag is still summed in
/// index order.
fn best_lag(flux: &[f64], min_lag: usize, max_lag: usize) -> (usize, f64) {
    let nonzero = flux.iter().filter(|value| **value != 0.0).count();
    if nonzero.saturating_mul(8) < flux.len() {
        return sparse_lag(flux, min_lag, max_lag);
    }
    let span = max_lag - min_lag + 1;
    let threads = if flux.len() < PARALLEL_HOPS {
        1
    } else {
        worker_budget().min(span)
    };
    if threads == 1 {
        return direct_lag(flux, min_lag, max_lag);
    }
    let chunk = span.div_ceil(threads);
    let mut parts = vec![(min_lag, f64::MIN); threads];
    std::thread::scope(|scope| {
        for (part, slot) in parts.iter_mut().enumerate() {
            let start = min_lag + part * chunk;
            if start > max_lag {
                continue;
            }
            let end = (start + chunk - 1).min(max_lag);
            scope.spawn(move || {
                *slot = direct_lag(flux, start, end);
            });
        }
    });
    let mut best_lag = min_lag;
    let mut best = f64::MIN;
    for (lag, score) in parts {
        if score > best {
            best = score;
            best_lag = lag;
        }
    }
    (best_lag, best)
}

fn direct_lag(flux: &[f64], min_lag: usize, max_lag: usize) -> (usize, f64) {
    let mut best_lag = min_lag;
    let mut best = f64::MIN;
    for lag in min_lag..=max_lag {
        let mut correlation = 0.0;
        let count = flux.len() - lag;
        for index in 0..count {
            correlation += flux[index] * flux[index + lag];
        }
        if count > 0 {
            correlation /= count as f64;
        }
        if correlation > best {
            best = correlation;
            best_lag = lag;
        }
    }
    (best_lag, best)
}

fn sparse_lag(flux: &[f64], min_lag: usize, max_lag: usize) -> (usize, f64) {
    let n = flux.len();
    let nonzero: Vec<usize> = flux
        .iter()
        .enumerate()
        .filter(|(_, value)| **value != 0.0)
        .map(|(index, _)| index)
        .collect();
    let mut sums = vec![0.0; max_lag + 1];
    let mut cursor = 0;
    for &index in &nonzero {
        let lo = index + min_lag;
        if lo >= n {
            break;
        }
        let hi = (index + max_lag).min(n - 1);
        while cursor < nonzero.len() && nonzero[cursor] < lo {
            cursor += 1;
        }
        let mut pair = cursor;
        while pair < nonzero.len() && nonzero[pair] <= hi {
            let other = nonzero[pair];
            sums[other - index] += flux[index] * flux[other];
            pair += 1;
        }
    }
    let mut best_lag = min_lag;
    let mut best = f64::MIN;
    for (offset, sum) in sums[min_lag..=max_lag].iter().enumerate() {
        let lag = min_lag + offset;
        let count = n - lag;
        if count == 0 {
            continue;
        }
        let correlation = *sum / count as f64;
        if correlation > best {
            best = correlation;
            best_lag = lag;
        }
    }
    (best_lag, best)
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

    /// The nested lag walk over this file is the slow full-file estimate.
    /// The tempo here settles on the later section, so the check is not a
    /// stationary click measured against its own opening.
    #[test]
    fn a_later_tempo_beats_the_full_file_lag_walk() {
        let rate = 48_000;
        let samples = train(rate, &[(90.0, 0.0, 20.0, 1.0), (130.0, 50.0, 180.0, 1.0)]);
        let full = full_file_grid(&samples, rate).expect("full file");
        assert!(
            (full.bpm - 130.4).abs() < 0.5,
            "full file settled at {}",
            full.bpm
        );
        let grid = estimate_grid(&samples, rate).expect("grid");
        same_grid(grid, full);

        let per_full = elapsed(|| {
            let _ = std::hint::black_box(full_file_grid(std::hint::black_box(&samples), rate));
        });
        let per_fast = elapsed(|| {
            let _ = std::hint::black_box(estimate_grid(std::hint::black_box(&samples), rate));
        });
        assert!(!per_full.is_zero(), "the full-file walk was not timed");
        assert!(
            per_fast.saturating_mul(2) < per_full,
            "full-file walk {per_full:?}, estimate {per_fast:?}"
        );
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

    fn elapsed(mut body: impl FnMut()) -> std::time::Duration {
        body();
        let started = std::time::Instant::now();
        let mut calls = 0u32;
        loop {
            body();
            calls += 1;
            if calls >= 3 && started.elapsed() >= std::time::Duration::from_millis(150) {
                break;
            }
            if calls == 8 {
                break;
            }
        }
        started.elapsed() / calls
    }
}
