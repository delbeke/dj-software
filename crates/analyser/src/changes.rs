//! The beats of a track whose tempo changes: a drummer who drifts, or two
//! tempos in one track.
//!
//! Nearly every track has one tempo, and there one straight grid is better
//! than beats that each have a small error of their own. So the grid with one
//! tempo is the answer unless the audio is clear about it: [`follow`] returns
//! beats only when the straight grid is audibly off the beat for a good part
//! of the track, no other single tempo would do better, and the beats that
//! were followed fit the audio well.
//!
//! The beats are followed with dynamic programming over time and tempo, after
//! Ellis 2007 and the bar pointer of Whiteley et al. 2006. How well a beat fits
//! at a place is the same pattern that places the beat of a fixed grid.

use crate::beat::{Bands, FRAMES_PER_SECOND};
use crate::{first_attack, parabola};

/// Steps per second. A frame of the band levels is two steps.
const STEPS: f64 = 200.0;
/// Shortest and longest beat in steps: 180 and 70 BPM.
const SHORTEST: usize = 66;
const LONGEST: usize = 172;
/// How many times faster or slower than the fixed grid a part can be. Half
/// and double time are outside, because those are the same tempo.
const REACH: f64 = 1.45;
/// The pattern of a beat hardly changes over a few percent of tempo, so
/// tempos share one in groups this wide.
const GROUP: f64 = 1.04;
/// What it costs to make a beat one step longer or shorter, in beats that
/// fit well. This is what holds a steady track steady.
const BEND: f32 = 0.5;
/// What it costs to go on at any other tempo.
const JUMP: f32 = 15.0;

/// Beats in a window, over which a tempo is measured.
const WINDOW: usize = 16;
/// The fit from which a window has a clear beat. Chance is about 0.
const CLEAR: f64 = 1.0;
/// How far a clear window's beats may be from a straight line, in seconds.
const RAGGED: f64 = 0.030;
/// From here a beat that is off can be heard as a flam, in seconds.
const OFF: f64 = 0.035;
/// Two windows this close, as a logarithm, have the same tempo.
const SAME: f64 = 0.004;
/// A window whose tempo is this far from the usual one, as a logarithm, is
/// another tempo and not a drift.
const OTHER_TEMPO: f64 = 0.12;

/// A beat that was followed.
#[derive(Debug, Clone, Copy)]
struct Beat {
    /// Time in steps.
    at: usize,
    /// How well a beat fits here, in standard deviations.
    fit: f64,
    /// The tempo before this beat was another one.
    jumped: bool,
}

/// How well a beat fits at each step, for each group of tempos.
struct Fit {
    periods: Vec<f64>,
    rows: Vec<Vec<f32>>,
}

impl Fit {
    fn measure(bands: &Bands, periods: Vec<f64>) -> Self {
        let frames: Vec<f64> = periods
            .iter()
            .map(|period| period * f64::from(FRAMES_PER_SECOND) / STEPS)
            .collect();
        let rows = bands
            .fit(&frames)
            .into_iter()
            .map(|row| {
                let power = row.iter().map(|v| f64::from(v * v)).sum::<f64>();
                let scale = (power / row.len().max(1) as f64).sqrt().max(1e-6) as f32;
                let level = |value: f32| (value / scale).clamp(-2.0, 3.0);
                (0..row.len() * 2)
                    .map(|step| {
                        let next = row[(step.div_ceil(2)).min(row.len() - 1)];
                        level((row[step / 2] + next) * 0.5)
                    })
                    .collect()
            })
            .collect();
        Self { periods, rows }
    }

    fn row(&self, period: f64) -> &[f32] {
        let group = (period / self.periods[0]).ln() / GROUP.ln();
        &self.rows[(group.round().max(0.0) as usize).min(self.rows.len() - 1)]
    }

