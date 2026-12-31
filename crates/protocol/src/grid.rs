//! The beat grid and the snap settings that read it.
//!
//! The grid is in source frames. Tempo does not move the beats; it only
//! changes how fast the playhead travels across them.

use serde::{Deserialize, Serialize};

/// How far a snapped gesture may move. On the wire it is a width in beats, and
/// 0 is off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(into = "f64", from = "f64")]
pub enum Division {
    Off,
    Sixteenth,
    Eighth,
    Quarter,
    Half,
    #[default]
    Beat,
    TwoBeats,
    /// Four beats.
    Bar,
}

impl Division {
    pub const ALL: [Self; 8] = [
        Self::Off,
        Self::Sixteenth,
        Self::Eighth,
        Self::Quarter,
        Self::Half,
        Self::Beat,
        Self::TwoBeats,
        Self::Bar,
    ];

    /// Width of one step, in beats. `Off` does not snap.
    pub fn beats(self) -> Option<f64> {
        match self {
            Division::Off => None,
            Division::Sixteenth => Some(1.0 / 16.0),
            Division::Eighth => Some(1.0 / 8.0),
            Division::Quarter => Some(1.0 / 4.0),
            Division::Half => Some(1.0 / 2.0),
            Division::Beat => Some(1.0),
            Division::TwoBeats => Some(2.0),
            Division::Bar => Some(4.0),
        }
    }
}

impl From<Division> for f64 {
    fn from(division: Division) -> Self {
        division.beats().unwrap_or(0.0)
    }
}

/// A width that is not in the list is off.
impl From<f64> for Division {
    fn from(beats: f64) -> Self {
        Self::ALL
            .into_iter()
            .find(|division| division.beats() == Some(beats))
            .unwrap_or(Self::Off)
    }
}

/// Which gestures snap, and to what. Stored cue samples are not rewritten
/// when this changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Quantize {
    pub division: Division,
    pub cue_set: bool,
    pub cue_jump: bool,
    /// Loop in, loop out, and the start of a beat loop.
    pub loops: bool,
    pub play_start: bool,
    pub beat_jump: bool,
    /// A jump while following the master slides onto the master's phase.
    pub master_phase: bool,
}

impl Default for Quantize {
    fn default() -> Self {
        Self {
            division: Division::Beat,
            cue_set: true,
            cue_jump: true,
            loops: true,
            play_start: true,
            beat_jump: true,
            master_phase: true,
        }
    }
}

/// Beats of a track that has one tempo. `origin` is the source frame of beat 0.
/// On a track whose tempo changes it is the line of the stretch under the
/// playhead, from a [`TempoMap`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BeatGrid {
    pub bpm: f64,
    pub origin: f64,
}

impl BeatGrid {
    /// Source frames in one beat at `sample_rate`. A grid without a positive
    /// BPM has no finite beat, so it answers `f64::MAX`.
    pub fn beat_frames(&self, sample_rate: u32) -> f64 {
        if self.bpm <= 0.0 || sample_rate == 0 {
            return f64::MAX;
        }
        sample_rate as f64 * 60.0 / self.bpm
    }

    /// Fraction through the current beat, in `[0, 1)`.
    pub fn phase(&self, position: f64, sample_rate: u32) -> f64 {
        let beat = self.beat_frames(sample_rate);
        ((position - self.origin) / beat).rem_euclid(1.0)
    }

    /// The division boundary at or before `position`, and the next one.
    pub fn neighbours(
        &self,
        position: f64,
        sample_rate: u32,
        division: Division,
    ) -> Option<(f64, f64)> {
        let beats = division.beats()?;
        let step = self.beat_frames(sample_rate) * beats;
        if step <= 0.0 || !step.is_finite() {
            return None;
        }
        let index = ((position - self.origin) / step).floor();
        let prev = self.origin + index * step;
        Some((prev, prev + step))
    }

