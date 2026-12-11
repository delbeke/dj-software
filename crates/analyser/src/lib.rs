//! A first beat grid: one tempo for the whole track, from the onset envelope.
//!
//! This is the grid sync can lock to before a heavier model exists. It does
//! not open the sound card and it does not write the library. A caller copies
//! [`EstimatedGrid`] onto a deck. The picture of the track is [`waveform`],
//! measured separately from this tempo estimate.
//!
//! The envelope is the whole file, so a downbeat or a tempo that shows up
//! late still decides the grid. A long file sums that envelope a hop at a
//! time on more than one worker, and a sparse onset train does not multiply
//! the zeros.

mod waveform;

pub use waveform::{
    decode_waveform, encode_waveform, measure_waveform, Waveform, SLICES_PER_SECOND, WAVEFORM_MAGIC,
};

/// A fixed grid. `origin_frame` is the first detected beat.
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
    let bpm = 60.0 * sample_rate as f64 / (best_lag as f64 * hop as f64);

    let first = flux
        .iter()
        .position(|value| *value > peak * 0.5)
        .unwrap_or(0);
    Some(EstimatedGrid {
        bpm,
        origin_frame: (first * hop) as f64,
    })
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
                (full.origin_frame - origin).abs() < 500.0,
                "full-file origin {} at {start}s",
                full.origin_frame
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

    #[test]
    fn a_louder_sample_later_in_the_file_matches_the_full_file() {
        let rate = 48_000;
        let mut samples = clicks(rate, 120.0, 0, 90);
        let at = 60 * rate as usize;
        samples[at] = 2.0;
        let full = full_file_grid(&samples, rate).expect("full file");
        assert!((full.bpm - 120.0).abs() < 0.5, "bpm {}", full.bpm);
        assert!(
            (full.origin_frame - at as f64).abs() < 500.0,
            "origin {}",
            full.origin_frame
        );
        same_grid(estimate_grid(&samples, rate).expect("grid"), full);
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

    fn same_grid(grid: EstimatedGrid, full: EstimatedGrid) {
        assert!(
            (grid.bpm - full.bpm).abs() < 0.5,
            "bpm {} full {}",
            grid.bpm,
            full.bpm
        );
        assert!(
            (grid.origin_frame - full.origin_frame).abs() < 500.0,
            "origin {} full {}",
            grid.origin_frame,
            full.origin_frame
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