    /// The mean fit of beats at `first + n * period` from step `from` to `to`.
    fn along(&self, first: f64, period: f64, from: f64, to: f64) -> f64 {
        let row = self.row(period);
        let (mut sum, mut count) = (0.0, 0);
        let mut at = first + ((from - first) / period).ceil() * period;
        while at < to {
            if let Some(fit) = row.get(at.round().max(0.0) as usize) {
                sum += f64::from(*fit);
                count += 1;
            }
            at += period;
        }
        sum / f64::from(count.max(1))
    }
}

/// The beats of the track in samples, when its tempo changes. Nothing for a
/// track that one tempo fits, or when it is not clear.
///
/// `bpm` and `origin` are the fixed grid, and `attacks` the attack envelope
/// in hops of `hop` samples.
pub(crate) fn follow(
    bands: &Bands,
    attacks: &[f64],
    hop: f64,
    rate: f64,
    bpm: f64,
    origin: f64,
) -> Option<Vec<f64>> {
    let usual = 60.0 * STEPS / bpm;
    let origin = origin * STEPS / rate;
    if bands.len() < 2 * LONGEST || fits(bands, usual, origin) {
        return None;
    }
    let (beats, fit) = track(bands, usual);
    if !is_change(&beats, &fit, usual, origin) {
        return None;
    }
    let hops = rate / STEPS / hop;
    let places: Vec<f64> = beats.iter().map(|beat| beat.at as f64 * hops).collect();
    let places = onto_attacks(&places, attacks, rate / hop);
    let mut places = smooth(&beats, &places, rate / hop);
    let shift = attack_shift(&places, attacks, rate / hop);
    places.iter_mut().for_each(|at| *at += shift);
    let start = first_attack(attacks, &places, usual * rate / STEPS / hop);
    let beats: Vec<f64> = places[start..].iter().map(|at| at * hop).collect();
    let forward = beats.windows(2).all(|pair| pair[0] < pair[1]);
    (forward && beats.len() > WINDOW).then_some(beats)
}

/// The straight grid is on the beat in most of the track. This is quick, and
/// most tracks end here.
fn fits(bands: &Bands, usual: f64, origin: f64) -> bool {
    const FITTING: f64 = 0.8;
    let fit = Fit::measure(bands, vec![usual]);
    let steps = fit.rows[0].len() as f64;
    let window = usual * WINDOW as f64;
    let reach = (usual / 2.0) as i64;
    let (mut good, mut count) = (0, 0);
    let mut from = 0.0;
    while from + window <= steps {
        let (mut best, mut at) = (f64::MIN, 0);
        for offset in (-reach..=reach).step_by(2) {
            let value = fit.along(origin + offset as f64, usual, from, from + window);
            if value > best {
                (best, at) = (value, offset);
            }
        }
        count += 1;
        if best >= CLEAR * 0.7 && (at.abs() as f64) < OFF * STEPS {
            good += 1;
        }
        from += window;
    }
    f64::from(good) >= FITTING * f64::from(count)
}

