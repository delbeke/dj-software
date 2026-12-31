//! The parts of a track: intro, groove, breakdown, build-up, full energy, and
//! outro. They are for the lights and to look at, so no gesture snaps to them.
//!
//! Everything is read from the stored picture and the grid, not from the
//! audio. That takes a few milliseconds, so nothing is stored: a caller asks
//! again when it needs the parts, and a grid that moved moves them with it.
//!
//! There are two passes. The first finds where something changes: the kick
//! and the bass leave, a break of one or two bars, a rise inside a break, and
//! the bars that sound alike. The second compares the blocks between those
//! places with each other. Full energy is a block that stands out from what
//! is usual in this track, because the same level is a groove in another one.
//!
//! The limits were chosen on tracks that Pieter marked by ear. The results
//! are in `docs/research/10-phrases.md`, and `experiments/phrases.py` has the
//! same rules, so a change can be tried there against the marks first.

use dj_protocol::TempoMap;

use crate::{Waveform, SLICES_PER_SECOND};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PartKind {
    Intro,
    Groove,
    Breakdown,
    Buildup,
    Full,
    Outro,
}

impl PartKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Intro => "intro",
            Self::Groove => "groove",
            Self::Breakdown => "breakdown",
            Self::Buildup => "buildup",
            Self::Full => "full",
            Self::Outro => "outro",
        }
    }
}

/// One part, in source frames. The next one starts where it ends.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Part {
    pub kind: PartKind,
    pub start_frame: f64,
    pub end_frame: f64,
}

/// Beats from `.0` up to `.1`.
type Span = (usize, usize);

/// A shorter file has no arrangement to speak of.
const FEWEST_BEATS: usize = 64;
/// Half an hour at 130 BPM. A longer file is a mix of many tracks, and what
/// is usual in one of them says nothing about the next.
const MOST_BEATS: usize = 4_096;
const BAR: usize = 4;

/// The kick or the bass is away under this part of its usual level.
const AWAY: f64 = 0.7;
/// How far the kick or the bass drops in a break of one or two bars.
const DROP: f64 = 0.55;
/// The least a build-up gains, and how straight the line has to be.
const LEAST_RISE: f64 = 0.1;
const STRAIGHT: f64 = 0.7;
/// How far full energy stands above the usual block, and how much less is
/// enough when a build-up leads into it.
const STANDS_OUT: f64 = 0.11;
const AFTER_RISE: f64 = 0.06;
/// An intro or an outro is under this part of the usual energy.
const THIN: f64 = 0.7;

/// The parts of a track from its first beat to its last, or nothing when the
/// file is too short, too long, or without a tempo.
pub fn find_parts(wave: &Waveform, sample_rate: u32, bpm: f64, origin_frame: f64) -> Vec<Part> {
    let Some(track) = Beats::read(wave, sample_rate, bpm, origin_frame) else {
        return Vec::new();
    };
    let names = track.name();
    let mut parts: Vec<Part> = Vec::new();
    for (beat, kind) in names.into_iter().enumerate() {
        let end_frame = track.frame(beat + 1);
        match parts.last_mut() {
            Some(last) if last.kind == kind => last.end_frame = end_frame,
            _ => parts.push(Part { kind, start_frame: track.frame(beat), end_frame }),
        }
    }
    parts
}

/// [`find_parts`] for a track whose tempo changes. The picture is laid out on
/// an even beat first, so a bar is as long as any other.
pub fn find_parts_along(wave: &Waveform, sample_rate: u32, tempos: &TempoMap) -> Vec<Part> {
    let slice = f64::from((sample_rate / SLICES_PER_SECOND).max(1));
    let length = wave.body.len() as f64 * slice;
    let first = tempos.beat_at(0.0);
    let last = tempos.beat_at(length);
    let period = length / (last - first);
    if !(period.is_finite() && period > 0.0) || sample_rate == 0 {
        return Vec::new();
    }
    let frame_of = |even: f64| tempos.frame_of(first + even / period).clamp(0.0, length);
    let from: Vec<usize> = (0..wave.body.len())
        .map(|index| (frame_of(index as f64 * slice) / slice).round() as usize)
        .collect();
    let even = |band: &[u8]| -> Vec<u8> {
        from.iter().map(|at| band.get(*at).copied().unwrap_or(0)).collect()
    };
    let straight = Waveform {
        slices_per_second: wave.slices_per_second,
        peak: even(&wave.peak),
        body: even(&wave.body),
        low: even(&wave.low),
        mid: even(&wave.mid),
        high: even(&wave.high),
    };
    let bpm = 60.0 * f64::from(sample_rate) / period;
    let mut parts = find_parts(&straight, sample_rate, bpm, -first * period);
    for part in &mut parts {
        part.start_frame = frame_of(part.start_frame);
        part.end_frame = frame_of(part.end_frame);
    }
    parts
}

