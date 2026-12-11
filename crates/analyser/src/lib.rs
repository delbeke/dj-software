//! A first beat grid: one tempo for the whole track, from the onset envelope.
//!
//! This is the grid sync can lock to before a heavier model exists. It does
//! not open the sound card and it does not write the library. A caller copies
//! [`EstimatedGrid`] onto a deck. The picture of the track is [`waveform`],
//! measured separately from this tempo estimate.
//!
//! The estimate reads a prefix of the file. A fixed grid is one tempo and the
//! frame of the first beat, which a library can measure from that opening.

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

/// Seconds of audio the estimate reads from the start of the file.
///
/// Forty-eight seconds is fifty-six beats at the slow end of the search (70
/// BPM), which is enough for the lag to lock. A fixed-grid fast path listens
/// to a prefix rather than the whole file (`docs/research/05-analysis.md`);
/// the length is this one.
const LISTEN_SECONDS: u32 = 48;

/// Estimate a single BPM and the frame of the first beat.
///
/// `samples` is mono. Only the opening of the file is read. One tempo is the
/// tempo of that opening, so a library does not autocorrelate every minute.
/// A first beat that sits later than the opening is missed. Returns nothing
/// when the buffer is shorter than a second or that opening has no onsets,
/// which is silence rather than a guess of 120.
pub fn estimate_grid(samples: &[f32], sample_rate: u32) -> Option<EstimatedGrid> {
    if sample_rate < 1_000 || samples.len() < sample_rate as usize {
        return None;
    }
    let listen = (u64::from(sample_rate) * u64::from(LISTEN_SECONDS)) as usize;
    let samples = &samples[..samples.len().min(listen)];
    // 5 ms hops. 48 kHz lands on an integer, so a click on a beat is one bin.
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

    /// A click train much longer than the prefix keeps the tempo and the
    /// first beat, and it costs about the same as the prefix itself. Walking
    /// every lag across the whole file would grow with the extra minutes.
    #[test]
    fn a_long_click_track_keeps_its_grid_without_walking_the_file() {
        let rate = 48_000;
        let origin = rate as usize / 2;
        let long_seconds = LISTEN_SECONDS * 4;
        let long = clicks(rate, 120.0, origin, long_seconds);
        let grid = estimate_grid(&long, rate).expect("grid");
        assert!((grid.bpm - 120.0).abs() < 0.5, "bpm {}", grid.bpm);
        assert!(
            (grid.origin_frame - origin as f64).abs() < 500.0,
            "origin {}",
            grid.origin_frame
        );

        let prefix = clicks(rate, 120.0, origin, LISTEN_SECONDS);
        let per_prefix = time_estimate(&prefix, rate);
        let per_long = time_estimate(&long, rate);
        assert!(!per_prefix.is_zero(), "the prefix estimate was not timed");
        assert!(
            per_long < per_prefix.saturating_mul(2),
            "prefix {per_prefix:?}, four times the audio {per_long:?}"
        );
    }

    fn time_estimate(samples: &[f32], rate: u32) -> std::time::Duration {
        let _ = std::hint::black_box(estimate_grid(std::hint::black_box(samples), rate));
        let started = std::time::Instant::now();
        let mut calls = 0u32;
        loop {
            let _ = std::hint::black_box(estimate_grid(std::hint::black_box(samples), rate));
            calls += 1;
            if calls >= 4 && started.elapsed() >= std::time::Duration::from_millis(200) {
                break;
            }
            if calls == 40 {
                break;
            }
        }
        started.elapsed() / calls
    }
}
