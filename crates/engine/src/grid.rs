//! How two beat grids compare: which octave fits, and how far apart the beats
//! are. The grid itself is [`dj_protocol::BeatGrid`].

use dj_protocol::BeatGrid;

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