/// What is heard on each beat. Everything is a share of what the track itself
/// reaches, so a quiet master reads the same as a loud one.
struct Beats {
    first_frame: f64,
    beat_frames: f64,
    count: usize,
    /// The attack of the kick: how much the lows rise around the beat.
    kick: Vec<f64>,
    bass: Vec<f64>,
    /// The mean of the level and the highs.
    energy: Vec<f64>,
    /// Beats where a block of bars that sound alike ends.
    cuts: Vec<usize>,
}

impl Beats {
    fn read(wave: &Waveform, sample_rate: u32, bpm: f64, origin_frame: f64) -> Option<Self> {
        if !(bpm.is_finite() && bpm > 0.0 && origin_frame.is_finite()) || sample_rate == 0 {
            return None;
        }
        // A slice is a whole number of samples, so at 44.1 kHz there are not
        // 200 a second but 200.45. That is half a second by the end.
        let slice = f64::from((sample_rate / SLICES_PER_SECOND).max(1));
        let beat_frames = f64::from(sample_rate) * 60.0 / bpm;
        let first_frame = origin_frame.rem_euclid(beat_frames);
        let beat = beat_frames / slice;
        let first = first_frame / slice;
        let slices = [&wave.body, &wave.low, &wave.mid, &wave.high]
            .iter()
            .map(|band| band.len())
            .min()?;
        let count = ((slices as f64 - first) / beat).floor();
        if !(FEWEST_BEATS as f64..=MOST_BEATS as f64).contains(&count) {
            return None;
        }
        let count = count as usize;

        // A band is stored as the square root of its level, and the body as
        // the level itself.
        let unit = |band: &[u8]| -> Vec<f64> { band.iter().map(|byte| f64::from(*byte) / 255.0).collect() };
        let square = |band: &[f64]| -> Vec<f64> { band.iter().map(|value| value * value).collect() };
        let bands = [unit(&wave.body), unit(&wave.low), unit(&wave.mid), unit(&wave.high)];
        let low = square(&bands[1]);
        let level = against(steps(&bands[0], first, beat, count), 90.0, 1e-4);
        let lows = against(steps(&low, first, beat, count), 90.0, 1e-4);
        let highs = against(steps(&square(&bands[3]), first, beat, count), 90.0, 1e-4);

        // The sound of a bar is its four bands, a quarter of a beat at a time.
        let sound = [
            steps(&bands[0].iter().map(|value| value.sqrt()).collect::<Vec<_>>(), first, beat / 4.0, count * 4),
            steps(&bands[1], first, beat / 4.0, count * 4),
            steps(&bands[2], first, beat / 4.0, count * 4),
            steps(&bands[3], first, beat / 4.0, count * 4),
        ]
        .map(level_out);
        // Bars are counted from the origin, which is beat 1.
        let bar = ((origin_frame - first_frame) / beat_frames).round().rem_euclid(BAR as f64) as usize;
        Some(Self {
            first_frame,
            beat_frames,
            count,
            kick: against(attacks(&low, first, beat, count, f64::from(sample_rate) / slice), 80.0, 1e-6),
            bass: against(lows, 75.0, 1e-6),
            energy: level.iter().zip(&highs).map(|(level, high)| (level + high) / 2.0).collect(),
            cuts: blocks(&sound, bar, count),
        })
    }

    fn frame(&self, beat: usize) -> f64 {
        self.first_frame + beat as f64 * self.beat_frames
    }

