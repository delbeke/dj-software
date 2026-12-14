//! What the controller reads back: the engine values a button toggles, a knob
//! takes over, and a light shows. The callback stores them after each buffer.
//! Every field is an atomic, so the store neither locks nor allocates.
//!
//! The browse knob and the load buttons do not reach the engine. They count
//! up here, and the screen moves its list or loads its row when a count moves.

use std::sync::atomic::{AtomicI64, AtomicU16, AtomicU64, AtomicU8, Ordering};

use dj_engine::{CueSlot, Engine, EqBand};

const DECKS: usize = 2;

pub struct Panel {
    playing: AtomicU8,
    loaded: AtomicU8,
    headphone_cue: AtomicU8,
    looping: AtomicU8,
    at_cue: AtomicU8,
    following: AtomicU8,
    /// One bit per pad, eight per deck.
    hot: AtomicU16,
    tempo: [AtomicU64; DECKS],
    gain: [AtomicU64; DECKS],
    eq: [[AtomicU64; 3]; DECKS],
    filter: [AtomicU64; DECKS],
    /// Loop length in beats, NaN with no loop or no grid.
    loop_beats: [AtomicU64; DECKS],
    crossfader: AtomicU64,
    cue_mix: AtomicU64,
    browse: AtomicI64,
    loads: [AtomicU64; DECKS],
}

fn float(value: f64) -> AtomicU64 {
    AtomicU64::new(value.to_bits())
}

fn read(cell: &AtomicU64) -> f64 {
    f64::from_bits(cell.load(Ordering::Relaxed))
}

fn bit(mask: &AtomicU8, deck: u8) -> bool {
    let Some(bit) = 1u8.checked_shl(u32::from(deck)) else {
        return false;
    };
    (mask.load(Ordering::Relaxed) & bit) != 0
}

fn band_index(band: EqBand) -> usize {
    match band {
        EqBand::Low => 0,
        EqBand::Mid => 1,
        EqBand::High => 2,
    }
}

impl Default for Panel {
    fn default() -> Self {
        Self {
            playing: AtomicU8::new(0),
            loaded: AtomicU8::new(0),
            headphone_cue: AtomicU8::new(0),
            looping: AtomicU8::new(0),
            at_cue: AtomicU8::new(0),
            following: AtomicU8::new(0),
            hot: AtomicU16::new(0),
            tempo: std::array::from_fn(|_| float(1.0)),
            gain: std::array::from_fn(|_| float(1.0)),
            eq: std::array::from_fn(|_| std::array::from_fn(|_| float(1.0))),
            filter: std::array::from_fn(|_| float(0.5)),
            loop_beats: std::array::from_fn(|_| float(f64::NAN)),
            crossfader: float(0.5),
            cue_mix: float(0.0),
            browse: AtomicI64::new(0),
            loads: std::array::from_fn(|_| AtomicU64::new(0)),
        }
    }
}

impl Panel {
    /// Called on the callback after the buffer is rendered.
    pub fn publish(&self, engine: &Engine) {
        let mut playing = 0u8;
        let mut loaded = 0u8;
        let mut cued = 0u8;
        let mut looping = 0u8;
        let mut at_cue = 0u8;
        let mut following = 0u8;
        let mut hot = 0u16;
        for index in 0..DECKS {
            let Some(deck) = engine.deck(index) else {
                continue;
            };
            let flag = 1u8 << index;
            if deck.is_playing() {
                playing |= flag;
            }
            if deck.duration_frames() > 0.0 {
                loaded |= flag;
            }
            if engine.headphone_cue(index) {
                cued |= flag;
            }
            if deck.is_following() {
                following |= flag;
            }
            let held = deck.is_previewing_cue();
            if held || (!deck.is_playing() && deck.at_main_cue()) {
                at_cue |= flag;
            }
            for slot in 0..8u8 {
                if deck.cue(CueSlot::Hot(slot)).is_some() {
                    hot |= 1u16 << (index * 8 + slot as usize);
                }
            }
            let mut beats = f64::NAN;
            if let Some((start, end)) = deck.loop_region() {
                looping |= flag;
                let beat = match (deck.grid(), deck.sample_rate()) {
                    (Some(grid), Some(rate)) => grid.beat_frames(rate),
                    _ => f64::MAX,
                };
                if beat.is_finite() && beat > 0.0 && beat < f64::MAX {
                    beats = (end - start) / beat;
                }
            }
            self.loop_beats[index].store(beats.to_bits(), Ordering::Relaxed);
            self.tempo[index].store(deck.tempo().to_bits(), Ordering::Relaxed);
            self.gain[index].store(f64::from(engine.gain(index)).to_bits(), Ordering::Relaxed);
            for band in [EqBand::Low, EqBand::Mid, EqBand::High] {
                let gain = f64::from(deck.eq(band));
                self.eq[index][band_index(band)].store(gain.to_bits(), Ordering::Relaxed);
            }
            let filter = f64::from(deck.filter());
            self.filter[index].store(filter.to_bits(), Ordering::Relaxed);
        }
        self.playing.store(playing, Ordering::Relaxed);
        self.loaded.store(loaded, Ordering::Relaxed);
        self.headphone_cue.store(cued, Ordering::Relaxed);
        self.looping.store(looping, Ordering::Relaxed);
        self.at_cue.store(at_cue, Ordering::Relaxed);
        self.following.store(following, Ordering::Relaxed);
        self.hot.store(hot, Ordering::Relaxed);
        self.crossfader
            .store(f64::from(engine.crossfader()).to_bits(), Ordering::Relaxed);
        self.cue_mix
            .store(f64::from(engine.cue_mix()).to_bits(), Ordering::Relaxed);
    }