    /// The beat nearest `position` when it is at most `reach` frames away and
    /// not before the start of the file. Cue snapping reads this.
    pub fn beat_within(&self, position: f64, sample_rate: u32, reach: f64) -> Option<f64> {
        let beat = self.beat_frames(sample_rate);
        let usable = beat.is_finite() && beat > 0.0 && self.origin.is_finite();
        if !usable || reach.is_nan() || reach <= 0.0 {
            return None;
        }
        let nearest = self.origin + ((position - self.origin) / beat).round() * beat;
        (nearest >= 0.0 && (nearest - position).abs() <= reach).then_some(nearest)
    }

    /// True when the next boundary is closer than the previous one.
    pub fn in_second_half(&self, position: f64, sample_rate: u32, division: Division) -> bool {
        let Some((prev, next)) = self.neighbours(position, sample_rate, division) else {
            return false;
        };
        position - prev >= (next - prev) * 0.5
    }
}

/// How far a beat may lie from the line of its stretch, in beats. It is 4 ms
/// at 120 BPM: more than the whole milliseconds rekordbox stores, and less
/// than an ear can tell.
const STRAIGHT: f64 = 0.008;
/// A single beat this far from the tempo before it is a cut in the music and
/// not a tempo.
const CUT: f64 = 0.1;

/// A part of a track that keeps one tempo.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Stretch {
    /// The source frame of the first beat in it. The part before the first
    /// stretch of a track belongs to that one.
    pub start: f64,
    /// The number of that beat. One that divides by 4 is the first of a bar.
    pub beat: f64,
    /// Source frames in one beat.
    pub period: f64,
}

impl Stretch {
    /// The grid of this stretch, as if the track had no other. Its origin is
    /// where beat 0 would be, so counting from it gives the numbers of the
    /// beats in this stretch.
    fn line(&self, sample_rate: u32) -> BeatGrid {
        BeatGrid {
            bpm: f64::from(sample_rate) * 60.0 / self.period,
            origin: self.start - self.beat * self.period,
        }
    }
}

/// The beats of a track whose tempo changes. Built off the audio thread and
/// only read there. There is at least one stretch.
#[derive(Debug, Clone, PartialEq)]
pub struct TempoMap {
    stretches: Vec<Stretch>,
}

impl TempoMap {
    /// The fewest straight stretches through `beats`, each a number and a
    /// source frame. Nothing for fewer than two beats, or for beats that do
    /// not run forward.
    pub fn through(beats: &[(i64, f64)]) -> Option<Self> {
        let forward = |pair: &[(i64, f64)]| pair[0].0 < pair[1].0 && pair[0].1 < pair[1].1;
        let finite = beats.iter().all(|beat| beat.1.is_finite());
        if beats.len() < 2 || !finite || !beats.windows(2).all(forward) {
            return None;
        }
        let mut stretches: Vec<Stretch> = Vec::new();
        let mut from = 0;
        while from + 1 < beats.len() {
            let (first, start) = beats[from];
            // Every beat leaves room for the tempos that pass close to it.
            let (mut least, mut most) = (0.0f64, f64::MAX);
            let mut to = from;
            for (index, (number, frame)) in beats.iter().enumerate().skip(from + 1) {
                // A number that is left out is where a bar starts early.
                if *number != beats[index - 1].0 + 1 {
                    break;
                }
                let count = (number - first) as f64;
                let away = (frame - start) / count * STRAIGHT;
                let low = least.max((frame - start - away) / count);
                let high = most.min((frame - start + away) / count);
                if low > high {
                    break;
                }
                (least, most, to) = (low, high, index);
            }
            if to == from {
                // The beat before a bar that starts early runs at the old tempo.
                let gap = beats[from + 1].1 - start;
                let period = stretches.last().map_or(gap, |last| last.period);
                stretches.push(Stretch { start, beat: first as f64, period });
                from += 1;
                continue;
            }
            let period = ((beats[to].1 - start) / (beats[to].0 - first) as f64).clamp(least, most);
            let cut = to == from + 1
                && to + 1 < beats.len()
                && stretches.last().is_some_and(|last| (period / last.period - 1.0).abs() > CUT);
            if !cut {
                stretches.push(Stretch { start, beat: first as f64, period });
            }
            from = to;
        }
        Some(Self { stretches })
    }