    /// The name of every beat.
    fn name(&self) -> Vec<PartKind> {
        let breaks = self.breaks();
        let dips = self.dips(&breaks);
        let mut names: Vec<Option<PartKind>> = vec![None; self.count];
        for ((start, end), full) in self.compare(&breaks, &dips) {
            names[start..end].fill(Some(if full { PartKind::Full } else { PartKind::Groove }));
        }
        for &(start, end) in breaks.iter().chain(&dips) {
            names[start..end].fill(Some(PartKind::Breakdown));
            if let Some((from, to)) = self.rise((start, end)) {
                names[from..to].fill(Some(PartKind::Buildup));
            }
        }
        self.name_the_ends(&mut names);
        // What is left is a few beats between two others.
        let mut before = PartKind::Groove;
        names
            .into_iter()
            .map(|name| {
                before = name.unwrap_or(before);
                before
            })
            .collect()
    }

    /// Where the kick is away and the bass is not full. The first and the last
    /// beats of a track are an intro or an outro and not a break.
    fn breaks(&self) -> Vec<Span> {
        let (kick, bass) = (smooth(&self.kick), smooth(&self.bass));
        let mut spans: Vec<Span> = Vec::new();
        for beat in 0..self.count {
            if kick[beat] > AWAY || bass[beat] > AWAY {
                continue;
            }
            match spans.last_mut() {
                // One or two kicks do not end a breakdown.
                Some(last) if beat - last.1 <= 2 => last.1 = beat + 1,
                _ => spans.push((beat, beat + 1)),
            }
        }
        spans.retain(|(start, end)| end - start >= BAR && *start > 0 && *end < self.count - 1);
        spans
    }

    /// Breaks of one or two bars, the way the eye finds them: the kick or the
    /// bass is far below what is on both sides. The other one may go on.
    fn dips(&self, breaks: &[Span]) -> Vec<Span> {
        let mut found: Vec<(f64, usize, usize)> = Vec::new();
        for values in [&self.kick, &self.bass] {
            let values: Vec<f64> = values.iter().map(|value| value.min(1.2)).collect();
            for length in [BAR, 2 * BAR] {
                for start in BAR..self.count - length - BAR + 1 {
                    let end = start + length;
                    let inside = &values[start..end];
                    let before = median(&values[start - BAR..start]);
                    let after = median(&values[end..end + BAR]);
                    let (side, half) = (before.min(after), DROP / 2.0);
                    let deep = side - median(inside);
                    let low = inside.iter().filter(|value| **value < side - half).count();
                    // The step has to be at these beats and not beside them.
                    if deep >= DROP
                        && low * 4 >= length * 3
                        && inside[0] < before - half
                        && inside[length - 1] < after - half
                        && values[start - 1].min(values[end]) > mean(inside) + half
                    {
                        found.push((deep, start, end));
                    }
                }
            }
        }
        // The deepest first. A shallower one that overlaps it is its echo.
        found.sort_by(|a, b| b.0.total_cmp(&a.0).then((b.1, b.2).cmp(&(a.1, a.2))));
        let mut kept: Vec<Span> = Vec::new();
        for (_, start, end) in found {
            if !overlaps(&kept, (start, end)) && !overlaps(breaks, (start, end)) {
                kept.push((start, end));
            }
        }
        kept.sort_unstable();
        kept
    }

    /// The build-up in a break: flat first, then a straight rise of four bars
    /// or more up to the end. A shorter lift only announces the change. A
    /// quiet gap before the kick is not part of the rise.
    fn rise(&self, (start, end): Span) -> Option<Span> {
        let bars = (end - start) / BAR;
        if bars < 4 {
            return None;
        }
        let first = end - bars * BAR;
        let energy: Vec<f64> = self.energy[first..end].chunks(BAR).map(mean).collect();
        let mut last = bars;
        for gap in 1..=4 {
            if bars < gap + 4 {
                break;
            }
            let loudest = energy[bars - gap..].iter().copied().fold(f64::MIN, f64::max);
            if loudest < mean(&energy[bars - gap - 2..bars - gap]) - 0.12 {
                last = bars - gap;
            }
        }
        let mut best: Option<(f64, usize)> = None;
        for at in 0..=last - 4 {
            // It starts a whole number of four bars before the kick or the gap.
            if at > 0 && !(bars - at).is_multiple_of(4) && !(last - at).is_multiple_of(4) {
                continue;
            }
            let line = Line::through(&energy[at..last]);
            if line.gain < LEAST_RISE || line.straight < STRAIGHT {
                continue;
            }
            // It is under way before the last two bars.
            let up = |bar: usize| energy[bar] - energy[at];
            if up(last - 3) < 0.15 * up(last - 1) {
                continue;
            }
            let miss = line.miss + spread(&energy[..at]);
            if best.is_none_or(|(least, _)| miss < least) {
                best = Some((miss, at));
            }
        }
        best.map(|(_, at)| (first + at * BAR, first + last * BAR))
    }

