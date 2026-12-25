//! What the controller reads back: the engine values a button toggles, a knob
//! takes over, and a light shows. The callback stores them after each buffer.
//! Every field is an atomic, so the store neither locks nor allocates.
//!
//! The browse knob, its press, and the load buttons do not reach the engine.
//! They count up here, and the screen moves its list, switches what the knob
//! steps through, or loads its row when a count moves.

use std::sync::atomic::{AtomicI64, AtomicU16, AtomicU64, AtomicU8, Ordering};

use dj_engine::{CueSlot, Engine, EqBand, FxTarget, SyncMode};
use dj_protocol::FxState;

const DECKS: usize = 2;

pub struct Panel {
    playing: AtomicU8,
    loaded: AtomicU8,
    headphone_cue: AtomicU8,
    looping: AtomicU8,
    at_cue: AtomicU8,
    /// Waits to start on the master's next cue.
    armed: AtomicU8,
    /// 0 is off, 1 semi, 2 on.
    sync: AtomicU8,
    /// One bit per pad, eight per deck.
    hot: AtomicU16,
    tempo: [AtomicU64; DECKS],
    tempo_moves: [AtomicU64; DECKS],
    /// Where the hardware tempo fader points, NaN until it has moved.
    tempo_fader: [AtomicU64; DECKS],
    /// Half the travel of the tempo faders. The map sets it and the screen
    /// changes it.
    tempo_range: AtomicU64,
    gain: [AtomicU64; DECKS],
    trim: [AtomicU64; DECKS],
    level: [AtomicU64; DECKS],
    auto_gain_on: AtomicU8,
    /// How far the limiter turned the main output down, as a gain.
    limiting: AtomicU64,
    eq: [[AtomicU64; 3]; DECKS],
    filter: [AtomicU64; DECKS],
    /// Loop length in beats, NaN with no loop or no grid.
    loop_beats: [AtomicU64; DECKS],
    crossfader: AtomicU64,
    crossfader_on: AtomicU8,
    master_cue: AtomicU8,
    cue_mix: AtomicU64,
    fx: AtomicU8,
    fx_depth: AtomicU64,
    fx_beats: AtomicU64,
    /// The deck the effect is on. [`ON_MASTER`] is the whole mix.
    fx_target: AtomicU8,
    browse: AtomicI64,
    browse_presses: AtomicU64,
    loads: [AtomicU64; DECKS],
    /// The map's number for each deck's pad mode. [`NO_MODE`] until known.
    pad_mode: [AtomicU8; DECKS],
}

