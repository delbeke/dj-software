//! The waveforms a player draws. It does not measure a file itself: a track
//! without these shows an empty strip.
//!
//! rekordbox stores the same audio in eight forms, one or two for each
//! generation of players. The curves here were fitted to the files rekordbox
//! wrote for ten tracks, by laying its columns beside the level of the audio
//! in the same 150th of a second. They give a picture of the same shape, not
//! the same bytes.

/// Columns a second in the detailed waveforms.
pub(crate) const COLUMNS: u32 = 150;

/// The audio of one track, measured once for all of its pictures.
pub struct Picture {
    columns: Vec<Column>,
}

#[derive(Clone, Copy, Default)]
struct Column {
    /// Loudest sample of either channel.
    peak: f32,
    /// Loudest sample in each band of the mono sum: low, mid, high.
    band: [f32; 3],
    /// How much of the level each band holds, 0 to 1.
    share: [f32; 3],
}

impl Picture {
    /// `late` is the silence a player puts before the audio, in seconds.
    pub fn measure(frames: &[[f32; 2]], sample_rate: u32, late: f64) -> Self {
        let rate = f64::from(sample_rate.max(1));
        let pad = (late * rate).round() as usize;
        let length = frames.len() + pad;
        let count = (length as f64 * f64::from(COLUMNS) / rate).ceil() as usize;
        let mut columns = Vec::with_capacity(count);
        let mut powers: Vec<[f32; 4]> = Vec::with_capacity(count);
        let mut filters = [
            Band::new(rate, None, Some(150.0)),
            Band::new(rate, Some(250.0), Some(2_500.0)),
            Band::new(rate, Some(2_500.0), None),
        ];
        let edge = |column: usize| (column as f64 * rate / f64::from(COLUMNS)).round() as usize;
        for index in 0..count {
            let mut column = Column::default();
            let mut power = [0.0f32; 3];
            let mut all = 0.0f32;
            for at in edge(index)..edge(index + 1).min(length) {
                let [left, right] = at
                    .checked_sub(pad)
                    .map_or([0.0; 2], |at| frames[at]);
                column.peak = column.peak.max(left.abs()).max(right.abs());
                let mono = (left + right) / 2.0;
                all += mono * mono;
                for band in 0..3 {
                    let level = filters[band].run(mono);
                    column.band[band] = column.band[band].max(level.abs());
                    power[band] += level * level;
                }
            }
            powers.push([power[0], power[1], power[2], all]);
            columns.push(column);
        }
        // A column is shorter than one wave of a bass note, and the filters lag
        // a little, so the shares look one column to either side.
        for (index, column) in columns.iter_mut().enumerate() {
            let near = &powers[index.saturating_sub(1)..(index + 2).min(count)];
            let sum = |part: usize| near.iter().map(|power| power[part]).sum::<f32>();
            let all = sum(3);
            if all > 1e-9 {
                column.share = [0, 1, 2].map(|band| (sum(band) / all).sqrt().min(1.0));
            }
        }
        Self { columns }
    }

    /// One byte a column: 5 bits of height, 3 of how white it is drawn.
    pub(crate) fn blue(&self) -> Vec<u8> {
        self.columns
            .iter()
            .map(|column| column.white() << 5 | column.height())
            .collect()
    }

    /// Two bytes a column: 3 bits each of red, green, and blue, 5 of height.
    pub(crate) fn colour(&self) -> Vec<u8> {
        self.columns
            .iter()
            .flat_map(|column| {
                let [low, mid, high] = column.share;
                let three = |level: f32| level.round().clamp(0.0, 7.0) as u16;
                let word = three(low * 7.6) << 13
                    | three(mid * 7.3) << 10
                    | three(high * 28.0) << 7
                    | u16::from(column.height()) << 2;
                word.to_be_bytes()
            })
            .collect()
    }

    /// Three bytes a column: the height of the low, mid, and high band.
    pub(crate) fn bands(&self) -> Vec<u8> {
        self.columns
            .iter()
            .flat_map(|column| column.heights().map(byte))
            .collect()
    }