    /// The second pass: each block with a kick, and whether it is full energy.
    fn compare(&self, breaks: &[Span], dips: &[Span]) -> Vec<(Span, bool)> {
        let built: Vec<usize> = breaks
            .iter()
            .filter(|span| span.1 - span.0 > 2 * BAR && self.rise(**span).is_some())
            .map(|span| span.1)
            .collect();
        let edges = breaks.iter().chain(dips).flat_map(|span| [span.0, span.1]);
        let spans: Vec<(Span, f64)> = between(self.cuts.iter().copied().chain(edges), self.count)
            .into_iter()
            .filter(|(start, end)| {
                end - start >= 2 * BAR
                    && (median(&self.kick[*start..*end]) > 0.5 || median(&self.bass[*start..*end]) > AWAY)
            })
            .map(|span| (span, mean(&self.energy[span.0..span.1])))
            .collect();
        // What the track is like, by the time it spends there. A thin intro
        // does not count.
        let most = spans.iter().map(|(_, energy)| *energy).fold(0.0, f64::max);
        let mut order: Vec<(f64, usize)> = spans
            .iter()
            .filter(|(_, energy)| *energy >= 0.6 * most)
            .map(|((start, end), energy)| (*energy, end - start))
            .collect();
        order.sort_by(|a, b| a.0.total_cmp(&b.0));
        let half = order.iter().map(|(_, beats)| *beats).sum::<usize>() as f64 / 2.0;
        let mut beats = 0;
        let usual = order
            .iter()
            .find(|(_, length)| {
                beats += length;
                beats as f64 >= half
            })
            .map_or(0.0, |(energy, _)| *energy);
        spans
            .into_iter()
            .map(|(span, energy)| {
                let led = built.iter().any(|end| end.abs_diff(span.0) <= BAR);
                let needed = if led { STANDS_OUT - AFTER_RISE } else { STANDS_OUT };
                (span, energy - usual >= needed)
            })
            .collect()
    }

    /// The blocks at either end that have no kick yet or are still thin.
    fn name_the_ends(&self, names: &mut [Option<PartKind>]) {
        let heard: Vec<f64> = names
            .iter()
            .zip(&self.energy)
            .filter(|(name, _)| matches!(name, Some(PartKind::Groove | PartKind::Full)))
            .map(|(_, energy)| *energy)
            .collect();
        let usual = median(if heard.is_empty() { &self.energy } else { &heard });
        let changes = (1..self.count).filter(|beat| names[*beat] != names[beat - 1]);
        let mut spans = between(self.cuts.iter().copied().chain(changes), self.count);
        for kind in [PartKind::Intro, PartKind::Outro] {
            for &(start, end) in &spans {
                let weak = match names[start] {
                    None => true,
                    Some(PartKind::Groove) => mean(&self.energy[start..end]) < THIN * usual,
                    Some(_) => false,
                };
                if !weak {
                    break;
                }
                names[start..end].fill(Some(kind));
            }
            spans.reverse();
        }
    }
}

/// The mean of `count` steps of `step` slices, from `first`.
fn steps(values: &[f64], first: f64, step: f64, count: usize) -> Vec<f64> {
    let edge = |at: usize| ((first + at as f64 * step).round().max(0.0) as usize).min(values.len());
    (0..count)
        .map(|at| {
            let slices = &values[edge(at)..edge(at + 1)];
            slices.iter().sum::<f64>() / slices.len().max(1) as f64
        })
        .collect()
}