/// The run of beats that fits best, when a beat may be a little longer or
/// shorter than the one before.
fn track(bands: &Bands, usual: f64) -> (Vec<Beat>, Fit) {
    let low = ((usual / REACH).ceil() as usize).max(SHORTEST);
    let high = ((usual * REACH) as usize).min(LONGEST);
    let width = high - low + 1;
    let mut periods = vec![low as f64 * GROUP.sqrt()];
    while periods[periods.len() - 1] * GROUP.sqrt() < high as f64 {
        periods.push(periods[periods.len() - 1] * GROUP);
    }
    let fit = Fit::measure(bands, periods);
    let rows: Vec<&[f32]> = (low..=high).map(|period| fit.row(period as f64)).collect();
    let steps = rows[0].len();

    /// How the best run got to a beat of this length at this step.
    #[derive(Clone, Copy)]
    enum From {
        Start,
        Same,
        Shorter,
        Longer,
        Jump,
    }
    let mut score = vec![0.0f32; steps * width];
    let mut from = vec![From::Start; steps * width];
    // The best length at each step.
    let mut top = vec![(0.0f32, 0usize); steps];
    for at in 0..steps {
        let mut best = (f32::MIN, 0);
        for index in 0..width {
            let period = low + index;
            let (mut value, mut way) = (0.0, From::Start);
            if at >= period {
                let before = (at - period) * width + index;
                (value, way) = (score[before], From::Same);
                if index > 0 && score[before - 1] - BEND > value {
                    (value, way) = (score[before - 1] - BEND, From::Shorter);
                }
                if index + 1 < width && score[before + 1] - BEND > value {
                    (value, way) = (score[before + 1] - BEND, From::Longer);
                }
                if top[at - period].0 - JUMP > value {
                    (value, way) = (top[at - period].0 - JUMP, From::Jump);
                }
            }
            // By length, so that a faster tempo does not win by having more
            // beats.
            value += rows[index][at] * period as f32 / 100.0;
            score[at * width + index] = value;
            from[at * width + index] = way;
            if value > best.0 {
                best = (value, index);
            }
        }
        top[at] = best;
    }

    let last = steps.saturating_sub(high)..steps;
    let Some(mut at) = last.max_by(|a, b| top[*a].0.total_cmp(&top[*b].0)) else {
        return (Vec::new(), fit);
    };
    let mut index = top[at].1;
    let mut beats = Vec::new();
    loop {
        let period = low + index;
        let way = from[at * width + index];
        beats.push(Beat {
            at,
            fit: f64::from(rows[index][at]),
            jumped: matches!(way, From::Jump),
        });
        if matches!(way, From::Start) {
            break;
        }
        at -= period;
        match way {
            From::Shorter => index -= 1,
            From::Longer => index += 1,
            From::Jump => index = top[at].1,
            From::Same | From::Start => {}
        }
    }
    beats.reverse();
    (beats, fit)
}

/// A run of [`WINDOW`] beats with a clear beat.
struct Window {
    middle: f64,
    /// Steps in a beat, by least squares.
    period: f64,
}

/// The beats that were followed say that the tempo changes, without a doubt.
///
/// The limits lie between what 200 tracks measured: live drummers on one side,
/// and everything a machine made on the other. A track in between keeps its
/// one tempo.
fn is_change(beats: &[Beat], fit: &Fit, usual: f64, origin: f64) -> bool {
    /// Clear windows it takes, and their share of the track.
    const WINDOWS: usize = 10;
    const CLEAR_SHARE: f64 = 0.6;
    /// The share of the clear windows where the straight grid is off.
    const OFF_SHARE: f64 = 0.25;
    /// How much better a beat fits there than on the straight grid.
    const GAIN: f64 = 0.8;
    /// How much the tempo varies: the ratio of a fast and a slow window.
    const VARIES: f64 = 1.006;
    /// The share of the windows from which a tempo counts as kept.
    const KEPT: f64 = 0.7;
    /// How far the best single tempo would be out, in seconds.
    const WANDERS: f64 = 0.035;

    let straight = |at: usize| {
        let place = (at as f64 - origin) / usual;
        (place - place.round()) * usual
    };
    let mut clear: Vec<Window> = Vec::new();
    let (mut off, mut gain) = (0, 0.0);
    for beats in beats.chunks_exact(WINDOW) {
        let here = beats.iter().map(|beat| beat.fit).sum::<f64>() / WINDOW as f64;
        let places: Vec<f64> = beats.iter().map(|beat| beat.at as f64).collect();
        let (period, ragged) = line_through(&places);
        if here < CLEAR || ragged > RAGGED * STEPS {
            continue;
        }
        clear.push(Window {
            middle: beats[WINDOW / 2].at as f64,
            period,
        });
        let mut away: Vec<f64> = beats.iter().map(|beat| straight(beat.at)).collect();
        away.sort_by(f64::total_cmp);
        if away[WINDOW / 2].abs() > OFF * STEPS || away[13] - away[2] > 2.0 * OFF * STEPS {
            off += 1;
            let (from, to) = (beats[0].at as f64, beats[WINDOW - 1].at as f64);
            gain += here - fit.along(origin, usual, from - usual / 2.0, to + usual / 2.0);
        }
    }
    let all = beats.len() / WINDOW;
    let count = clear.len();
    if count < WINDOWS
        || (count as f64) < CLEAR_SHARE * all as f64
        || f64::from(off) < OFF_SHARE * count as f64
        || gain < GAIN * f64::from(off)
        || !other_tempos_are_real(&clear, usual)
        || (kept(&clear) > KEPT && !has_second_tempo(&clear))
    {
        return false;
    }
    let mut periods: Vec<f64> = clear.iter().map(|window| window.period).collect();
    periods.sort_by(f64::total_cmp);
    let part = |share: f64| periods[((count - 1) as f64 * share).round() as usize];
    part(0.85) / part(0.15) >= VARIES && wander(&clear, usual) >= WANDERS * STEPS
}

