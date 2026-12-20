//! A picture of the track, measured once and drawn later.
//!
//! Each slice keeps two levels. The peak is the loudest sample, which is the
//! transient. The body is the RMS of that same slice, which is the shape of
//! the arrangement. A single peak across a whole section of a mastered track
//! is almost always full scale, so the overview becomes a solid bar.
//!
//! Each slice also keeps the level of three bands, split at
//! [`LOW_HZ`] and [`HIGH_HZ`], the same pair the deck EQ uses, so a colour on
//! screen is the band a knob turns down. The splits are Linkwitz–Riley, like
//! the isolator, so the three bands add back up to the track.
//!
//! A band level is the RMS of the mono sum in that slice, stored as the
//! square root of its amplitude. Highs in a mastered track sit tens of
//! decibels under the lows, and a straight byte would leave them a handful
//! of steps.

use dj_protocol::crossover::{HIGH_HZ, LOW_HZ};

/// Slices stored per second of audio. Enough for the deck strip to show a
/// few seconds around the playhead without going back to the file.
pub const SLICES_PER_SECOND: u32 = 200;

/// Leading bytes of [`encode_waveform`]. A picture that does not start with
/// this is older: `DJW1` had no bands, and the first 400-byte summary had no
/// header at all. A caller measures those again without guessing.
pub const WAVEFORM_MAGIC: &[u8; 4] = b"DJW2";

/// Bytes stored per slice: peak, body, low, mid, high.
const SLICE_BYTES: usize = 5;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Waveform {
    pub slices_per_second: u32,
    pub peak: Vec<u8>,
    pub body: Vec<u8>,
    /// Square root of the RMS below [`LOW_HZ`].
    pub low: Vec<u8>,
    /// Square root of the RMS between the two splits.
    pub mid: Vec<u8>,
    /// Square root of the RMS above [`HIGH_HZ`].
    pub high: Vec<u8>,
}

/// Measure stereo frames. A slice's peak is the loudest channel sample. Its
/// body is the RMS of those loudest-channel samples, so a click is a spike
/// and a held note is a filled shape. The bands are measured on the mono sum.
pub fn measure_waveform(frames: &[[f32; 2]], sample_rate: u32) -> Waveform {
    let mut wave = Waveform {
        slices_per_second: SLICES_PER_SECOND,
        peak: Vec::new(),
        body: Vec::new(),
        low: Vec::new(),
        mid: Vec::new(),
        high: Vec::new(),
    };
    if sample_rate == 0 || frames.is_empty() {
        return wave;
    }
    let hop = (sample_rate / SLICES_PER_SECOND).max(1) as usize;
    let mut split = Split::new(sample_rate as f32);
    for slice in frames.chunks(hop) {
        let mut max_abs = 0.0f32;
        let mut power = 0.0f32;
        let mut bands = [0.0f32; 3];
        for frame in slice {
            let loud = frame[0].abs().max(frame[1].abs());
            max_abs = max_abs.max(loud);
            power += loud * loud;
            let parts = split.next(0.5 * (frame[0] + frame[1]));
            for (sum, part) in bands.iter_mut().zip(parts) {
                *sum += part * part;
            }
        }
        let count = slice.len() as f32;
        wave.peak.push(unit_byte(max_abs));
        wave.body.push(unit_byte((power / count).sqrt()));
        wave.low.push(unit_byte((bands[0] / count).sqrt().sqrt()));
        wave.mid.push(unit_byte((bands[1] / count).sqrt().sqrt()));
        wave.high.push(unit_byte((bands[2] / count).sqrt().sqrt()));
    }
    wave
}

/// Two Linkwitz–Riley crossovers in a row: low against the rest at
/// [`LOW_HZ`], then mid against high at [`HIGH_HZ`]. Each side of a
/// crossover is two second-order Butterworth sections.
struct Split {
    low: [Biquad; 2],
    rest: [Biquad; 2],
    mid: [Biquad; 2],
    high: [Biquad; 2],
}

