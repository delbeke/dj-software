//! One musical key for the whole track.
//!
//! The audio is low-passed and decimated to about 5.5 kHz, cut into Hann
//! frames, and each frame's spectrum is folded onto the twelve pitch classes
//! between C2 and C7. The sum over the track is compared with a major and a
//! minor key profile in all twelve rotations, and the best match is the key.
//! The profiles are the Krumhansl–Kessler probe-tone ratings, which are
//! published numbers, not code from another detector.
//!
//! This is a first DSP key, the same shape as the fixed grid: good on music
//! that stays in one key, and it does not follow a modulation.

/// Twelve pitch classes from C. A key is a tonic and a mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Key {
    /// `0` is C, `9` is A.
    pub tonic: u8,
    pub minor: bool,
}

const MAJOR_NAMES: [&str; 12] = [
    "C", "Db", "D", "Eb", "E", "F", "F#", "G", "Ab", "A", "Bb", "B",
];
const MINOR_NAMES: [&str; 12] = [
    "Cm", "C#m", "Dm", "Ebm", "Em", "Fm", "F#m", "Gm", "G#m", "Am", "Bbm", "Bm",
];

impl Key {
    /// The name the library stores and filters on: `C`, `F#m`, `Bb`.
    pub fn name(self) -> &'static str {
        let names = if self.minor {
            &MINOR_NAMES
        } else {
            &MAJOR_NAMES
        };
        names[self.tonic as usize % 12]
    }
}

impl std::fmt::Display for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

const MAJOR_PROFILE: [f64; 12] = [
    6.35, 2.23, 3.48, 2.33, 4.38, 4.09, 2.52, 5.19, 2.39, 3.66, 2.29, 2.88,
];
const MINOR_PROFILE: [f64; 12] = [
    6.33, 2.68, 3.52, 5.38, 2.60, 3.53, 2.54, 4.75, 3.98, 2.69, 3.34, 3.17,
];

/// Rate the spectrum is taken at. Two octaves above A5 still fit under half
/// of it, and a 4096-point frame resolves a semitone at C2.
const TARGET_RATE: f64 = 5_512.5;
const FRAME: usize = 4_096;
/// Lowest and highest pitch counted, as MIDI note numbers (C2 and C7).
const LOW_NOTE: f64 = 36.0;
const HIGH_NOTE: f64 = 96.0;

/// Estimate the key of mono `samples`. Nothing for a buffer shorter than one
/// frame or with no tone in it.
pub fn estimate_key(samples: &[f32], sample_rate: u32) -> Option<Key> {
    let chroma = chromagram(samples, sample_rate)?;
    let mut best = None;
    let mut best_score = f64::MIN;
    for tonic in 0..12u8 {
        for minor in [false, true] {
            let profile = if minor {
                &MINOR_PROFILE
            } else {
                &MAJOR_PROFILE
            };
            let score = correlation(&chroma, profile, tonic as usize);
            if score > best_score {
                best_score = score;
                best = Some(Key { tonic, minor });
            }
        }
    }
    best
}

/// The track's pitch-class energy, each frame scaled to its own loudest
/// class so a loud chorus does not outvote the rest of the track.
fn chromagram(samples: &[f32], sample_rate: u32) -> Option<[f64; 12]> {
    if sample_rate < 8_000 {
        return None;
    }
    let factor = (sample_rate as f64 / TARGET_RATE).floor().max(1.0) as usize;
    let rate = sample_rate as f64 / factor as f64;
    let low = decimate(samples, sample_rate, factor);
    if low.len() < FRAME {
        return None;
    }

    // Each FFT bin's pitch class and weight. A bin halfway between two
    // semitones counts for neither.
    let bins: Vec<(usize, usize, f64)> = (1..FRAME / 2)
        .filter_map(|bin| {
            let hz = bin as f64 * rate / FRAME as f64;
            let note = 69.0 + 12.0 * (hz / 440.0).log2();
            if !(LOW_NOTE - 0.5..=HIGH_NOTE + 0.5).contains(&note) {
                return None;
            }
            let nearest = note.round();
            let weight = (std::f64::consts::PI * (note - nearest)).cos().powi(2);
            Some((bin, nearest as usize % 12, weight))
        })
        .collect();

    let window: Vec<f64> = (0..FRAME)
        .map(|index| {
            let turn = index as f64 / FRAME as f64;
            0.5 - 0.5 * (std::f64::consts::TAU * turn).cos()
        })
        .collect();
    let mut total = [0.0f64; 12];
    let mut frames = 0;
    let mut re = vec![0.0; FRAME];
    let mut im = vec![0.0; FRAME];
    for frame in low.chunks_exact(FRAME) {
        for index in 0..FRAME {
            re[index] = frame[index] as f64 * window[index];
            im[index] = 0.0;
        }
        fft(&mut re, &mut im);
        let mut chroma = [0.0f64; 12];
        for &(bin, class, weight) in &bins {
            let magnitude = (re[bin] * re[bin] + im[bin] * im[bin]).sqrt();
            chroma[class] += weight * magnitude;
        }
        let loudest = chroma.iter().copied().fold(0.0, f64::max);
        // A frame of silence or rounding noise is not a vote.
        if loudest <= 1e-3 {
            continue;
        }
        for class in 0..12 {
            total[class] += chroma[class] / loudest;
        }
        frames += 1;
    }
    (frames > 0).then_some(total)
}