    pub fn stretches(&self) -> &[Stretch] {
        &self.stretches
    }

    /// The stretch at `position`.
    pub fn index(&self, position: f64) -> usize {
        self.stretches
            .partition_point(|stretch| stretch.start <= position)
            .saturating_sub(1)
    }

    /// The line of stretch `index`. The last one for an index past the end.
    pub fn line(&self, index: usize, sample_rate: u32) -> BeatGrid {
        self.stretches[index.min(self.stretches.len() - 1)].line(sample_rate)
    }

    /// Where stretch `index` ends, or nothing for the last one.
    pub fn end(&self, index: usize) -> Option<f64> {
        self.stretches.get(index.saturating_add(1)).map(|next| next.start)
    }

    /// The beat at `position`, with its fraction.
    pub fn beat_at(&self, position: f64) -> f64 {
        let index = self.index(position);
        let stretch = self.stretches[index];
        let beat = stretch.beat + (position - stretch.start) / stretch.period;
        // The last beat of a stretch that is cut can be long.
        match self.stretches.get(index + 1) {
            Some(next) => beat.min(next.beat - 1e-6),
            None => beat,
        }
    }

    /// The source frame of `beat`.
    pub fn frame_of(&self, beat: f64) -> f64 {
        let index = self
            .stretches
            .partition_point(|stretch| stretch.beat <= beat)
            .saturating_sub(1);
        let stretch = self.stretches[index];
        let frame = stretch.start + (beat - stretch.beat) * stretch.period;
        match self.end(index) {
            Some(end) => frame.min(end),
            None => frame,
        }
    }

    /// The division boundary at or before `position`, and the next one.
    pub fn neighbours(&self, position: f64, division: Division) -> Option<(f64, f64)> {
        let beats = division.beats()?;
        // A position on a boundary can come out a rounding error before it.
        let index = (self.beat_at(position) / beats + 1e-9).floor();
        Some((self.frame_of(index * beats), self.frame_of((index + 1.0) * beats)))
    }