    /// The whole track in 400 columns, for the strip below the deck.
    pub(crate) fn small_blue(&self) -> Vec<u8> {
        self.spans(400)
            .map(|span| {
                let low = mean_square(span.iter().map(|column| column.heights()[0]));
                let height = (low * 0.365).min(20.0 + (low - 54.0) * 0.11).clamp(0.0, 31.0);
                let white = mean(span.iter().map(|column| f32::from(column.white())));
                let white = 2.0 + (white - 5.0).max(0.0) * 1.4;
                (white.round() as u8) << 5 | height.round() as u8
            })
            .collect()
    }

    /// The whole track in 100 columns, for the smallest screens.
    pub(crate) fn tiny(&self) -> Vec<u8> {
        self.spans(100)
            .map(|span| {
                let low = mean_square(span.iter().map(|column| column.heights()[0]));
                (14.4 * (1.0 - (-low / 22.0).exp())).round() as u8
            })
            .collect()
    }

    /// The whole track in 1200 columns of three bands.
    pub(crate) fn small_bands(&self) -> Vec<u8> {
        self.spans(1_200)
            .flat_map(|span| {
                let of = |band: usize| mean(span.iter().map(|column| column.heights()[band]));
                [of(0) * 0.55, of(1) * 0.7, 9.0 * of(2).powf(0.4)].map(byte)
            })
            .collect()
    }

    /// The whole track in 1200 columns of colour. Of the six bytes the first
    /// is the height, the second how bright the blue drawing is, and the
    /// others are the bands, the low one twice.
    pub(crate) fn small_colour(&self) -> Vec<u8> {
        self.spans(1_200)
            .flat_map(|span| {
                let most = |level: &dyn Fn(&Column) -> f32| span.iter().map(level).fold(0.0, f32::max);
                let peak = most(&|column| column.peak);
                if peak < 1e-4 {
                    return [0; 6];
                }
                let [low, mid, high] =
                    [0, 1, 2].map(|band| most(&|column| column.heights()[band]));
                let white = mean(span.iter().map(|column| f32::from(column.white())));
                [
                    byte(120.0 * peak.powf(1.15)),
                    (138.0 + (white - 4.0).max(0.0) * 8.0) as u8,
                    byte(low * 1.13),
                    byte((low * low / 85.0).min(110.0)),
                    byte(mid * 0.62),
                    byte(5.0 * high.sqrt()),
                ]
            })
            .collect()
    }

    /// The columns in `count` runs of about the same length.
    fn spans(&self, count: usize) -> impl Iterator<Item = &[Column]> {
        let total = self.columns.len();
        (0..count).map(move |index| {
            let from = index * total / count;
            let to = ((index + 1) * total / count).max(from + 1).min(total);
            &self.columns[from.min(to)..to]
        })
    }
}

impl Column {
    fn height(&self) -> u8 {
        (29.0 * self.peak.powf(2.6)).round().clamp(0.0, 31.0) as u8
    }

    fn heights(&self) -> [f32; 3] {
        let [low, mid, high] = self.band;
        [
            96.0 * low.powf(0.45),
            95.0 * mid.powf(0.7),
            120.0 * high.powf(1.3),
        ]
        .map(|height| height.min(127.0))
    }

    /// The less of it is bass, the whiter.
    fn white(&self) -> u8 {
        [0.98, 0.945, 0.87, 0.74, 0.54, 0.32, 0.17]
            .iter()
            .filter(|limit| self.share[0] < **limit)
            .count() as u8
    }
}

fn byte(level: f32) -> u8 {
    level.round().clamp(0.0, 127.0) as u8
}

fn mean(values: impl Iterator<Item = f32>) -> f32 {
    let (sum, count) = values.fold((0.0, 0u32), |(sum, count), value| (sum + value, count + 1));
    sum / count.max(1) as f32
}

fn mean_square(values: impl Iterator<Item = f32>) -> f32 {
    mean(values.map(|value| value * value)).sqrt()
}

/// A fourth-order Butterworth high pass, low pass, or both.
struct Band {
    stages: Vec<Biquad>,
}

