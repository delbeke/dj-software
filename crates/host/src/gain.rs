//! Auto gain: how much to turn a track up or down so that every track is as
//! loud as the next. The analyser measured the loudness and the peak.

/// Club masters sit around this. A track that is not measured yet is taken for
/// one, so it does not stand out above the tracks that are.
const UNMEASURED_LUFS: f64 = -8.0;

/// A stored loudness far off the scale does not silence a track.
const LOWEST_DB: f64 = -24.0;

/// The gain that brings a track of `loudness`, LUFS and sample peak, to
/// `target` LUFS. A quiet track is turned up only until its peak is at full
/// scale. The limiter is there for the mix, not to make one track louder.
pub(crate) fn auto_gain(loudness: Option<(f64, f64)>, target: f64) -> f32 {
    let (lufs, peak) = loudness
        .filter(|(lufs, peak)| lufs.is_finite() && peak.is_finite())
        .unwrap_or((UNMEASURED_LUFS, 1.0));
    let room = if peak > 0.0 { -20.0 * peak.log10() } else { 0.0 };
    let db = (target - lufs).min(room.max(0.0)).max(LOWEST_DB);
    10f64.powf(db / 20.0) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db(loudness: Option<(f64, f64)>) -> f64 {
        20.0 * f64::from(auto_gain(loudness, -11.0)).log10()
    }

    #[test]
    fn a_loud_track_comes_down_to_the_target() {
        assert!((db(Some((-6.0, 1.0))) + 5.0).abs() < 1e-4);
        // A peak over full scale does not take more off than the loudness asks.
        assert!((db(Some((-11.0, 1.2)))).abs() < 1e-4);
    }

    #[test]
    fn a_quiet_track_goes_up_as_far_as_its_peak_allows() {
        assert!((db(Some((-14.0, 0.5))) - 3.0).abs() < 1e-4);
        assert!((db(Some((-20.0, 0.5))) - 6.0206).abs() < 1e-3);
        assert!(db(Some((-14.0, 1.0))).abs() < 1e-4);
    }

    #[test]
    fn a_track_without_a_measurement_is_taken_for_a_club_master() {
        assert!((db(None) + 3.0).abs() < 1e-4);
        assert!((db(Some((f64::NAN, 1.0))) + 3.0).abs() < 1e-4);
        assert!((db(Some((40.0, 1.0))) - LOWEST_DB).abs() < 1e-4);
    }
}
