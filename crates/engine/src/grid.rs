//! A fixed beat grid and the snap settings that read it.
//!
//! The grid is in source frames. Tempo does not move the beats; it only
//! changes how fast the playhead travels across them. Phrase quantize is one
//! bar until a phrase detector exists.

/// How far a snapped gesture may move.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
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
    /// Same width as a bar until phrase detection exists.
    Phrase,
}

impl Division {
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
            Division::Bar | Division::Phrase => Some(4.0),
        }
    }
}

/// Which gestures snap, and to what. Stored cue samples are not rewritten
/// when this changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Quantize {
    pub division: Division,
    pub cue_set: bool,
    pub cue_jump: bool,
    pub loop_in: bool,
    pub loop_out: bool,
    pub play_start: bool,
    pub beat_jump: bool,
    /// A jump while following the master slides onto the master's phase.
    pub use_master_phase: bool,
}

impl Default for Quantize {
    fn default() -> Self {
        Self {
            division: Division::Beat,
            cue_set: true,
            cue_jump: true,
            loop_in: true,
            loop_out: true,
            play_start: true,
            beat_jump: true,
            use_master_phase: true,
        }
    }
}

/// Beats of a track that has one tempo. `origin` is the source frame of beat 0.
#[derive(Debug, Clone, Copy, PartialEq)]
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

/// Shortest signed distance on a circle `period` beats long, so at most half
/// of that either way.
pub fn wrap_phase(delta: f64, period: f64) -> f64 {
    let wrapped = delta.rem_euclid(period);
    if wrapped > period * 0.5 {
        wrapped - period
    } else {
        wrapped
    }
}

/// How far two decks can be apart before another beat is nearer, in follower
/// beats. `ratio` is follower beats per leader beat. A follower at half time
/// fits on every leader beat, which is every half beat of its own.
pub fn beat_period(ratio: f64) -> f64 {
    ratio.min(1.0)
}

/// `0.5`, `1`, or `2`, whichever brings `leader_bpm` nearest to `follower_bpm`.
/// A 140 BPM track following a 70 BPM leader picks `2` and stays at double-time.
pub fn octave_ratio(leader_bpm: f64, follower_bpm: f64) -> f64 {
    let mut best = 1.0;
    let mut best_error = f64::MAX;
    for ratio in [0.5, 1.0, 2.0] {
        let error = (leader_bpm * ratio - follower_bpm).abs();
        if error < best_error {
            best_error = error;
            best = ratio;
        }
    }
    best
}

/// Fader value that puts the follower on the leader's octave.
pub fn matched_tempo(leader_bpm: f64, leader_tempo: f64, follower_bpm: f64) -> f64 {
    if follower_bpm <= 0.0 {
        return 1.0;
    }
    let heard = leader_bpm * leader_tempo;
    heard * octave_ratio(heard, follower_bpm) / follower_bpm
}

/// Where a deck is, for comparing two of them without a long argument list.
pub struct Playhead<'a> {
    pub grid: &'a BeatGrid,
    /// Source frames.
    pub position: f64,
    /// The fader, without the sync bend.
    pub tempo: f64,
    /// The file's rate, which the grid is measured in.
    pub sample_rate: u32,
}

/// How far ahead the leader is, in follower beats. Positive means speed up.
/// Each grid is measured in its own file's sample rate.
pub fn phase_error(leader: Playhead<'_>, follower: Playhead<'_>) -> f64 {
    let leader_heard = leader.grid.bpm * leader.tempo;
    let follower_heard = follower.grid.bpm * follower.tempo;
    if leader_heard <= 0.0 || follower_heard <= 0.0 {
        return 0.0;
    }
    let leader_phase = leader.grid.phase(leader.position, leader.sample_rate);
    let follower_phase = follower.grid.phase(follower.position, follower.sample_rate);
    let ratio = follower_heard / leader_heard;
    wrap_phase(leader_phase * ratio - follower_phase, beat_period(ratio))
}
