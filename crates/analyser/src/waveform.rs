//! A picture of the track, measured once and drawn later.
//!
//! Each slice keeps two levels. The peak is the loudest sample, which is the
//! transient. The body is the RMS of that same slice, which is the shape of
//! the arrangement. A single peak across a whole section of a mastered track
//! is almost always full scale, so the overview becomes a solid bar.
//!
//! Coloured bands are not in this picture yet. When they are, they split at
//! `dj_protocol::crossover::LOW_HZ` and `HIGH_HZ`, the same pair the deck EQ uses.

/// Slices stored per second of audio. Enough for the deck strip to show a
/// few seconds around the playhead without going back to the file.
pub const SLICES_PER_SECOND: u32 = 200;

/// Leading bytes of [`encode_waveform`]. An older 400-byte summary does not
/// start with this, so a caller can replace it without guessing.
pub const WAVEFORM_MAGIC: &[u8; 4] = b"DJW1";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Waveform {
    pub slices_per_second: u32,
    pub peak: Vec<u8>,
    pub body: Vec<u8>,
}

/// Measure stereo frames. A slice's peak is the loudest channel sample. Its
/// body is the RMS of those loudest-channel samples, so a click is a spike
/// and a held note is a filled shape.
pub fn measure_waveform(frames: &[[f32; 2]], sample_rate: u32) -> Waveform {
    if sample_rate == 0 || frames.is_empty() {
        return Waveform {
            slices_per_second: SLICES_PER_SECOND,
            peak: Vec::new(),
            body: Vec::new(),
        };
    }
    let hop = (sample_rate / SLICES_PER_SECOND).max(1) as usize;
    let mut peak = Vec::with_capacity(frames.len() / hop + 1);
    let mut body = Vec::with_capacity(frames.len() / hop + 1);
    let mut offset = 0;
    while offset < frames.len() {
        let end = (offset + hop).min(frames.len());
        let slice = &frames[offset..end];
        let mut max_abs = 0.0f32;
        let mut power = 0.0f32;
        for frame in slice {
            let loud = frame[0].abs().max(frame[1].abs());
            max_abs = max_abs.max(loud);
            power += loud * loud;
        }
        let rms = (power / slice.len() as f32).sqrt();
        peak.push(unit_byte(max_abs));
        body.push(unit_byte(rms));
        offset = end;
    }
    Waveform {
        slices_per_second: SLICES_PER_SECOND,
        peak,
        body,
    }
}

pub fn encode_waveform(wave: &Waveform) -> Vec<u8> {
    let count = wave.peak.len().min(wave.body.len());
    let mut out = Vec::with_capacity(12 + count * 2);
    out.extend_from_slice(WAVEFORM_MAGIC);
    out.extend_from_slice(&wave.slices_per_second.to_le_bytes());
    out.extend_from_slice(&(count as u32).to_le_bytes());
    for index in 0..count {
        out.push(wave.peak[index]);
        out.push(wave.body[index]);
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
    if rest.len() != count * 2 {
        return None;
    }
    let mut peak = Vec::with_capacity(count);
    let mut body = Vec::with_capacity(count);
    for [first, second] in rest.as_chunks::<2>().0 {
        peak.push(*first);
        body.push(*second);
    }
    Some(Waveform {
        slices_per_second,
        peak,
        body,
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

    fn mean(values: &[u8]) -> f64 {
        let sum: u32 = values.iter().map(|value| u32::from(*value)).sum();
        f64::from(sum) / values.len() as f64
    }
}