const NO_MODE: u8 = u8::MAX;
const ON_MASTER: u8 = u8::MAX;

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
            armed: AtomicU8::new(0),
            sync: AtomicU8::new(0),
            hot: AtomicU16::new(0),
            tempo: std::array::from_fn(|_| float(1.0)),
            tempo_moves: std::array::from_fn(|_| AtomicU64::new(0)),
            tempo_fader: std::array::from_fn(|_| float(f64::NAN)),
            tempo_range: float(0.08),
            gain: std::array::from_fn(|_| float(1.0)),
            trim: std::array::from_fn(|_| float(1.0)),
            level: std::array::from_fn(|_| float(0.0)),
            auto_gain_on: AtomicU8::new(1),
            limiting: float(1.0),
            eq: std::array::from_fn(|_| std::array::from_fn(|_| float(1.0))),
            filter: std::array::from_fn(|_| float(0.5)),
            loop_beats: std::array::from_fn(|_| float(f64::NAN)),
            crossfader: float(0.5),
            crossfader_on: AtomicU8::new(1),
            master_cue: AtomicU8::new(0),
            cue_mix: float(0.0),
            fx: AtomicU8::new(0),
            fx_depth: float(0.5),
            fx_beats: float(1.0),
            fx_target: AtomicU8::new(ON_MASTER),
            browse: AtomicI64::new(0),
            browse_presses: AtomicU64::new(0),
            loads: std::array::from_fn(|_| AtomicU64::new(0)),
            pad_mode: std::array::from_fn(|_| AtomicU8::new(NO_MODE)),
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
        let mut armed = 0u8;
        let mut hot = 0u16;
        for index in 0..DECKS {
            let Some(deck) = engine.deck(index) else {
                continue;
            };
            let flag = 1u8 << index;
            if deck.is_playing() {
                playing |= flag;
            }
            // A file is on the deck from its first decoded chunk. Its length
            // can stay 0 until the decode finishes, which is seconds for a
            // file whose header does not state one.
            if deck.sample_rate().is_some() {
                loaded |= flag;
            }
            if engine.headphone_cue(index) {
                cued |= flag;
            }
            if engine.armed_deck() == Some(index) {
                armed |= flag;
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
            self.tempo_moves[index].store(deck.tempo_moves(), Ordering::Relaxed);
            self.gain[index].store(f64::from(engine.gain(index)).to_bits(), Ordering::Relaxed);
            self.trim[index].store(f64::from(engine.trim(index)).to_bits(), Ordering::Relaxed);
            let level = f64::from(engine.channel_level(index));
            self.level[index].store(level.to_bits(), Ordering::Relaxed);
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
        self.armed.store(armed, Ordering::Relaxed);
        let sync = match engine.sync_mode() {
            SyncMode::Off => 0,
            SyncMode::Semi => 1,
            SyncMode::On => 2,
        };
        self.sync.store(sync, Ordering::Relaxed);
        self.hot.store(hot, Ordering::Relaxed);
        self.crossfader
            .store(f64::from(engine.crossfader()).to_bits(), Ordering::Relaxed);
        self.crossfader_on
            .store(u8::from(engine.crossfader_on()), Ordering::Relaxed);
        self.auto_gain_on
            .store(u8::from(engine.auto_gain_on()), Ordering::Relaxed);
        self.limiting
            .store(f64::from(engine.limiting()).to_bits(), Ordering::Relaxed);
        self.master_cue
            .store(u8::from(engine.master_cue()), Ordering::Relaxed);
        self.cue_mix
            .store(f64::from(engine.cue_mix()).to_bits(), Ordering::Relaxed);
        self.fx.store(u8::from(engine.fx()), Ordering::Relaxed);
        self.fx_depth
            .store(f64::from(engine.fx_depth()).to_bits(), Ordering::Relaxed);
        self.fx_beats
            .store(engine.fx_beats().to_bits(), Ordering::Relaxed);
        let target = match engine.fx_target() {
            FxTarget::Deck(deck) => deck,
            FxTarget::Master => ON_MASTER,
        };
        self.fx_target.store(target, Ordering::Relaxed);
    }

    /// The browse knob turned. Clockwise is positive.
    pub fn browse(&self, clicks: i32) {
        self.browse.fetch_add(i64::from(clicks), Ordering::Relaxed);
    }

    /// The browse knob was pressed.
    pub fn browse_press(&self) {
        self.browse_presses.fetch_add(1, Ordering::Relaxed);
    }

    /// A load button was pressed.
    pub fn load(&self, deck: u8) {
        if let Some(count) = self.loads.get(deck as usize) {
            count.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// The controller's pads on `deck` are now in `mode`.
    pub fn set_pad_mode(&self, deck: u8, mode: u8) {
        if let Some(cell) = self.pad_mode.get(deck as usize) {
            cell.store(mode, Ordering::Relaxed);
        }
    }

    pub fn set_tempo_range(&self, range: f64) {
        self.tempo_range.store(range.to_bits(), Ordering::Relaxed);
    }

    pub fn range(&self) -> f64 {
        read(&self.tempo_range)
    }

    /// The hardware tempo fader of `deck` is at `throw`, `-1` slow to `1` fast.
    pub fn set_tempo_fader(&self, deck: u8, throw: f64) {
        if let Some(cell) = self.tempo_fader.get(deck as usize) {
            cell.store(throw.to_bits(), Ordering::Relaxed);
        }
    }

    pub fn tempo_fader(&self, deck: u8) -> Option<f64> {
        let throw = self.tempo_fader.get(deck as usize).map(read)?;
        throw.is_finite().then_some(throw)
    }

    pub fn crossfader_on(&self) -> bool {
        self.crossfader_on.load(Ordering::Relaxed) != 0
    }

    pub fn auto_gain_on(&self) -> bool {
        self.auto_gain_on.load(Ordering::Relaxed) != 0
    }

    /// How many dB the limiter takes off the main output. `0` is nothing.
    pub fn limit_db(&self) -> f64 {
        (-20.0 * read(&self.limiting).max(1e-6).log10()).max(0.0)
    }

    /// The effect, for the screen.
    pub fn fx_state(&self) -> FxState {
        let target = self.fx_target.load(Ordering::Relaxed);
        FxState {
            on: self.fx.load(Ordering::Relaxed) != 0,
            depth: read(&self.fx_depth),
            beats: read(&self.fx_beats),
            deck: (target != ON_MASTER).then_some(target),
        }
    }

    /// Every browse click since the host started.
    pub fn browsed(&self) -> i64 {
        self.browse.load(Ordering::Relaxed)
    }

    /// Browse knob presses since the host started.
    pub fn browse_presses(&self) -> u64 {
        self.browse_presses.load(Ordering::Relaxed)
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

    fn tempo_moves(&self, deck: u8) -> u64 {
        self.tempo_moves
            .get(deck as usize)
            .map_or(0, |count| count.load(Ordering::Relaxed))
    }

    fn tempo_range(&self) -> Option<f64> {
        Some(self.range())
    }

    fn gain(&self, deck: u8) -> f64 {
        self.gain.get(deck as usize).map(read).unwrap_or(1.0)
    }

    fn level(&self, deck: u8) -> f64 {
        self.level.get(deck as usize).map(read).unwrap_or(0.0)
    }

    fn trim(&self, deck: u8) -> f64 {
        self.trim.get(deck as usize).map(read).unwrap_or(1.0)
    }

    fn headphone_cue(&self, deck: u8) -> bool {
        bit(&self.headphone_cue, deck)
    }

    fn armed(&self, deck: u8) -> bool {
        bit(&self.armed, deck)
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

    fn master_cue(&self) -> bool {
        self.master_cue.load(Ordering::Relaxed) != 0
    }

    fn cue_mix(&self) -> f64 {
        read(&self.cue_mix)
    }

    fn fx(&self) -> bool {
        self.fx.load(Ordering::Relaxed) != 0
    }

    fn fx_depth(&self) -> f64 {
        read(&self.fx_depth)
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

    fn sync(&self) -> SyncMode {
        match self.sync.load(Ordering::Relaxed) {
            0 => SyncMode::Off,
            1 => SyncMode::Semi,
            _ => SyncMode::On,
        }
    }

    fn pad_mode(&self, deck: u8) -> Option<u8> {
        let mode = self.pad_mode.get(deck as usize)?.load(Ordering::Relaxed);
        (mode != NO_MODE).then_some(mode)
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
    fn the_effect_is_published() {
        let panel = Panel::default();
        let mut engine = Engine::new(48_000);
        panel.publish(&engine);
        assert_eq!(panel.fx_state(), Panel::default().fx_state());
        for command in [
            Command::SetFx(true),
            Command::SetFxDepth(0.25),
            Command::StepFxBeats(-1),
            Command::SetFxTarget(FxTarget::Deck(1)),
        ] {
            engine.apply(0, command);
        }
        panel.publish(&engine);
        assert!(panel.fx());
        assert_eq!(
            panel.fx_state(),
            FxState {
                on: true,
                depth: 0.25,
                beats: 0.75,
                deck: Some(1)
            }
        );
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
        engine.apply(0, Command::ToggleCue(CueSlot::Hot(2)));
        engine.apply(0, Command::SetEq(EqBand::High, 0.0));
        engine.apply(0, Command::SetFilter(0.2));
        engine.apply(0, Command::SetCueMix(0.75));
        assert!(!panel.master_cue());
        engine.apply(0, Command::SetMasterCue(true));
        panel.publish(&engine);
        assert!(panel.master_cue());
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

        assert!(!panel.armed(0));
        engine.apply(0, Command::ArmStartOnNextCue);
        engine.apply(0, Command::ClearLoop);
        panel.publish(&engine);
        assert!(panel.armed(0));
        assert!(!panel.armed(1));
        assert_eq!(panel.loop_beats(0), None);
        assert!(!panel.looping(0));
    }

    #[test]
    fn a_loaded_paused_deck_blinks_play_and_holds_cue() {
        let map = dj_controllers::Map::parse(include_str!("../../../mappings/ddj-flx4.toml"))
            .expect("flx4 map");
        let panel = Panel::default();
        let mut engine = Engine::new(48_000);
        let deck = engine.deck_mut(0).unwrap();
        deck.load(Audio::from_frames(44_100, vec![[0.0, 0.0]; 44_100 * 20]));
        deck.restore_cue(CueSlot::Main, 43_510.0);
        deck.seek_frames(43_510.0);
        let mut out = vec![[0.0f32; 2]; 512];
        engine.process(&mut out);
        panel.publish(&engine);
        assert!(panel.loaded(0));
        assert!(panel.at_main_cue(0), "the loaded deck waits on its cue");
        let mut board = dj_controllers::Board::new();
        let lit = |messages: &[[u8; 3]], number: u8| {
            messages
                .iter()
                .find(|message| message[0] == 0x90 && message[1] == number)
                .map(|message| message[2])
        };
        let on = board.frame(map.lights(), &panel, true);
        assert_eq!(lit(&on, 11), Some(127), "PLAY blinks on");
        assert_eq!(lit(&on, 12), Some(127), "CUE is lit on the cue");
        let off = board.frame(map.lights(), &panel, false);
        assert_eq!(lit(&off, 11), Some(0), "PLAY blinks off");
        assert_eq!(lit(&off, 12), None, "CUE stays lit");
    }

    #[test]
    fn browse_and_load_count_up() {
        let panel = Panel::default();
        panel.browse(3);
        panel.browse(-1);
        panel.browse_press();
        panel.load(1);
        panel.load(1);
        panel.load(7);
        assert_eq!(panel.browsed(), 2);
        assert_eq!(panel.browse_presses(), 1);
        assert_eq!(panel.loads(), vec![0, 2]);
    }

    #[test]
    fn a_pad_mode_is_unknown_until_set() {
        let panel = Panel::default();
        assert_eq!(panel.pad_mode(0), None);
        panel.set_pad_mode(0, 3);
        panel.set_pad_mode(9, 1);
        assert_eq!(panel.pad_mode(0), Some(3));
        assert_eq!(panel.pad_mode(1), None);
    }
}