impl Split {
    fn new(rate: f32) -> Self {
        // Above Nyquist a split cannot be designed; everything stays below it.
        let nyquist = rate * 0.49;
        let low_hz = LOW_HZ.min(nyquist);
        let high_hz = HIGH_HZ.min(nyquist);
        Self {
            low: [Biquad::low_pass(rate, low_hz), Biquad::low_pass(rate, low_hz)],
            rest: [Biquad::high_pass(rate, low_hz), Biquad::high_pass(rate, low_hz)],
            mid: [Biquad::low_pass(rate, high_hz), Biquad::low_pass(rate, high_hz)],
            high: [Biquad::high_pass(rate, high_hz), Biquad::high_pass(rate, high_hz)],
        }
    }

    fn next(&mut self, sample: f32) -> [f32; 3] {
        let low = self.low.iter_mut().fold(sample, |value, stage| stage.next(value));
        let rest = self.rest.iter_mut().fold(sample, |value, stage| stage.next(value));
        let mid = self.mid.iter_mut().fold(rest, |value, stage| stage.next(value));
        let high = self.high.iter_mut().fold(rest, |value, stage| stage.next(value));
        [low, mid, high]
    }
}

/// A second-order Butterworth section, direct form I.
struct Biquad {
    b: [f32; 3],
    a: [f32; 2],
    x: [f32; 2],
    y: [f32; 2],
}

impl Biquad {
    fn low_pass(rate: f32, hz: f32) -> Self {
        let (cos, alpha) = Self::corner(rate, hz);
        let b1 = 1.0 - cos;
        Self::normalised([b1 / 2.0, b1, b1 / 2.0], 1.0 + alpha, [-2.0 * cos, 1.0 - alpha])
    }

    fn high_pass(rate: f32, hz: f32) -> Self {
        let (cos, alpha) = Self::corner(rate, hz);
        let b1 = 1.0 + cos;
        Self::normalised([b1 / 2.0, -b1, b1 / 2.0], 1.0 + alpha, [-2.0 * cos, 1.0 - alpha])
    }

    fn corner(rate: f32, hz: f32) -> (f32, f32) {
        let w = std::f32::consts::TAU * hz / rate;
        (w.cos(), w.sin() / std::f32::consts::SQRT_2)
    }

    fn normalised(b: [f32; 3], a0: f32, a: [f32; 2]) -> Self {
        Self {
            b: b.map(|value| value / a0),
            a: a.map(|value| value / a0),
            x: [0.0; 2],
            y: [0.0; 2],
        }
    }

    fn next(&mut self, x: f32) -> f32 {
        let y = self.b[0] * x + self.b[1] * self.x[0] + self.b[2] * self.x[1]
            - self.a[0] * self.y[0]
            - self.a[1] * self.y[1];
        self.x = [x, self.x[0]];
        self.y = [y, self.y[0]];
        y
    }
}

pub fn encode_waveform(wave: &Waveform) -> Vec<u8> {
    let count = [&wave.peak, &wave.body, &wave.low, &wave.mid, &wave.high]
        .iter()
        .map(|values| values.len())
        .min()
        .unwrap_or(0);
    let mut out = Vec::with_capacity(12 + count * SLICE_BYTES);
    out.extend_from_slice(WAVEFORM_MAGIC);
    out.extend_from_slice(&wave.slices_per_second.to_le_bytes());
    out.extend_from_slice(&(count as u32).to_le_bytes());
    for index in 0..count {
        out.extend_from_slice(&[
            wave.peak[index],
            wave.body[index],
            wave.low[index],
            wave.mid[index],
            wave.high[index],
        ]);
    }
    out
}

pub fn decode_waveform(bytes: &[u8]) -> Option<Waveform> {
    if bytes.len() < 12 || &bytes[..4] != WAVEFORM_MAGIC {
        return None;
    }
    let slices_per_second = u32::from_le_bytes(bytes[4..8].try_into().ok()?);
    let count = u32::from_le_bytes(bytes[8..12].try_into().ok()?) as usize;
    let rest = &bytes[12..];
    if rest.len() != count.checked_mul(SLICE_BYTES)? {
        return None;
    }
    let column = |at: usize| rest.iter().skip(at).step_by(SLICE_BYTES).copied().collect();
    Some(Waveform {
        slices_per_second,
        peak: column(0),
        body: column(1),
        low: column(2),
        mid: column(3),
        high: column(4),
    })
}