/// How much the lows rise within 70 ms, at its most around each beat. The
/// window is a little late, because a kick starts on the beat and not before.
fn attacks(low: &[f64], first: f64, beat: f64, count: usize, per_second: f64) -> Vec<f64> {
    let gap = (0.07 * per_second).round() as usize;
    let calm: Vec<f64> = (0..low.len())
        .map(|at| (low[at] + if at > 0 { low[at - 1] } else { 0.0 }) / 2.0)
        .collect();
    let lift: Vec<f64> = calm.iter().skip(gap).zip(&calm).map(|(after, before)| (after - before).max(0.0)).collect();
    (0..count)
        .map(|index| {
            let at = first + index as f64 * beat;
            let from = ((at - 0.07 * per_second).max(0.0) as usize).min(lift.len());
            let to = ((at + 0.093 * per_second).max(1.0) as usize).clamp(from, lift.len());
            lift[from..to].iter().copied().fold(0.0, f64::max)
        })
        .collect()
}

/// The beats where one block of bars that sound alike ends and the next one
/// starts. Bars up to seven apart are compared, and blocks of eight bars cost
/// nothing, because that is how dance music is written.
fn blocks(sound: &[Vec<f64>; 4], first: usize, count: usize) -> Vec<usize> {
    const NEAR: usize = 7;
    const LONGEST: usize = 40;
    const REGULAR: f64 = 0.05;
    let bars = (count - first) / BAR;
    // The steps of a bar stay apart, so a pattern counts and not only its mean.
    let shapes: Vec<Vec<f64>> = (0..bars)
        .map(|bar| {
            let from = (first + bar * BAR) * 4;
            let shape: Vec<f64> = sound.iter().flat_map(|band| &band[from..from + 4 * BAR]).copied().collect();
            let length = shape.iter().map(|value| value * value).sum::<f64>().sqrt().max(1e-9);
            shape.into_iter().map(|value| value / length).collect()
        })
        .collect();
    // How far any two bars are apart, which says what is far in this track.
    let mut near = vec![[0.0; NEAR]; bars];
    let (mut sum, mut squares, mut pairs) = (0.0, 0.0, 0.0);
    for a in 0..bars {
        for b in a + 1..bars {
            let same: f64 = shapes[a].iter().zip(&shapes[b]).map(|(a, b)| a * b).sum();
            let apart = (2.0 - 2.0 * same).max(0.0);
            sum += apart;
            squares += apart * apart;
            pairs += 1.0;
            if b - a <= NEAR {
                near[a][b - a - 1] = apart;
            }
        }
    }
    let deviation = (squares / pairs - (sum / pairs).powi(2)).max(0.0).sqrt();
    if deviation < 1e-6 {
        return Vec::new();
    }
    // `alike[a][n]` is how much bar `a` is like the `n` bars after it.
    let alike: Vec<[f64; NEAR + 1]> = near
        .iter()
        .map(|row| {
            let mut total = [0.0; NEAR + 1];
            for (at, apart) in row.iter().enumerate() {
                total[at + 1] = total[at] + (-apart / (2.0 * deviation)).exp();
            }
            total
        })
        .collect();
    let inside = |start: usize, end: usize| -> f64 {
        2.0 * (start..end).map(|bar| alike[bar][(end - 1 - bar).min(NEAR)]).sum::<f64>()
    };
    let scale = (0..=bars.saturating_sub(8)).map(|start| inside(start, (start + 8).min(bars)) / 8.0).fold(0.0, f64::max);
    let mut best = vec![f64::MIN; bars + 1];
    let mut back = vec![0; bars + 1];
    best[0] = 0.0;
    for end in 1..=bars {
        let mut total = 0.0;
        for start in (end.saturating_sub(LONGEST)..end).rev() {
            total += 2.0 * alike[start][(end - 1 - start).min(NEAR)];
            let length = end - start;
            let odd = match length {
                8 => 0.0,
                _ if length % 4 == 0 => 0.25,
                _ if length % 2 == 0 => 0.5,
                _ => 1.0,
            };
            // The track can start or end in the middle of a block.
            let trust = if start == 0 || end == bars { 0.3 } else { 1.0 };
            let value = best[start] + total / length as f64 - scale * REGULAR * odd * trust;
            if value >= best[end] {
                best[end] = value;
                back[end] = start;
            }
        }
    }
    let mut cuts = Vec::new();
    let mut at = back[bars];
    while at > 0 {
        cuts.push(first + at * BAR);
        at = back[at];
    }
    cuts.reverse();
    cuts
}