impl Band {
    fn new(rate: f64, from: Option<f64>, to: Option<f64>) -> Self {
        let mut stages = Vec::new();
        for q in [0.541_196_1, 1.306_563] {
            stages.extend(from.map(|cut| Biquad::new(rate, cut, q, true)));
            stages.extend(to.map(|cut| Biquad::new(rate, cut, q, false)));
        }
        Self { stages }
    }

    fn run(&mut self, input: f32) -> f32 {
        self.stages.iter_mut().fold(input, |level, stage| stage.run(level))
    }
}

struct Biquad {
    b: [f32; 3],
    a: [f32; 2],
    z: [f32; 2],
}

impl Biquad {
    fn new(rate: f64, cut: f64, q: f64, high: bool) -> Self {
        let turn = std::f64::consts::TAU * (cut / rate).min(0.49);
        let (sin, cos) = turn.sin_cos();
        let alpha = sin / (2.0 * q);
        let a0 = 1.0 + alpha;
        let side = if high { (1.0 + cos) / 2.0 } else { (1.0 - cos) / 2.0 };
        let centre = if high { -2.0 * side } else { 2.0 * side };
        Self {
            b: [side, centre, side].map(|value| (value / a0) as f32),
            a: [-2.0 * cos, 1.0 - alpha].map(|value| (value / a0) as f32),
            z: [0.0; 2],
        }
    }

    fn run(&mut self, input: f32) -> f32 {
        let out = self.b[0] * input + self.z[0];
        self.z[0] = self.b[1] * input - self.a[0] * out + self.z[1];
        self.z[1] = self.b[2] * input - self.a[1] * out;
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(pitch: f32, level: f32, seconds: usize) -> Vec<[f32; 2]> {
        (0..44_100 * seconds)
            .map(|at| [level * (at as f32 * pitch * std::f32::consts::TAU / 44_100.0).sin(); 2])
            .collect()
    }

    fn middle(bytes: &[u8], width: usize) -> &[u8] {
        let at = bytes.len() / width / 2 * width;
        &bytes[at..at + width]
    }

    #[test]
    fn every_picture_has_its_own_length() {
        let picture = Picture::measure(&tone(100.0, 0.5, 10), 44_100, 0.0);
        assert_eq!(picture.blue().len(), 1_500);
        assert_eq!(picture.colour().len(), 3_000);
        assert_eq!(picture.bands().len(), 4_500);
        assert_eq!(picture.small_blue().len(), 400);
        assert_eq!(picture.tiny().len(), 100);
        assert_eq!(picture.small_bands().len(), 3_600);
        assert_eq!(picture.small_colour().len(), 7_200);
        // Shorter than a column, and nothing at all.
        for frames in [tone(100.0, 0.5, 1)[..10].to_vec(), Vec::new()] {
            let picture = Picture::measure(&frames, 44_100, 0.0);
            assert_eq!(picture.small_colour().len(), 7_200);
            assert_eq!(picture.tiny().len(), 100);
        }
    }

    #[test]
    fn a_tone_is_drawn_in_its_own_band() {
        for (pitch, band) in [(60.0, 0), (900.0, 1), (9_000.0, 2)] {
            let picture = Picture::measure(&tone(pitch, 0.6, 4), 44_100, 0.0);
            let bands = picture.bands();
            let column = middle(&bands, 3);
            for other in (0..3).filter(|other| *other != band) {
                assert!(column[band] > 3 * column[other], "{pitch} Hz: {column:?}");
            }
        }
        let bass = Picture::measure(&tone(60.0, 0.6, 4), 44_100, 0.0).blue();
        let hiss = Picture::measure(&tone(9_000.0, 0.6, 4), 44_100, 0.0).blue();
        assert!(middle(&bass, 1)[0] >> 5 <= 2);
        assert_eq!(middle(&hiss, 1)[0] >> 5, 7);
    }

    #[test]
    fn a_late_file_starts_with_silence() {
        let audio = tone(60.0, 0.9, 2);
        let late = Picture::measure(&audio, 44_100, 1_152.0 / 44_100.0);
        let plain = Picture::measure(&audio, 44_100, 0.0);
        assert_eq!(late.blue().len(), plain.blue().len() + 4);
        assert!(late.blue()[..3].iter().all(|column| column & 31 == 0));
    }
}
