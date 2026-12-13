//! Integrated loudness (EBU R128, ITU-R BS.1770-4) and sample peak.
//!
//! Both are stored with the track so a replay gain can be set at load
//! without reading the file again. The meter is the published one: a
//! K-weighting shelf and high-pass per channel, 400 ms blocks every 100 ms,
//! an absolute gate at −70 LUFS and a relative gate 10 LU under the mean of
//! the blocks that passed it. The peak is the largest sample, not a true
//! (oversampled) peak.

/// What a replay gain needs: how loud the track is, and how far it can be
/// raised before a sample clips.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Loudness {
    /// Integrated loudness in LUFS.
    pub integrated_lufs: f64,
    /// Largest absolute sample, `1.0` is full scale.
    pub peak: f32,
}

/// Measure stereo frames. Nothing for a file with no block above the
/// absolute gate, which is silence for this purpose.
pub fn measure_loudness(frames: &[[f32; 2]], sample_rate: u32) -> Option<Loudness> {
    if sample_rate == 0 {
        return None;
    }
    let rate = sample_rate as f64;
    let mut filters = [KWeighting::new(rate), KWeighting::new(rate)];
    // Sum of squares of both weighted channels, per 100 ms step.
    let step = (rate / 10.0).round() as usize;
    let mut steps = Vec::with_capacity(frames.len() / step.max(1) + 1);
    let mut sum = 0.0;
    let mut in_step = 0;
    let mut peak = 0.0f32;
    for frame in frames {
        for (channel, filter) in filters.iter_mut().enumerate() {
            let sample = frame[channel];
            peak = peak.max(sample.abs());
            let weighted = filter.run(sample as f64);
            sum += weighted * weighted;
        }
        in_step += 1;
        if in_step == step {
            steps.push(sum);
            sum = 0.0;
            in_step = 0;
        }
    }

    // A block is four steps. Its power is the mean square per channel,
    // summed over channels.
    let block_frames = (4 * step) as f64;
    let blocks: Vec<f64> = steps
        .windows(4)
        .map(|four| four.iter().sum::<f64>() / block_frames)
        .collect();
    let loudness = |power: f64| -0.691 + 10.0 * power.log10();
    let absolute: Vec<f64> = blocks
        .into_iter()
        .filter(|power| *power > 0.0 && loudness(*power) > -70.0)
        .collect();
    if absolute.is_empty() {
        return None;
    }
    let mean = absolute.iter().sum::<f64>() / absolute.len() as f64;
    let relative_gate = loudness(mean) - 10.0;
    let (sum, count) = absolute
        .iter()
        .filter(|power| loudness(**power) > relative_gate)
        .fold((0.0, 0usize), |(sum, count), power| {
            (sum + power, count + 1)
        });
    if count == 0 {
        return None;
    }
    Some(Loudness {
        integrated_lufs: loudness(sum / count as f64),
        peak,
    })
}

/// The two BS.1770 stages for one channel, designed for any sample rate.
/// At 48 kHz they are the coefficients printed in the recommendation.
struct KWeighting {
    shelf: Biquad,
    high_pass: Biquad,
}

impl KWeighting {
    fn new(rate: f64) -> Self {
        Self {
            shelf: Biquad::shelf(rate),
            high_pass: Biquad::high_pass(rate),
        }
    }

    fn run(&mut self, input: f64) -> f64 {
        self.high_pass.run(self.shelf.run(input))
    }
}

struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
    x: [f64; 2],
    y: [f64; 2],
}

impl Biquad {
    /// The head-response shelf: about +4 dB above 1.5 kHz.
    fn shelf(rate: f64) -> Self {
        let f0 = 1_681.974_450_955_533;
        let gain_db = 3.999_843_853_973_347;
        let q = 0.707_175_236_955_419_6;
        let k = (std::f64::consts::PI * f0 / rate).tan();
        let vh = 10f64.powf(gain_db / 20.0);
        let vb = vh.powf(0.499_666_774_154_541_6);
        let a0 = 1.0 + k / q + k * k;
        Self::from([
            (vh + vb * k / q + k * k) / a0,
            2.0 * (k * k - vh) / a0,
            (vh - vb * k / q + k * k) / a0,
            2.0 * (k * k - 1.0) / a0,
            (1.0 - k / q + k * k) / a0,
        ])
    }

