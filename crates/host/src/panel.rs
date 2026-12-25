//! What the controller and the screen read back, and what a controller tells
//! the screen.
//!
//! The callback publishes one [`Snapshot`] after each buffer. The rest does
//! not reach the engine: where the tempo faders point, the pad modes, the
//! browse knob, its press, and the load buttons. The last three count up here,
//! and the screen moves its list, switches what the knob steps through, or
//! loads its row when a count moves.

use std::sync::atomic::{AtomicI64, AtomicU64, AtomicU8, Ordering};

use dj_engine::{Engine, EqBand, SyncMode};

use crate::latest::Latest;
use crate::snapshot::{DeckShot, Snapshot, DECKS};

pub struct Panel {
    shot: Latest<Snapshot>,
    /// Where the hardware tempo fader points, NaN until it has moved.
    tempo_fader: [AtomicU64; DECKS],
    /// Half the travel of the tempo faders. The map sets it and the screen
    /// changes it.
    tempo_range: AtomicU64,
    browse: AtomicI64,
    browse_presses: AtomicU64,
    loads: [AtomicU64; DECKS],
    /// The map's number for each deck's pad mode. [`NO_MODE`] until known.
    pad_mode: [AtomicU8; DECKS],
}

const NO_MODE: u8 = u8::MAX;

fn float(value: f64) -> AtomicU64 {
    AtomicU64::new(value.to_bits())
}

fn read(cell: &AtomicU64) -> f64 {
    f64::from_bits(cell.load(Ordering::Relaxed))
}

impl Panel {
    /// `engine` is the one that will publish here.
    pub fn new(engine: &Engine) -> Self {
        Self {
            shot: Latest::new(Snapshot::before(engine)),
            tempo_fader: std::array::from_fn(|_| float(f64::NAN)),
            tempo_range: float(0.08),
            browse: AtomicI64::new(0),
            browse_presses: AtomicU64::new(0),
            loads: std::array::from_fn(|_| AtomicU64::new(0)),
            pad_mode: std::array::from_fn(|_| AtomicU8::new(NO_MODE)),
        }
    }

    /// Called on the callback after the buffer is rendered.
    pub fn publish(&self, shot: Snapshot) {
        self.shot.publish(shot);
    }

    /// Look at the newest snapshot. Everything `look` sees is from one buffer.
    /// It must not ask this panel for more.
    pub fn look<R>(&self, look: impl FnOnce(&Snapshot) -> R) -> R {
        self.shot.read(look)
    }

    /// One value of one deck, or `missing` for a deck that is not there.
    fn deck<R>(&self, deck: u8, missing: R, look: impl FnOnce(&DeckShot) -> R) -> R {
        self.look(|shot| shot.deck(deck.into()).map(look)).unwrap_or(missing)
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
        self.deck(deck, false, |deck| deck.playing)
    }

    fn loaded(&self, deck: u8) -> bool {
        self.deck(deck, false, |deck| deck.sample_rate.is_some())
    }

    fn tempo(&self, deck: u8) -> f64 {
        self.deck(deck, 1.0, |deck| deck.tempo)
    }

    fn tempo_moves(&self, deck: u8) -> u64 {
        self.deck(deck, 0, |deck| deck.tempo_moves)
    }

    fn tempo_range(&self) -> Option<f64> {
        Some(self.range())
    }

    fn gain(&self, deck: u8) -> f64 {
        self.deck(deck, 1.0, |deck| deck.gain)
    }

    fn level(&self, deck: u8) -> f64 {
        self.deck(deck, 0.0, |deck| deck.level)
    }

    fn trim(&self, deck: u8) -> f64 {
        self.deck(deck, 1.0, |deck| deck.trim)
    }

    fn headphone_cue(&self, deck: u8) -> bool {
        self.deck(deck, false, |deck| deck.headphone_cue)
    }

    fn armed(&self, deck: u8) -> bool {
        self.deck(deck, false, |deck| deck.armed)
    }

    fn crossfader(&self) -> f64 {
        self.look(|shot| shot.crossfader)
    }

    fn eq(&self, deck: u8, band: EqBand) -> f64 {
        let band = match band {
            EqBand::Low => 0,
            EqBand::Mid => 1,
            EqBand::High => 2,
        };
        self.deck(deck, 1.0, |deck| deck.eq[band])
    }