/// The length of a beat by least squares, and how far the worst of `places` is
/// from that line.
fn line_through(places: &[f64]) -> (f64, f64) {
    let middle = (places.len() as f64 - 1.0) / 2.0;
    let mean = places.iter().sum::<f64>() / places.len() as f64;
    let (mut both, mut square) = (0.0, 0.0);
    for (index, place) in places.iter().enumerate() {
        let from = index as f64 - middle;
        both += from * (place - mean);
        square += from * from;
    }
    let period = both / square;
    let worst = places
        .iter()
        .enumerate()
        .map(|(index, place)| (place - mean - (index as f64 - middle) * period).abs())
        .fold(0.0, f64::max);
    (period, worst)
}

/// The windows at another tempo than the usual one are a few parts of the
/// track that each keep one tempo, and not one that a rhythm at the usual
/// tempo can be mistaken for. True when there are no such windows.
fn other_tempos_are_real(clear: &[Window], usual: f64) -> bool {
    /// Windows that agree on a tempo, which is 16 bars.
    const PART: usize = 4;
    const ALIKE: f64 = 0.015;
    /// Windows that may agree with nothing, as a share of all: a change falls
    /// inside a window, and a fill can mislead one.
    const STRAY: f64 = 0.1;
    /// Times the track goes to another tempo or back.
    const SWITCHES: usize = 4;
    /// A bar pattern reads at three quarters or five quarters of its tempo.
    const MISTAKEN: [f64; 3] = [1.5, 4.0 / 3.0, 1.25];
    const NEAR: f64 = 0.025;

    let away = |window: &Window| (window.period / usual).ln();
    let (mut stray, mut switches, mut other) = (0, 0, false);
    for window in clear {
        let here = away(window);
        let is_other = here.abs() > OTHER_TEMPO;
        if is_other {
            if MISTAKEN
                .iter()
                .any(|wrong| (here.abs() - wrong.ln()).abs() < NEAR)
            {
                return false;
            }
            let agree = clear
                .iter()
                .filter(|also| (away(also) - here).abs() < ALIKE);
            if agree.count() < PART {
                stray += 1;
                continue;
            }
        }
        switches += usize::from(is_other != other);
        other = is_other;
    }
    stray as f64 <= STRAY * clear.len() as f64 && switches <= SWITCHES
}

/// The share of the windows that keep the tempo in the middle of them all. A
/// machine keeps it nearly everywhere, whatever a few odd windows say.
fn kept(clear: &[Window]) -> f64 {
    let middle = middle(clear);
    let same = clear
        .iter()
        .filter(|window| (window.period / middle).ln().abs() < SAME);
    same.count() as f64 / clear.len() as f64
}