    /// The browse knob turned. Clockwise is positive.
    pub fn browse(&self, clicks: i32) {
        self.browse.fetch_add(i64::from(clicks), Ordering::Relaxed);
    }

    /// A load button was pressed.
    pub fn load(&self, deck: u8) {
        if let Some(count) = self.loads.get(deck as usize) {
            count.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Every browse click since the host started.
    pub fn browsed(&self) -> i64 {
        self.browse.load(Ordering::Relaxed)
    }

    /// Load presses per deck since the host started.
    pub fn loads(&self) -> Vec<u64> {
        self.loads
            .iter()
            .map(|count| count.load(Ordering::Relaxed))
            .collect()
    }
}

impl dj_controllers::State for Panel {
    fn playing(&self, deck: u8) -> bool {
        bit(&self.playing, deck)
    }

    fn loaded(&self, deck: u8) -> bool {
        bit(&self.loaded, deck)
    }

    fn tempo(&self, deck: u8) -> f64 {
        self.tempo.get(deck as usize).map(read).unwrap_or(1.0)
    }

    fn gain(&self, deck: u8) -> f64 {
        self.gain.get(deck as usize).map(read).unwrap_or(1.0)
    }

    fn headphone_cue(&self, deck: u8) -> bool {
        bit(&self.headphone_cue, deck)
    }

    fn crossfader(&self) -> f64 {
        read(&self.crossfader)
    }

    fn eq(&self, deck: u8, band: EqBand) -> f64 {
        self.eq
            .get(deck as usize)
            .map(|bands| read(&bands[band_index(band)]))
            .unwrap_or(1.0)
    }

    fn filter(&self, deck: u8) -> f64 {
        self.filter.get(deck as usize).map(read).unwrap_or(0.5)
    }

    fn cue_mix(&self) -> f64 {
        read(&self.cue_mix)
    }

    fn looping(&self, deck: u8) -> bool {
        bit(&self.looping, deck)
    }

    fn loop_beats(&self, deck: u8) -> Option<f64> {
        let beats = self.loop_beats.get(deck as usize).map(read)?;
        (beats.is_finite() && self.looping(deck)).then_some(beats)
    }

    fn at_main_cue(&self, deck: u8) -> bool {
        bit(&self.at_cue, deck)
    }

    fn following(&self, deck: u8) -> bool {
        bit(&self.following, deck)
    }

    fn hot_cue(&self, deck: u8, slot: u8) -> bool {
        if deck as usize >= DECKS || slot >= 8 {
            return false;
        }
        let bit = 1u16 << (deck as usize * 8 + slot as usize);
        (self.hot.load(Ordering::Relaxed) & bit) != 0
    }
}

#[cfg(test)]
mod tests {
    use dj_controllers::State;
    use dj_engine::{Audio, BeatGrid, Command};

    use super::*;

    #[test]
    fn a_headphone_cue_is_published_for_the_mapping() {
        let panel = Panel::default();
        let mut engine = Engine::new(48_000);
        engine.apply(1, Command::SetHeadphoneCue(true));
        panel.publish(&engine);
        assert!(panel.headphone_cue(1));
        assert!(!panel.headphone_cue(0));
        engine.apply(1, Command::SetHeadphoneCue(false));
        panel.publish(&engine);
        assert!(!panel.headphone_cue(1));
    }

    #[test]
    fn a_beat_loop_is_published_in_beats_and_pads_by_slot() {
        let panel = Panel::default();
        let mut engine = Engine::new(48_000);
        let deck = engine.deck_mut(0).unwrap();
        deck.load(Audio::from_frames(48_000, vec![[0.0, 0.0]; 48_000 * 20]));
        // 120 BPM at 48 kHz is 24 000 frames a beat.
        deck.set_grid(Some(BeatGrid {
            bpm: 120.0,
            origin: 0.0,
        }));
        engine.apply(0, Command::BeatLoop(4.0));
        engine.apply(0, Command::SetCue(CueSlot::Hot(2)));
        engine.apply(0, Command::SetEq(EqBand::High, 0.0));
        engine.apply(0, Command::SetFilter(0.2));
        engine.apply(0, Command::SetCueMix(0.75));
        panel.publish(&engine);
        let beats = panel.loop_beats(0).expect("a loop in beats");
        assert!((beats - 4.0).abs() < 1e-9, "{beats}");
        assert!(panel.looping(0));
        assert!(panel.loaded(0));
        assert!(!panel.loaded(1));
        assert!(panel.hot_cue(0, 2));
        assert!(!panel.hot_cue(0, 1));
        assert!(!panel.hot_cue(1, 2));
        assert_eq!(panel.eq(0, EqBand::High), 0.0);
        assert_eq!(panel.eq(0, EqBand::Low), 1.0);
        assert!((panel.filter(0) - 0.2).abs() < 1e-6);
        assert!((panel.cue_mix() - 0.75).abs() < 1e-6);

        engine.apply(0, Command::ClearLoop);
        panel.publish(&engine);
        assert_eq!(panel.loop_beats(0), None);
        assert!(!panel.looping(0));
    }

    #[test]
    fn browse_and_load_count_up() {
        let panel = Panel::default();
        panel.browse(3);
        panel.browse(-1);
        panel.load(1);
        panel.load(1);
        panel.load(7);
        assert_eq!(panel.browsed(), 2);
        assert_eq!(panel.loads(), vec![0, 2]);
    }
}