/// The spans between these beats, from the first beat to the last.
fn between(edges: impl Iterator<Item = usize>, count: usize) -> Vec<Span> {
    let mut edges: Vec<usize> = edges.chain([0, count]).collect();
    edges.sort_unstable();
    edges.dedup();
    edges.windows(2).map(|pair| (pair[0], pair[1])).collect()
}

fn overlaps(spans: &[Span], (start, end): Span) -> bool {
    spans.iter().any(|(from, to)| end > *from && start < *to)
}

/// A straight line through values that are one step apart.
struct Line {
    /// From the first value to the last.
    gain: f64,
    /// The correlation, 1 for a perfect rise.
    straight: f64,
    /// The sum of the squared distances to the line.
    miss: f64,
}

impl Line {
    fn through(values: &[f64]) -> Self {
        let middle = (values.len() - 1) as f64 / 2.0;
        let level = mean(values);
        let (mut along, mut across, mut both) = (0.0, 0.0, 0.0);
        for (at, value) in values.iter().enumerate() {
            let (x, y) = (at as f64 - middle, value - level);
            along += x * x;
            across += y * y;
            both += x * y;
        }
        if across < 1e-12 {
            return Self { gain: 0.0, straight: 0.0, miss: 0.0 };
        }
        Self {
            gain: both / along * (values.len() - 1) as f64,
            straight: both / (along * across).sqrt(),
            miss: (across - both * both / along).max(0.0),
        }
    }
}

/// Each value as a share of the percentile `of` them all.
fn against(values: Vec<f64>, of: f64, least: f64) -> Vec<f64> {
    let mut sorted = values.clone();
    sorted.sort_by(f64::total_cmp);
    let at = of / 100.0 * (sorted.len() - 1) as f64;
    let (below, above) = (sorted[at.floor() as usize], sorted[at.ceil() as usize]);
    let full = (below + (above - below) * at.fract()).max(least);
    values.into_iter().map(|value| value / full).collect()
}

/// Mean 0 and deviation 1, so each band counts as much as the others.
fn level_out(values: Vec<f64>) -> Vec<f64> {
    let level = mean(&values);
    let deviation = (spread(&values) / values.len() as f64).sqrt() + 1e-6;
    values.into_iter().map(|value| (value - level) / deviation).collect()
}

/// The median of each value and the ones beside it.
fn smooth(values: &[f64]) -> Vec<f64> {
    (0..values.len())
        .map(|at| median(&values[at.saturating_sub(1)..(at + 2).min(values.len())]))
        .collect()
}

fn median(values: &[f64]) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    match sorted.len() {
        0 => 0.0,
        length if length % 2 == 1 => sorted[length / 2],
        length => (sorted[length / 2 - 1] + sorted[length / 2]) / 2.0,
    }
}

fn mean(values: &[f64]) -> f64 {
    values.iter().sum::<f64>() / values.len().max(1) as f64
}