/// A part of the track keeps another tempo than most of it.
fn has_second_tempo(clear: &[Window]) -> bool {
    const PART: usize = 4;
    const APART: f64 = 0.04;
    let middle = middle(clear);
    clear.windows(PART).any(|part| {
        let first = part[0].period;
        (first / middle).ln().abs() > APART
            && part
                .iter()
                .all(|window| (window.period / first).ln().abs() < SAME)
    })
}

/// The beat of the window with the middle tempo.
fn middle(clear: &[Window]) -> f64 {
    let mut periods: Vec<f64> = clear.iter().map(|window| window.period).collect();
    periods.sort_by(f64::total_cmp);
    periods[periods.len() / 2]
}

/// How far the best single tempo would be out in steps, as the root mean
/// square over the clear windows. It comes from the tempo of each window and
/// not from where its beats are, so a beat that moves by half at an edit does
/// not look like a change of tempo.
fn wander(clear: &[Window], usual: f64) -> f64 {
    /// The most time that one pair of windows speaks for, so a long break
    /// does not multiply a small error.
    const LONGEST_GAP: f64 = 16.0 * STEPS;
    let mut places = vec![(clear[0].middle, 0.0)];
    let mut slip = 0.0;
    for pair in clear.windows(2) {
        let time = (pair[1].middle - pair[0].middle).min(LONGEST_GAP);
        slip += time * ((usual / pair[0].period + usual / pair[1].period) / 2.0 - 1.0);
        places.push((pair[1].middle, slip));
    }
    let count = places.len() as f64;
    let mean = |of: fn(&(f64, f64)) -> f64| places.iter().map(of).sum::<f64>() / count;
    let (middle, level) = (mean(|place| place.0), mean(|place| place.1));
    let (mut both, mut square) = (0.0, 0.0);
    for (at, slip) in &places {
        both += (at - middle) * (slip - level);
        square += (at - middle) * (at - middle);
    }
    let lean = both / square;
    let power: f64 = places
        .iter()
        .map(|(at, slip)| (slip - level - lean * (at - middle)).powi(2))
        .sum();
    (power / count).sqrt()
}

/// The places of the beats without the unevenness of a single hit. A part that
/// keeps its tempo becomes a straight line. There are `second` hops in a
/// second.
fn smooth(beats: &[Beat], places: &[f64], second: f64) -> Vec<f64> {
    /// The worst a beat may be from a straight line that replaces it, in
    /// seconds.
    const STRAIGHT: f64 = 0.010;
    let mut out = Vec::with_capacity(beats.len());
    for part in beats.chunk_by(|_, next| !next.jumped) {
        let places = &places[out.len()..][..part.len()];
        let clear = part.iter().map(|beat| beat.fit).sum::<f64>() >= CLEAR * part.len() as f64;
        if part.len() >= WINDOW && clear {
            let (period, worst) = line_through(places);
            if worst <= STRAIGHT * second {
                let mean = places.iter().sum::<f64>() / part.len() as f64;
                let middle = (part.len() as f64 - 1.0) / 2.0;
                out.extend((0..part.len()).map(|n| mean + (n as f64 - middle) * period));
                continue;
            }
        }
        out.extend(bent(part, places));
    }
    out
}