    /// The beat nearest `position` when it is at most `reach` frames away and
    /// not before the start of the file, as [`BeatGrid::beat_within`].
    pub fn beat_within(&self, position: f64, reach: f64) -> Option<f64> {
        let (before, after) = self.neighbours(position, Division::Beat)?;
        let nearest = if position - before <= after - position { before } else { after };
        (reach > 0.0 && nearest >= 0.0 && (nearest - position).abs() <= reach).then_some(nearest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    /// Beats at `beats` numbers, each run at its own period.
    fn runs(runs: &[(i64, usize, f64)]) -> Vec<(i64, f64)> {
        let mut frame = 1_000.0;
        let mut out = Vec::new();
        for &(first, count, period) in runs {
            for index in 0..count {
                out.push((first + index as i64, frame));
                frame += period;
            }
        }
        out
    }

    #[test]
    fn one_tempo_is_one_stretch_also_with_whole_milliseconds() {
        let mut beats = runs(&[(0, 400, 22_153.8)]);
        for beat in &mut beats {
            beat.1 = (beat.1 / 48.0).floor() * 48.0;
        }
        let map = TempoMap::through(&beats).unwrap();
        assert_eq!(map.stretches().len(), 1);
        assert!((map.line(0, RATE).bpm - 130.0).abs() < 0.01);
    }

    #[test]
    fn two_tempos_are_two_stretches_that_meet_on_the_beat() {
        let beats = runs(&[(0, 32, 24_000.0), (32, 33, 28_800.0)]);
        let map = TempoMap::through(&beats).unwrap();
        assert_eq!(map.stretches().len(), 2);
        let change = 1_000.0 + 32.0 * 24_000.0;
        assert_eq!(map.end(0), Some(change));
        assert_eq!(map.line(map.index(change - 1.0), RATE).bpm, 120.0);
        assert_eq!(map.line(map.index(change), RATE).bpm, 100.0);
        // Two beats either side of the change.
        assert_eq!(map.neighbours(change + 5.0, Division::Bar), Some((change, change + 4.0 * 28_800.0)));
        assert_eq!(map.neighbours(change - 5.0, Division::Bar), Some((change - 96_000.0, change)));
        assert!((map.frame_of(map.beat_at(change - 48_000.0) + 4.0) - (change + 57_600.0)).abs() < 1e-3);
        // The line of the second stretch keeps the numbers of the beats.
        let line = map.line(1, RATE);
        assert!(((change - line.origin) / line.beat_frames(RATE) - 32.0).abs() < 1e-9);
        // Before the first beat and after the last the tempos go on.
        assert!((map.beat_at(-23_000.0) + 1.0).abs() < 1e-9);
        assert!((map.frame_of(74.0) - (change + 42.0 * 28_800.0)).abs() < 1e-6);
    }

    #[test]
    fn a_cut_inside_a_beat_is_not_a_tempo_of_its_own() {
        let mut beats = runs(&[(0, 16, 24_000.0)]);
        let cut = beats.last().unwrap().1 + 9_000.0;
        beats.extend((0..16).map(|index| (16 + index, cut + index as f64 * 20_000.0)));
        let map = TempoMap::through(&beats).unwrap();
        let periods: Vec<f64> = map.stretches().iter().map(|stretch| stretch.period).collect();
        assert_eq!(periods, [24_000.0, 20_000.0]);
        assert_eq!(map.end(0), Some(cut));
        assert_eq!(map.neighbours(cut - 10.0, Division::Beat), Some((cut - 9_000.0, cut)));
    }

    #[test]
    fn a_bar_that_starts_early_keeps_its_place() {
        let beats = runs(&[(0, 6, 24_000.0), (8, 8, 24_000.0)]);
        let map = TempoMap::through(&beats).unwrap();
        let bar = 1_000.0 + 6.0 * 24_000.0;
        assert_eq!(map.neighbours(bar + 10.0, Division::Bar), Some((bar, bar + 96_000.0)));
        assert_eq!(map.neighbours(bar - 10.0, Division::Bar), Some((bar - 48_000.0, bar)));
        assert_eq!(map.neighbours(bar - 10.0, Division::Beat), Some((bar - 24_000.0, bar)));
        assert!(map.stretches().iter().all(|stretch| stretch.period == 24_000.0));
    }

    #[test]
    fn a_drifting_drummer_stays_within_the_reach_of_an_ear() {
        let mut frame = 0.0;
        let beats: Vec<(i64, f64)> = (0..600)
            .map(|beat| {
                frame += 24_000.0 * (1.0 + 0.02 * (f64::from(beat) / 40.0).sin());
                (i64::from(beat), frame)
            })
            .collect();
        let map = TempoMap::through(&beats).unwrap();
        assert!(map.stretches().len() < 150, "{}", map.stretches().len());
        for (number, frame) in &beats {
            let away = (map.frame_of(*number as f64) - frame).abs() / f64::from(RATE);
            assert!(away < 0.005, "beat {number} is {away} s away");
        }
    }

    #[test]
    fn beats_that_do_not_run_forward_are_no_map() {
        assert!(TempoMap::through(&[]).is_none());
        assert!(TempoMap::through(&[(0, 5.0)]).is_none());
        assert!(TempoMap::through(&[(0, 5.0), (1, 5.0)]).is_none());
        assert!(TempoMap::through(&[(1, 5.0), (1, 6.0)]).is_none());
        assert!(TempoMap::through(&[(0, 5.0), (1, f64::INFINITY)]).is_none());
    }
}