/// Pearson correlation of `chroma` with `profile` rotated to `tonic`.
fn correlation(chroma: &[f64; 12], profile: &[f64; 12], tonic: usize) -> f64 {
    let mean_c = chroma.iter().sum::<f64>() / 12.0;
    let mean_p = profile.iter().sum::<f64>() / 12.0;
    let (mut product, mut var_c, mut var_p) = (0.0, 0.0, 0.0);
    for class in 0..12 {
        let c = chroma[(class + tonic) % 12] - mean_c;
        let p = profile[class] - mean_p;
        product += c * p;
        var_c += c * c;
        var_p += p * p;
    }
    if var_c <= 0.0 || var_p <= 0.0 {
        return f64::MIN;
    }
    product / (var_c * var_p).sqrt()
}

/// Two Butterworth low-pass sections at 0.4 of the new Nyquist, then keep
/// every `factor`-th sample.
fn decimate(samples: &[f32], sample_rate: u32, factor: usize) -> Vec<f32> {
    if factor == 1 {
        return samples.to_vec();
    }
    let cutoff = 0.4 * sample_rate as f64 / factor as f64;
    let mut first = Biquad::low_pass(sample_rate as f64, cutoff, 0.541_196_1);
    let mut second = Biquad::low_pass(sample_rate as f64, cutoff, 1.306_563);
    let mut out = Vec::with_capacity(samples.len() / factor + 1);
    for (index, sample) in samples.iter().enumerate() {
        let filtered = second.run(first.run(*sample as f64));
        if index % factor == 0 {
            out.push(filtered as f32);
        }
    }
    out
}

/// A direct-form-I biquad, coefficients from the RBJ cookbook.
struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
    x: [f64; 2],
    y: [f64; 2],
}

impl Biquad {
    fn low_pass(rate: f64, cutoff: f64, q: f64) -> Self {
        let omega = std::f64::consts::TAU * cutoff / rate;
        let alpha = omega.sin() / (2.0 * q);
        let cos = omega.cos();
        let a0 = 1.0 + alpha;
        Self {
            b: [
                (1.0 - cos) / 2.0 / a0,
                (1.0 - cos) / a0,
                (1.0 - cos) / 2.0 / a0,
            ],
            a: [-2.0 * cos / a0, (1.0 - alpha) / a0],
            x: [0.0; 2],
            y: [0.0; 2],
        }
    }

    fn run(&mut self, input: f64) -> f64 {
        let output = self.b[0] * input + self.b[1] * self.x[0] + self.b[2] * self.x[1]
            - self.a[0] * self.y[0]
            - self.a[1] * self.y[1];
        self.x = [input, self.x[0]];
        self.y = [output, self.y[0]];
        output
    }
}