/// The smoothest line near the beats (Whittaker 1923): the squares of its
/// bends and of its distance to the beats, a beat with a poor fit counting
/// for less, are least together.
fn bent(beats: &[Beat], at: &[f64]) -> Vec<f64> {
    /// How much a bend counts. This follows a drummer over about four bars.
    const STIFF: f64 = 50.0;
    let count = beats.len();
    if count < 3 {
        return at.to_vec();
    }
    // The matrix has five diagonals: these are the middle one and the two
    // under it.
    let mut rows = vec![[0.0f64; 3]; count];
    let mut places = Vec::with_capacity(count);
    for ((row, beat), at) in rows.iter_mut().zip(beats).zip(at) {
        let weight = beat.fit.clamp(0.02, 2.0);
        row[0] = weight;
        places.push(weight * at);
    }
    for index in 0..count - 2 {
        for (a, left) in [1.0, -2.0, 1.0].into_iter().enumerate() {
            for (b, right) in [1.0, -2.0, 1.0].into_iter().enumerate().take(a + 1) {
                rows[index + a][a - b] += STIFF * left * right;
            }
        }
    }
    // Cholesky, and then down and back up.
    for index in 0..count {
        for back in (0..=2.min(index)).rev() {
            let column = index - back;
            let mut value = rows[index][back];
            for further in back + 1..=2.min(index) {
                value -= rows[index][further] * rows[column][further - back];
            }
            rows[index][back] = if back == 0 {
                value.max(1e-12).sqrt()
            } else {
                value / rows[column][0]
            };
        }
    }
    for index in 0..count {
        for back in 1..=2.min(index) {
            places[index] -= rows[index][back] * places[index - back];
        }
        places[index] /= rows[index][0];
    }
    for index in (0..count).rev() {
        for ahead in 1..=2.min(count - 1 - index) {
            places[index] -= rows[index + ahead][ahead] * places[index + ahead];
        }
        places[index] /= rows[index][0];
    }
    places
}

/// Moves each beat with the beats around it to where their attacks start. The
/// run of beats has whole steps for its tempo, so in a drift it is a little
/// behind.
fn onto_attacks(beats: &[f64], attacks: &[f64], second: f64) -> Vec<f64> {
    const AROUND: usize = 6;
    (0..beats.len())
        .map(|index| {
            let from = index.saturating_sub(AROUND);
            let to = (index + AROUND + 1).min(beats.len());
            beats[index] + attack_shift(&beats[from..to], attacks, second)
        })
        .collect()
}

/// How far these beats together are from where their attacks start. The
/// pattern of the beat is about 20 ms wide, and an attack is sharper. All of
/// it is in hops, and there are `second` of them in a second.
fn attack_shift(beats: &[f64], attacks: &[f64], second: f64) -> f64 {
    const HOPS: i64 = 7;
    const SPREAD: f64 = 0.02;
    const KERNEL: [f64; 5] = [0.1, 0.25, 0.3, 0.25, 0.1];
    let width = (2 * HOPS + 5) as usize;
    let mut found = vec![0.0; width];
    for beat in beats.iter() {
        let near = beat.round();
        for (index, sum) in found.iter_mut().enumerate() {
            let at = near + index as f64 - (HOPS + 2) as f64;
            if at >= 0.0 {
                *sum += attacks.get(at as usize).copied().unwrap_or(0.0);
            }
        }
    }
    let sums: Vec<f64> = found
        .windows(KERNEL.len())
        .map(|near| {
            near.iter()
                .zip(KERNEL)
                .map(|(value, part)| value * part)
                .sum()
        })
        .collect();
    let mut best = (0.0, 0.0);
    for index in 1..sums.len() - 1 {
        let offset = index as f64 - HOPS as f64;
        let away = offset / second / SPREAD;
        let value = sums[index] * (away * away * -0.5).exp();
        if value > best.0 {
            let shift = parabola(sums[index - 1], sums[index], sums[index + 1]);
            best = (value, offset + shift);
        }
    }
    best.1
}

#[cfg(test)]
mod tests {
    use crate::{estimate_beats, estimate_grid};

    const RATE: u32 = 44_100;

