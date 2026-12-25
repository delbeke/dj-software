//! A fixed beat grid and the snap settings that read it.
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