/// In-place radix-2 FFT. `re.len()` is a power of two.
fn fft(re: &mut [f64], im: &mut [f64]) {
    let n = re.len();
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut size = 2;
    while size <= n {
        let angle = -std::f64::consts::TAU / size as f64;
        let (step_sin, step_cos) = angle.sin_cos();
        for start in (0..n).step_by(size) {
            let (mut w_re, mut w_im) = (1.0, 0.0);
            for offset in 0..size / 2 {
                let a = start + offset;
                let b = a + size / 2;
                let t_re = re[b] * w_re - im[b] * w_im;
                let t_im = re[b] * w_im + im[b] * w_re;
                re[b] = re[a] - t_re;
                im[b] = im[a] - t_im;
                re[a] += t_re;
                im[a] += t_im;
                let next = w_re * step_cos - w_im * step_sin;
                w_im = w_re * step_sin + w_im * step_cos;
                w_re = next;
            }
        }
        size <<= 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Chords as MIDI notes, two seconds each, each note with its first
    /// three overtones, the progression repeated for `seconds`.
    fn progression(rate: u32, chords: &[&[u8]], tuning: f64, seconds: f64) -> Vec<f32> {
        let frames = (seconds * rate as f64) as usize;
        let chord_frames = rate as usize * 2;
        (0..frames)
            .map(|index| {
                let chord = chords[(index / chord_frames) % chords.len()];
                let t = index as f64 / rate as f64;
                let mut value = 0.0;
                for &note in chord {
                    let hz = tuning * 2f64.powf((note as f64 - 69.0) / 12.0);
                    for (partial, gain) in [(1.0, 1.0), (2.0, 0.5), (3.0, 0.3), (4.0, 0.2)] {
                        value += gain * (std::f64::consts::TAU * hz * partial * t).sin();
                    }
                }
                (value * 0.08) as f32
            })
            .collect()
    }

    #[test]
    fn a_minor_progression_is_a_minor() {
        // Am Am F G: the relative major's notes, with the tonic held.
        let chords: [&[u8]; 4] = [
            &[45, 57, 60, 64],
            &[45, 57, 60, 64],
            &[41, 57, 60, 65],
            &[43, 55, 59, 62],
        ];
        let samples = progression(44_100, &chords, 440.0, 32.0);
        let key = estimate_key(&samples, 44_100).expect("key");
        assert_eq!(key.name(), "Am");
    }

    #[test]
    fn a_major_cadence_is_major() {
        // D G A D, at 48 kHz.
        let chords: [&[u8]; 4] = [
            &[38, 54, 57, 62],
            &[43, 55, 59, 62],
            &[45, 52, 57, 61],
            &[38, 54, 57, 62],
        ];
        let samples = progression(48_000, &chords, 440.0, 32.0);
        assert_eq!(estimate_key(&samples, 48_000).expect("key").name(), "D");
    }

    #[test]
    fn a_sharp_minor_slightly_off_concert_pitch() {
        // F#m F#m D E, tuned to A = 443.
        let chords: [&[u8]; 4] = [
            &[42, 54, 57, 61],
            &[42, 54, 57, 61],
            &[38, 54, 57, 62],
            &[40, 52, 56, 59],
        ];
        let samples = progression(44_100, &chords, 443.0, 32.0);
        assert_eq!(estimate_key(&samples, 44_100).expect("key").name(), "F#m");
    }

    #[test]
    fn a_flat_major_with_a_kick_under_it() {
        // Eb Ab Bb Eb with a 50 Hz kick on every beat, which is not a note.
        let chords: [&[u8]; 4] = [
            &[39, 55, 58, 63],
            &[44, 56, 60, 63],
            &[46, 53, 58, 62],
            &[39, 55, 58, 63],
        ];
        let rate = 44_100;
        let mut samples = progression(rate, &chords, 440.0, 32.0);
        let period = rate as usize / 2;
        for (index, sample) in samples.iter_mut().enumerate() {
            let t = (index % period) as f64 / rate as f64;
            *sample += (0.6 * (-t / 0.05).exp() * (std::f64::consts::TAU * 50.0 * t).sin()) as f32;
        }
        assert_eq!(estimate_key(&samples, rate).expect("key").name(), "Eb");
    }

    #[test]
    fn silence_has_no_key() {
        assert!(estimate_key(&vec![0.0; 44_100 * 4], 44_100).is_none());
        assert!(estimate_key(&[0.1; 100], 44_100).is_none());
    }

    #[test]
    fn the_fft_finds_a_bin() {
        let mut re: Vec<f64> = (0..64)
            .map(|index| (std::f64::consts::TAU * 5.0 * index as f64 / 64.0).cos())
            .collect();
        let mut im = vec![0.0; 64];
        fft(&mut re, &mut im);
        assert!((re[5] - 32.0).abs() < 1e-9 && (re[59] - 32.0).abs() < 1e-9);
        assert!(re[4].abs() < 1e-9 && im[5].abs() < 1e-9);
    }
}