    /// The revised low-frequency B curve: a high-pass near 38 Hz.
    fn high_pass(rate: f64) -> Self {
        let f0 = 38.135_470_876_024_44;
        let q = 0.500_327_037_323_877_3;
        let k = (std::f64::consts::PI * f0 / rate).tan();
        let a0 = 1.0 + k / q + k * k;
        Self::from([
            1.0,
            -2.0,
            1.0,
            2.0 * (k * k - 1.0) / a0,
            (1.0 - k / q + k * k) / a0,
        ])
    }

    /// `[b0, b1, b2, a1, a2]`, with `a0` already divided out.
    fn from(c: [f64; 5]) -> Self {
        Self {
            b: [c[0], c[1], c[2]],
            a: [c[3], c[4]],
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A stereo 1 kHz sine whose peak is `dbfs`, for `seconds`.
    fn sine(rate: u32, dbfs: f64, seconds: f64) -> Vec<[f32; 2]> {
        let amplitude = 10f64.powf(dbfs / 20.0);
        (0..(seconds * rate as f64) as usize)
            .map(|index| {
                let value = amplitude
                    * (std::f64::consts::TAU * 1_000.0 * index as f64 / rate as f64).sin();
                [value as f32; 2]
            })
            .collect()
    }

    fn lufs(frames: &[[f32; 2]], rate: u32) -> f64 {
        measure_loudness(frames, rate)
            .expect("loudness")
            .integrated_lufs
    }

    #[test]
    fn the_48k_filters_are_the_published_coefficients() {
        let shelf = Biquad::shelf(48_000.0);
        let expected = [
            1.535_124_859_586_97,
            -2.691_696_189_406_38,
            1.198_392_810_852_85,
        ];
        for (got, want) in shelf.b.iter().zip(expected) {
            assert!((got - want).abs() < 1e-9, "shelf b {got} {want}");
        }
        assert!((shelf.a[0] + 1.690_659_293_182_41).abs() < 1e-9);
        assert!((shelf.a[1] - 0.732_480_774_215_85).abs() < 1e-9);
        let high = Biquad::high_pass(48_000.0);
        assert!((high.a[0] + 1.990_047_454_833_98).abs() < 1e-9);
        assert!((high.a[1] - 0.990_072_250_366_21).abs() < 1e-9);
    }

    /// EBU Tech 3341 cases 1 and 2: a stereo 1 kHz sine reads its own level.
    #[test]
    fn a_sine_reads_its_level_at_both_rates() {
        for rate in [44_100, 48_000] {
            for level in [-23.0, -33.0] {
                let measured = lufs(&sine(rate, level, 20.0), rate);
                assert!(
                    (measured - level).abs() < 0.1,
                    "{rate} Hz {level} dBFS read {measured}"
                );
            }
        }
    }

    /// EBU Tech 3341 cases 3 and 4: quiet sections fall under the relative
    /// gate, and near-silence under the absolute one.
    #[test]
    fn the_gates_leave_out_the_quiet_parts() {
        let rate = 48_000;
        let mut three = sine(rate, -36.0, 10.0);
        three.extend(sine(rate, -23.0, 60.0));
        three.extend(sine(rate, -36.0, 10.0));
        let measured = lufs(&three, rate);
        assert!((measured + 23.0).abs() < 0.1, "case 3 read {measured}");

        let mut four = sine(rate, -72.0, 10.0);
        four.extend(sine(rate, -36.0, 10.0));
        four.extend(sine(rate, -23.0, 60.0));
        four.extend(sine(rate, -36.0, 10.0));
        four.extend(sine(rate, -72.0, 10.0));
        let measured = lufs(&four, rate);
        assert!((measured + 23.0).abs() < 0.1, "case 4 read {measured}");
    }

    #[test]
    fn the_peak_is_the_largest_sample_in_either_channel() {
        let rate = 44_100;
        let mut frames = sine(rate, -6.0, 5.0);
        frames[1_000][1] = -0.9;
        let measured = measure_loudness(&frames, rate).expect("loudness");
        assert!((measured.peak - 0.9).abs() < 1e-6, "peak {}", measured.peak);
    }

    #[test]
    fn silence_has_no_loudness() {
        assert!(measure_loudness(&vec![[0.0; 2]; 48_000 * 3], 48_000).is_none());
        assert!(measure_loudness(&sine(48_000, -80.0, 3.0), 48_000).is_none());
        assert!(measure_loudness(&sine(48_000, -10.0, 0.2), 48_000).is_none());
    }
}