fn unit_byte(value: f32) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_held_tone_has_a_body_and_a_click_is_mostly_peak() {
        let rate = 48_000u32;
        let mut frames = vec![[0.0, 0.0]; rate as usize];
        for (index, frame) in frames.iter_mut().enumerate().take(rate as usize / 2) {
            let t = index as f32 / rate as f32;
            let sample = (t * 440.0 * std::f32::consts::TAU).sin() * 0.5;
            *frame = [sample, sample];
        }
        frames[rate as usize / 2] = [1.0, 1.0];
        let wave = measure_waveform(&frames, rate);
        let encoded = encode_waveform(&wave);
        let decoded = decode_waveform(&encoded).expect("round trip");
        assert_eq!(decoded, wave);
        assert!(encoded.starts_with(WAVEFORM_MAGIC));
        assert!(decode_waveform(&[0, 255, 10]).is_none());

        let tone = &wave.peak[..wave.peak.len() / 2];
        let tone_body = &wave.body[..wave.body.len() / 2];
        let mean_peak = mean(tone);
        let mean_body = mean(tone_body);
        assert!(
            (mean_peak - 127.0).abs() < 8.0,
            "peak {mean_peak} should sit near half scale"
        );
        assert!(
            mean_body > 70.0 && mean_body < mean_peak,
            "body {mean_body} should be full but under the peak"
        );

        let click = wave.peak.len() / 2;
        assert!(wave.peak[click] > 200, "click peak {}", wave.peak[click]);
        assert!(
            wave.body[click] < 40,
            "one sample does not fill the slice: {}",
            wave.body[click]
        );
        if let Some(later) = wave.peak.get(click + 10) {
            assert_eq!(*later, 0);
        }
    }

    /// One second of a sine at `hz`, at half scale.
    fn tone(hz: f32, rate: u32) -> Vec<[f32; 2]> {
        (0..rate)
            .map(|index| {
                let sample = (index as f32 / rate as f32 * hz * std::f32::consts::TAU).sin() * 0.5;
                [sample, sample]
            })
            .collect()
    }

    /// The bands of the second half of the second, after the filters settle.
    fn settled_bands(wave: &Waveform) -> [f64; 3] {
        let from = wave.low.len() / 2;
        [&wave.low, &wave.mid, &wave.high].map(|band| mean(&band[from..]))
    }

    #[test]
    fn a_tone_lands_in_the_band_the_eq_would_cut() {
        for rate in [44_100, 48_000] {
            for (hz, band) in [(60.0, 0), (900.0, 1), (9_000.0, 2)] {
                let bands = settled_bands(&measure_waveform(&tone(hz, rate), rate));
                // Half-scale sine: RMS 0.354, stored as its square root, 0.595.
                assert!(
                    (bands[band] - 0.595 * 255.0).abs() < 8.0,
                    "{hz} Hz at {rate}: {bands:?}"
                );
                for (other, level) in bands.iter().enumerate() {
                    if other != band {
                        // A decade from a split, an LR4 is about 80 dB down:
                        // under 2% in amplitude, so under about 36 of 255 here.
                        assert!(*level < 40.0, "{hz} Hz at {rate} leaks: {bands:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn at_a_split_the_two_bands_share_the_tone() {
        let rate = 48_000;
        let bands = settled_bands(&measure_waveform(&tone(LOW_HZ, rate), rate));
        // An LR4 crossover is 6 dB down on each side at the split.
        let half = (0.354f64 / 2.0).sqrt() * 255.0;
        assert!((bands[0] - half).abs() < 8.0, "{bands:?}");
        assert!((bands[1] - half).abs() < 8.0, "{bands:?}");
    }

    #[test]
    fn an_older_picture_is_not_read_as_this_one() {
        let mut old = b"DJW1".to_vec();
        old.extend_from_slice(&200u32.to_le_bytes());
        old.extend_from_slice(&1u32.to_le_bytes());
        old.extend_from_slice(&[9, 9]);
        assert!(decode_waveform(&old).is_none());
        let mut short = encode_waveform(&measure_waveform(&tone(440.0, 8_000), 8_000));
        short.pop();
        assert!(decode_waveform(&short).is_none());
    }

    fn mean(values: &[u8]) -> f64 {
        let sum: u32 = values.iter().map(|value| u32::from(*value)).sum();
        f64::from(sum) / values.len() as f64
    }
}