    /// A kick on every beat and a hat between them, with a beat at each time
    /// in seconds.
    fn drums(beats: &[f64]) -> Vec<f32> {
        let rate = f64::from(RATE);
        let mut out = vec![0.0f32; ((beats[beats.len() - 1] + 1.0) * rate) as usize];
        let mut noise = 1u32;
        for pair in beats.windows(2) {
            let start = (pair[0] * rate) as usize;
            for index in 0..(0.2 * rate) as usize {
                let time = index as f64 / rate;
                let turn = 50.0 * time + 4.0 * (1.0 - (-time * 40.0).exp());
                let kick = (std::f64::consts::TAU * turn).sin() * (-time * 18.0).exp();
                out[start + index] += 0.7 * kick as f32;
            }
            let start = ((pair[0] + pair[1]) / 2.0 * rate) as usize;
            for index in 0..(0.05 * rate) as usize {
                noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let hiss = noise as f32 / u32::MAX as f32 - 0.5;
                out[start + index] += 0.3 * hiss * (-(index as f32) / rate as f32 * 80.0).exp();
            }
        }
        out
    }

    /// Beats from 0.35 s, each as long as `bpm` says for its number.
    fn beats(count: usize, bpm: impl Fn(usize) -> f64) -> Vec<f64> {
        let mut at = 0.35;
        (0..count)
            .map(|number| {
                let here = at;
                at += 60.0 / bpm(number);
                here
            })
            .collect()
    }

    /// The worst distance from a beat of the track to a beat that was found,
    /// in seconds, leaving out `near` beats.
    fn worst(wanted: &[f64], found: &[f64], near: impl Fn(usize) -> bool) -> f64 {
        wanted
            .iter()
            .enumerate()
            .filter(|(number, _)| !near(*number))
            .map(|(_, at)| {
                found
                    .iter()
                    .map(|found| (found / f64::from(RATE) - at).abs())
                    .fold(f64::MAX, f64::min)
            })
            .fold(0.0, f64::max)
    }

    #[test]
    fn a_steady_track_keeps_its_one_grid() {
        let audio = drums(&beats(400, |_| 126.4));
        let found = estimate_beats(&audio, RATE).unwrap();
        assert_eq!(found.changes, None);
        assert_eq!(Some(found.grid), estimate_grid(&audio, RATE));
    }

    #[test]
    fn a_drummer_who_drifts_is_followed() {
        let played = beats(400, |number| 118.0 + 1.5 * (number as f64 / 25.0).sin());
        let found = estimate_beats(&drums(&played), RATE).unwrap();
        let found = found.changes.expect("the tempo changes");
        // The last beat has no sound in this track.
        let off = worst(&played, &found, |number| number == 399);
        assert!(off < 0.015, "{off} s off");
        assert!((found[0] / f64::from(RATE) - 0.35).abs() < 0.015);
    }

    #[test]
    fn two_tempos_in_one_track_are_both_found() {
        let played = beats(384, |number| if number < 192 { 126.0 } else { 108.0 });
        let found = estimate_beats(&drums(&played), RATE).unwrap();
        let found = found.changes.expect("the tempo changes");
        let off = worst(&played, &found, |number| {
            number.abs_diff(192) < 3 || number == 383
        });
        assert!(off < 0.015, "{off} s off");
        // No beat is left out or added, so the bars still count.
        let close = |at: f64| {
            let near = |found: &&f64| (**found / f64::from(RATE) - at).abs() < 0.02;
            found.iter().position(|found| near(&found)).unwrap()
        };
        assert_eq!(close(played[300]) - close(played[100]), 200);
    }

    #[test]
    fn a_cut_at_the_same_tempo_is_not_another_tempo() {
        let mut played = beats(400, |_| 124.0);
        played[200..].iter_mut().for_each(|at| *at += 0.2);
        let found = estimate_beats(&drums(&played), RATE).unwrap();
        assert_eq!(found.changes, None);
    }

    #[test]
    fn a_quick_drift_below_what_is_heard_stays_one_tempo() {
        let played = beats(400, |number| 120.0 + 0.3 * (number as f64 / 10.0).sin());
        let found = estimate_beats(&drums(&played), RATE).unwrap();
        assert_eq!(found.changes, None);
    }
}
