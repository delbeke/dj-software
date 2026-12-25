//! When a track counts as played.
//!
//! A track is played once it has been heard on the main output for the
//! configured time (`library.played_after_seconds`). Heard means the deck is
//! playing and its channel fader and its side of the crossfader are both open,
//! so a track that is only cued in the headphones never counts. The time adds
//! up across pauses and seeks while the track stays on the deck. Loading
//! another track starts over.
//!
//! The watch runs on the thread that publishes deck state, not on the audio
//! callback. It reads the snapshot the callback already publishes.

/// Below this, the channel is closed. About −20 dB on the fader times the
/// crossfader curve.
pub const AUDIBLE_GAIN: f64 = 0.1;

#[derive(Debug, Clone, Copy, Default)]
struct DeckWatch {
    track: Option<i64>,
    heard: f64,
    logged: bool,
}

/// What one deck looks like at one tick.
#[derive(Debug, Clone, Copy)]
pub struct DeckSample {
    pub track: Option<i64>,
    pub playing: bool,
    /// Channel fader times this deck's crossfader gain.
    pub gain: f64,
}

pub struct PlayWatch {
    threshold: f64,
    decks: Vec<DeckWatch>,
}

impl PlayWatch {
    pub fn new(threshold_seconds: f64, decks: usize) -> Self {
        Self {
            threshold: threshold_seconds.max(0.0),
            decks: vec![DeckWatch::default(); decks],
        }
    }

    /// Advance by `elapsed` seconds. Returns `(deck, track)` for every track
    /// that crossed the threshold on this tick.
    pub fn tick(&mut self, elapsed: f64, samples: &[DeckSample]) -> Vec<(usize, i64)> {
        let mut crossed = Vec::new();
        for (index, (watch, sample)) in self.decks.iter_mut().zip(samples).enumerate() {
            if watch.track != sample.track {
                *watch = DeckWatch {
                    track: sample.track,
                    ..DeckWatch::default()
                };
            }
            let Some(track) = sample.track else {
                continue;
            };
            if watch.logged || !sample.playing || sample.gain < AUDIBLE_GAIN {
                continue;
            }
            watch.heard += elapsed.max(0.0);
            if watch.heard >= self.threshold {
                watch.logged = true;
                crossed.push((index, track));
            }
        }
        crossed
    }
}

/// Each deck's gain through the equal-power crossfader the engine uses.
pub fn crossfader_gain(deck: usize, position: f64) -> f64 {
    let angle = position.clamp(0.0, 1.0) * std::f64::consts::FRAC_PI_2;
    match deck {
        0 => angle.cos(),
        1 => angle.sin(),
        _ => 1.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on(track: i64, gain: f64) -> DeckSample {
        DeckSample {
            track: Some(track),
            playing: true,
            gain,
        }
    }

    #[test]
    fn a_track_counts_after_the_threshold_once() {
        let mut watch = PlayWatch::new(30.0, 2);
        let empty = DeckSample {
            track: None,
            playing: false,
            gain: 1.0,
        };
        for _ in 0..29 {
            assert!(watch.tick(1.0, &[on(7, 1.0), empty]).is_empty());
        }
        assert_eq!(watch.tick(1.0, &[on(7, 1.0), empty]), vec![(0, 7)]);
        assert!(watch.tick(60.0, &[on(7, 1.0), empty]).is_empty(), "only once per load");
    }

    #[test]
    fn a_closed_fader_or_a_pause_does_not_count() {
        let mut watch = PlayWatch::new(10.0, 1);
        assert!(watch.tick(20.0, &[on(3, 0.0)]).is_empty(), "headphones only");
        let paused = DeckSample {
            track: Some(3),
            playing: false,
            gain: 1.0,
        };
        assert!(watch.tick(20.0, &[paused]).is_empty());
        assert!(watch.tick(6.0, &[on(3, 1.0)]).is_empty());
        assert!(watch.tick(20.0, &[paused]).is_empty());
        assert_eq!(watch.tick(4.0, &[on(3, 1.0)]), vec![(0, 3)], "time adds up across a pause");
    }

    #[test]
    fn loading_another_track_starts_over() {
        let mut watch = PlayWatch::new(10.0, 1);
        assert!(watch.tick(9.0, &[on(1, 1.0)]).is_empty());
        assert!(watch.tick(9.0, &[on(2, 1.0)]).is_empty());
        assert_eq!(watch.tick(1.0, &[on(2, 1.0)]), vec![(0, 2)]);
    }

    #[test]
    fn the_crossfader_closes_the_far_deck() {
        assert!(crossfader_gain(1, 0.0) < AUDIBLE_GAIN);
        assert!(crossfader_gain(0, 1.0) < AUDIBLE_GAIN);
        assert!(crossfader_gain(0, 0.5) > 0.7);
    }
}