    fn filter(&self, deck: u8) -> f64 {
        self.deck(deck, 0.5, |deck| deck.filter)
    }

    fn master_cue(&self) -> bool {
        self.look(|shot| shot.master_cue)
    }

    fn cue_mix(&self) -> f64 {
        self.look(|shot| shot.cue_mix)
    }

    fn fx(&self) -> bool {
        self.look(|shot| shot.fx.on)
    }

    fn fx_depth(&self) -> f64 {
        self.look(|shot| shot.fx.depth)
    }

    fn looping(&self, deck: u8) -> bool {
        self.deck(deck, false, |deck| deck.loop_region.is_some())
    }

    fn loop_beats(&self, deck: u8) -> Option<f64> {
        self.deck(deck, None, DeckShot::loop_beats)
    }

    fn at_main_cue(&self, deck: u8) -> bool {
        self.deck(deck, false, |deck| deck.at_main_cue)
    }

    fn sync(&self) -> SyncMode {
        self.look(|shot| shot.sync)
    }

    fn pad_mode(&self, deck: u8) -> Option<u8> {
        let mode = self.pad_mode.get(deck as usize)?.load(Ordering::Relaxed);
        (mode != NO_MODE).then_some(mode)
    }

    fn hot_cue(&self, deck: u8, slot: u8) -> bool {
        self.deck(deck, false, |deck| {
            deck.cues.hot.get(slot as usize).is_some_and(Option::is_some)
        })
    }
}

#[cfg(test)]
mod tests {
    use dj_controllers::State;
    use dj_engine::{Audio, BeatGrid, Command, CueSlot, FxTarget};
    use dj_protocol::FxState;

    use super::*;

    #[test]
    fn a_headphone_cue_is_published_for_the_mapping() {
        let panel = Panel::new(&Engine::new(48_000));
        let mut engine = Engine::new(48_000);
        engine.apply(1, Command::SetHeadphoneCue(true));
        panel.publish(Snapshot::of(&engine));
        assert!(panel.headphone_cue(1));
        assert!(!panel.headphone_cue(0));
        engine.apply(1, Command::SetHeadphoneCue(false));
        panel.publish(Snapshot::of(&engine));
        assert!(!panel.headphone_cue(1));
    }

    #[test]
    fn the_effect_is_published() {
        let panel = Panel::new(&Engine::new(48_000));
        let mut engine = Engine::new(48_000);
        panel.publish(Snapshot::of(&engine));
        assert!(!panel.fx());
        for command in [
            Command::SetFx(true),
            Command::SetFxDepth(0.25),
            Command::StepFxBeats(-1),
            Command::SetFxTarget(FxTarget::Deck(1)),
        ] {
            engine.apply(0, command);
        }
        panel.publish(Snapshot::of(&engine));
        assert!(panel.fx());
        assert_eq!(
            panel.look(|shot| shot.fx),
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
        let panel = Panel::new(&Engine::new(48_000));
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
        panel.publish(Snapshot::of(&engine));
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
        panel.publish(Snapshot::of(&engine));
        assert!(panel.armed(0));
        assert!(!panel.armed(1));
        assert_eq!(panel.loop_beats(0), None);
        assert!(!panel.looping(0));
    }

    #[test]
    fn a_loaded_paused_deck_blinks_play_and_holds_cue() {
        let map = dj_controllers::Map::parse(include_str!("../../../mappings/ddj-flx4.toml"))
            .expect("flx4 map");
        let panel = Panel::new(&Engine::new(48_000));
        let mut engine = Engine::new(48_000);
        let deck = engine.deck_mut(0).unwrap();
        deck.load(Audio::from_frames(44_100, vec![[0.0, 0.0]; 44_100 * 20]));
        deck.restore_cue(CueSlot::Main, 43_510.0);
        deck.seek_frames(43_510.0);
        let mut out = vec![[0.0f32; 2]; 512];
        engine.process(&mut out);
        panel.publish(Snapshot::of(&engine));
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
        let panel = Panel::new(&Engine::new(48_000));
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
        let panel = Panel::new(&Engine::new(48_000));
        assert_eq!(panel.pad_mode(0), None);
        panel.set_pad_mode(0, 3);
        panel.set_pad_mode(9, 1);
        assert_eq!(panel.pad_mode(0), Some(3));
        assert_eq!(panel.pad_mode(1), None);
    }
}