/// The sum of the squared distances to the mean.
fn spread(values: &[f64]) -> f64 {
    let level = mean(values);
    values.iter().map(|value| (value - level).powi(2)).sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::measure_waveform;
    use PartKind::*;

    const RATE: u32 = 44_100;
    const BPM: f64 = 126.0;
    const ORIGIN: f64 = 5_000.0;

    /// What plays in one bar. Every level is an amplitude.
    #[derive(Clone, Copy)]
    struct Bar {
        kick: f32,
        bass: f32,
        pad: f32,
        hat: f32,
    }

    const GROOVE: Bar = Bar { kick: 0.5, bass: 0.15, pad: 0.05, hat: 0.03 };
    const BREAK: Bar = Bar { kick: 0.0, bass: 0.0, pad: 0.05, hat: 0.005 };

    /// Render the bars as audio, so the test goes through the real picture.
    fn render(bars: &[Bar]) -> Vec<[f32; 2]> {
        let beat = f64::from(RATE) * 60.0 / BPM;
        let length = (ORIGIN + (bars.len() * 4) as f64 * beat) as usize + 2_000;
        let mut noise = 1u32;
        (0..length)
            .map(|frame| {
                let at = (frame as f64 - ORIGIN) / beat;
                if at < 0.0 {
                    return [0.0; 2];
                }
                let Some(bar) = bars.get(at as usize / 4) else {
                    return [0.0; 2];
                };
                let since = (at.fract() * beat / f64::from(RATE)) as f32;
                let time = frame as f32 / RATE as f32;
                let tone = |hz: f32, at: f32| (at * hz * std::f32::consts::TAU).sin();
                noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let hiss = noise as f32 / u32::MAX as f32 * 2.0 - 1.0;
                // The bass is between the kicks, where dance music has it.
                let off = if at.fract() > 0.5 { 1.0 } else { 0.0 };
                let sample = bar.kick * tone(55.0, since) * (-since * 18.0).exp()
                    + bar.bass * tone(70.0, time) * off
                    + bar.pad * tone(600.0, time)
                    + bar.hat * hiss;
                [sample; 2]
            })
            .collect()
    }

    /// The parts in bars from the origin.
    fn parts(bars: &[Bar]) -> Vec<(i64, i64, PartKind)> {
        let bar = f64::from(RATE) * 240.0 / BPM;
        let at = |frame: f64| ((frame - ORIGIN) / bar).round() as i64;
        find_parts(&measure_waveform(&render(bars), RATE), RATE, BPM, ORIGIN)
            .into_iter()
            .map(|part| (at(part.start_frame), at(part.end_frame), part.kind))
            .collect()
    }

    fn song(sections: &[(usize, Bar)]) -> Vec<Bar> {
        sections.iter().flat_map(|(bars, bar)| std::iter::repeat_n(*bar, *bars)).collect()
    }

    /// The pad and the hats climb for this many bars.
    fn climb(bars: usize) -> Vec<Bar> {
        (1..=bars)
            .map(|at| {
                let up = at as f32 / bars as f32;
                Bar { pad: 0.05 + 0.12 * up, hat: 0.005 + 0.06 * up, ..BREAK }
            })
            .collect()
    }

    #[test]
    fn a_breakdown_starts_and_ends_with_the_kick() {
        let bars = song(&[(16, GROOVE), (8, BREAK), (16, GROOVE)]);
        assert_eq!(parts(&bars), [(0, 16, Groove), (16, 24, Breakdown), (24, 40, Groove)]);
    }

    #[test]
    fn a_kick_without_bass_is_not_a_breakdown_and_a_bar_without_a_kick_is() {
        let dry = Bar { bass: 0.0, ..GROOVE };
        let still = Bar { kick: 0.0, ..GROOVE };
        let found = parts(&song(&[(16, GROOVE), (16, dry), (15, GROOVE), (1, still), (16, GROOVE)]));
        assert_eq!(found, [(0, 47, Groove), (47, 48, Breakdown), (48, 64, Groove)]);
    }

    #[test]
    fn four_bars_of_rise_are_a_build_up_and_two_only_announce_the_change() {
        let mut bars = song(&[(16, GROOVE), (8, BREAK)]);
        bars.extend(climb(8));
        bars.extend(song(&[(16, GROOVE)]));
        assert_eq!(parts(&bars), [(0, 16, Groove), (16, 24, Breakdown), (24, 32, Buildup), (32, 48, Groove)]);

        let mut bars = song(&[(16, GROOVE), (14, BREAK)]);
        bars.extend(climb(2));
        bars.extend(song(&[(16, GROOVE)]));
        assert_eq!(parts(&bars), [(0, 16, Groove), (16, 32, Breakdown), (32, 48, Groove)]);
    }

    #[test]
    fn full_energy_is_what_stands_out_in_this_track() {
        let loud = Bar { kick: 0.5, bass: 0.25, pad: 0.1, hat: 0.04 };
        let found = parts(&song(&[(24, GROOVE), (8, BREAK), (16, loud), (24, GROOVE)]));
        assert_eq!(found, [(0, 24, Groove), (24, 32, Breakdown), (32, 48, Full), (48, 72, Groove)]);
        // The same bars are only a groove when all of the track is like that.
        let found = parts(&song(&[(24, loud), (8, BREAK), (40, loud)]));
        assert_eq!(found, [(0, 24, Groove), (24, 32, Breakdown), (32, 72, Groove)]);
    }

    #[test]
    fn a_thin_start_and_end_are_an_intro_and_an_outro() {
        let thin = Bar { kick: 0.2, bass: 0.0, pad: 0.0, hat: 0.01 };
        let found = parts(&song(&[(8, thin), (32, GROOVE), (8, thin)]));
        assert_eq!(found, [(0, 8, Intro), (8, 40, Groove), (40, 48, Outro)]);
    }

    #[test]
    fn a_moved_grid_moves_the_parts_with_it() {
        let wave = measure_waveform(&render(&song(&[(16, GROOVE), (8, BREAK), (16, GROOVE)])), RATE);
        let beat = f64::from(RATE) * 60.0 / BPM;
        let here = find_parts(&wave, RATE, BPM, ORIGIN);
        let bars_on = find_parts(&wave, RATE, BPM, ORIGIN + 8.0 * beat);
        assert_eq!(here.len(), 3);
        for (a, b) in here.iter().zip(&bars_on) {
            assert!((a.start_frame - b.start_frame).abs() < 0.01, "the same beats, two bars on");
        }
        let nudged = find_parts(&wave, RATE, BPM, ORIGIN + 100.0);
        assert!((nudged[1].start_frame - here[1].start_frame - 100.0).abs() < 0.01);
    }

    #[test]
    fn a_tempo_that_changes_keeps_the_bars() {
        let bars = song(&[(16, GROOVE), (8, BREAK), (16, GROOVE)]);
        let wave = measure_waveform(&render(&bars), RATE);
        let beat = f64::from(RATE) * 60.0 / BPM;
        // The last 20 bars are played a quarter slower.
        let turn = ORIGIN + 80.0 * beat;
        let slice = f64::from(RATE / SLICES_PER_SECOND);
        let heard = |frame: f64| if frame < turn { frame } else { turn + (frame - turn) / 1.25 };
        let slow = |band: &[u8]| -> Vec<u8> {
            (0..)
                .map(|index| (heard(f64::from(index) * slice) / slice).round() as usize)
                .map_while(|at| band.get(at).copied())
                .collect()
        };
        let wave = Waveform {
            slices_per_second: wave.slices_per_second,
            peak: slow(&wave.peak),
            body: slow(&wave.body),
            low: slow(&wave.low),
            mid: slow(&wave.mid),
            high: slow(&wave.high),
        };
        let frame = |number: i64| {
            let even = number as f64 * beat;
            ORIGIN + even.min(80.0 * beat) + (even - 80.0 * beat).max(0.0) * 1.25
        };
        let beats: Vec<(i64, f64)> = (0..160).map(|number| (number, frame(number))).collect();
        let tempos = TempoMap::through(&beats).unwrap();
        let found = find_parts_along(&wave, RATE, &tempos);
        let kinds: Vec<_> = found.iter().map(|part| part.kind).collect();
        assert_eq!(kinds, [Groove, Breakdown, Groove]);
        assert!((found[1].start_frame - frame(64)).abs() < 200.0);
        assert!((found[1].end_frame - frame(96)).abs() < 200.0);
        assert!(found.windows(2).all(|pair| pair[0].end_frame == pair[1].start_frame));
    }

    #[test]
    fn nothing_comes_of_silence_a_sample_or_a_missing_tempo() {
        let wave = measure_waveform(&render(&song(&[(8, GROOVE)])), RATE);
        assert!(find_parts(&wave, RATE, BPM, ORIGIN).is_empty(), "eight bars are a sample");
        for bpm in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert!(find_parts(&wave, RATE, bpm, ORIGIN).is_empty());
        }
        assert!(find_parts(&wave, 0, BPM, ORIGIN).is_empty());
        let empty = measure_waveform(&[], RATE);
        assert!(find_parts(&empty, RATE, BPM, ORIGIN).is_empty());
        // Silence has beats when somebody gives it a grid. It must not panic.
        let silent = measure_waveform(&vec![[0.0; 2]; RATE as usize * 90], RATE);
        assert!(find_parts(&silent, RATE, BPM, ORIGIN).len() <= 1);
    }
}
