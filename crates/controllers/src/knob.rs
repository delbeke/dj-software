//! Knob positions and the engine values they stand for.
//!
//! A position is `0` fully left to `1` fully right. A 14-bit knob at 12
//! o'clock sends 64 and 0, which is a hair right of the middle, so a small
//! zone around the middle counts as the middle: the EQ is flat and the filter
//! is bypassed there.

/// Half-width of the zone around 12 o'clock that counts as the middle. One
/// step of a 7-bit knob.
const DETENT: f64 = 1.0 / 127.0;

/// One step from fully left. Fully left is silence.
const FLOOR_DB: f64 = -26.0;

/// The EQ fully right.
const EQ_BOOST_DB: f64 = 6.0;

fn centred(position: f64) -> bool {
    (position - 0.5).abs() <= DETENT
}

/// TRIM fully right.
const TRIM_BOOST_DB: f64 = 9.0;

/// Isolator gain for a knob position: kill fully left, flat in the middle,
/// +6 dB fully right. Each half is a straight line in decibels.
pub fn eq_gain(position: f64) -> f64 {
    gain(position, EQ_BOOST_DB)
}

/// Where the knob would sit for an engine gain, for soft takeover.
pub fn eq_position(gain: f64) -> f64 {
    position_of(gain, EQ_BOOST_DB)
}

/// TRIM: silence fully left, unity in the middle, +9 dB fully right.
pub fn trim_gain(position: f64) -> f64 {
    gain(position, TRIM_BOOST_DB)
}

/// Where TRIM would sit for an engine gain, for soft takeover.
pub fn trim_position(gain: f64) -> f64 {
    position_of(gain, TRIM_BOOST_DB)
}

fn gain(position: f64, boost: f64) -> f64 {
    if centred(position) {
        return 1.0;
    }
    if position <= 0.0 {
        return 0.0;
    }
    let db = if position < 0.5 {
        FLOOR_DB * (0.5 - position) / 0.5
    } else {
        boost * ((position.min(1.0) - 0.5) / 0.5)
    };
    10f64.powf(db / 20.0)
}

fn position_of(gain: f64, boost: f64) -> f64 {
    if !gain.is_finite() || gain <= 0.0 {
        return 0.0;
    }
    let db = 20.0 * gain.log10();
    if db < 0.0 {
        0.5 - 0.5 * (db / FLOOR_DB).min(1.0)
    } else {
        0.5 + 0.5 * (db / boost).min(1.0)
    }
}

/// Filter position: low-pass to the left, bypass in the middle, high-pass to
/// the right. The engine uses the same scale.
pub fn filter_position(position: f64) -> f64 {
    if centred(position) {
        0.5
    } else {
        position.clamp(0.0, 1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn twelve_o_clock_is_flat_and_bypassed() {
        let middle = 8192.0 / 16383.0;
        assert_eq!(eq_gain(middle), 1.0);
        assert_eq!(filter_position(middle), 0.5);
        assert_eq!(eq_gain(64.0 / 127.0), 1.0);
    }

    #[test]
    fn eq_ends_are_a_kill_and_a_boost() {
        assert_eq!(eq_gain(0.0), 0.0);
        let floor = eq_gain(1.0 / 16383.0);
        assert!((20.0 * floor.log10() + 26.0).abs() < 0.1, "{floor}");
        let top = eq_gain(1.0);
        assert!((20.0 * top.log10() - 6.0).abs() < 1e-9, "{top}");
    }

    #[test]
    fn trim_is_unity_at_twelve_and_9_db_at_the_end() {
        assert_eq!(trim_gain(8192.0 / 16383.0), 1.0);
        assert_eq!(trim_gain(0.0), 0.0);
        assert!((20.0 * trim_gain(1.0).log10() - 9.0).abs() < 1e-9);
        for position in [0.1, 0.4, 0.6, 1.0] {
            assert!((trim_position(trim_gain(position)) - position).abs() < 1e-9);
        }
    }

    #[test]
    fn eq_position_undoes_eq_gain() {
        for position in [0.1, 0.25, 0.4, 0.6, 0.75, 0.9, 1.0] {
            let back = eq_position(eq_gain(position));
            assert!((back - position).abs() < 1e-9, "{position} -> {back}");
        }
        assert_eq!(eq_position(1.0), 0.5);
        assert_eq!(eq_position(0.0), 0.0);
    }
}
