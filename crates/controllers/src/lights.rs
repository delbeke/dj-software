//! Lights are listeners of the same state the buttons write.
//!
//! A `[[light]]` row in the mapping names a note and what it shows. The host
//! asks a [`Board`] for the messages that changed since the last frame and
//! sends only those, so an idle controller gets no traffic.

use dj_protocol::SyncMode;

use crate::state::{same_beats, State};

/// What one light shows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Show {
    /// On while playing. Blinks while a loaded deck is paused.
    Play,
    /// On while paused on the main cue, or while CUE is held there. Blinks
    /// while a loaded deck is paused anywhere else, where a press stores a
    /// new cue. Off while playing. While the deck waits to start on the
    /// master's next cue it blinks against PLAY: one is lit while the other
    /// is dark.
    Cue,
    /// On while sync is on, and blinks while it is semi. Both decks show the
    /// same.
    Sync,
    HeadphoneCue,
    /// The master is in the headphones. The light's deck is ignored.
    MasterCue,
    /// The effect is on. The light's deck is ignored.
    Fx,
    /// The filter knobs are switched on. The light's deck is ignored.
    ColorFx,
    /// The level meter of the channel. Sent as a control change with the level
    /// as its value, not as a note.
    Level,
    /// The pad holds a hot cue. Slot from 0.
    HotCue(u8),
    /// A loop of this many beats is on.
    BeatLoop(f64),
    /// The deck's pads are in this mode, numbered as in [`crate::Map`].
    PadMode(u8),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Light {
    /// MIDI channel from 0.
    pub(crate) channel: u8,
    pub(crate) number: u8,
    /// Deck from 0.
    pub(crate) deck: u8,
    pub(crate) show: Show,
    /// Sent as a control change, not as a note.
    pub(crate) control: bool,
    /// The values for lit and for dark.
    pub(crate) on: u8,
    pub(crate) off: u8,
}

/// The level at the bottom of a meter. Full scale is the top.
const METER_FLOOR_DB: f64 = -30.0;

/// A meter value for a peak, a straight line in decibels.
fn meter(peak: f64, full: u8) -> u8 {
    let db = 20.0 * peak.max(1e-9).log10();
    ((1.0 - db / METER_FLOOR_DB).clamp(0.0, 1.0) * f64::from(full)).round() as u8
}

/// Fully lit, when the map does not say. The FLX4 lights a pad at any non-zero
/// value.
pub(crate) const ON: u8 = 127;

impl Light {
    /// The message for this light at `value`.
    pub fn message(&self, value: u8) -> [u8; 3] {
        let kind = if self.control { 0xB0 } else { 0x90 };
        [
            kind | (self.channel & 0x0F),
            self.number & 0x7F,
            value & 0x7F,
        ]
    }

    /// `blink` is the current half of the blink cycle: lit or dark.
    pub fn value(&self, state: &impl State, blink: bool) -> u8 {
        let deck = self.deck;
        let paused_with_track = state.loaded(deck) && !state.playing(deck);
        let lit = match self.show {
            Show::Level => return meter(state.level(deck), self.on),
            Show::Play if state.playing(deck) => true,
            Show::Play => paused_with_track && blink,
            Show::Cue if state.armed(deck) => !blink,
            Show::Cue if state.at_main_cue(deck) => true,
            Show::Cue => paused_with_track && blink,
            Show::Sync => match state.sync() {
                SyncMode::Off => false,
                SyncMode::Semi => blink,
                SyncMode::On => true,
            },
            Show::Fx => state.fx(),
            Show::ColorFx => state.color_fx_on(),
            Show::HeadphoneCue => state.headphone_cue(deck),
            Show::MasterCue => state.master_cue(),
            Show::HotCue(slot) => state.hot_cue(deck, slot),
            Show::BeatLoop(beats) => state
                .loop_beats(deck)
                .is_some_and(|length| same_beats(length, beats)),
            Show::PadMode(mode) => state.pad_mode(deck) == Some(mode),
        };
        if lit {
            self.on
        } else {
            self.off
        }
    }
}

/// The last value sent to each light.
#[derive(Debug, Default)]
pub struct Board {
    sent: Vec<Option<u8>>,
}

impl Board {
    pub fn new() -> Self {
        Self::default()
    }

    /// The messages for every light whose value changed. The first frame,
    /// and the first after [`Board::forget`], sends every light.
    pub fn frame(&mut self, lights: &[Light], state: &impl State, blink: bool) -> Vec<[u8; 3]> {
        self.sent.resize(lights.len(), None);
        let mut messages = Vec::new();
        for (light, sent) in lights.iter().zip(self.sent.iter_mut()) {
            let value = light.value(state, blink);
            if *sent != Some(value) {
                *sent = Some(value);
                messages.push(light.message(value));
            }
        }
        messages
    }

    /// Send everything again on the next frame, for a controller that was
    /// unplugged or restarted.
    pub fn forget(&mut self) {
        self.sent.clear();
    }

    /// Every light off, for a clean exit.
    pub fn dark(lights: &[Light]) -> Vec<[u8; 3]> {
        lights.iter().map(|light| light.message(0)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Map;

    #[derive(Default)]
    struct Deck {
        playing: bool,
        loaded: bool,
        at_cue: bool,
        pad: Option<u8>,
        loop_beats: Option<f64>,
        mode: Option<u8>,
    }

    impl State for Deck {
        /// On from the start in the engine. Off here, so nothing is lit at rest.
        fn color_fx_on(&self) -> bool {
            false
        }
        fn playing(&self, deck: u8) -> bool {
            deck == 0 && self.playing
        }
        fn loaded(&self, deck: u8) -> bool {
            deck == 0 && self.loaded
        }
        fn at_main_cue(&self, deck: u8) -> bool {
            deck == 0 && self.at_cue
        }
        fn hot_cue(&self, deck: u8, slot: u8) -> bool {
            deck == 0 && self.pad == Some(slot)
        }
        fn pad_mode(&self, deck: u8) -> Option<u8> {
            if deck == 0 {
                self.mode
            } else {
                None
            }
        }
        fn loop_beats(&self, deck: u8) -> Option<f64> {
            if deck == 0 {
                self.loop_beats
            } else {
                None
            }
        }
    }

    #[test]
    fn a_light_sends_the_values_and_the_message_its_row_names() {
        let map = Map::parse(
            r#"
name = "T"
match = "T"
light = [
  { channel = 1, number = 5, deck = 1, show = "play", on = 21, off = 3 },
  { message = "cc", channel = 2, number = 6, deck = 1, show = "play" },
  { channel = 1, number = 7, deck = 1, show = "level", on = 10 },
]"#,
        )
        .unwrap();
        let mut board = Board::new();
        let mut deck = Deck::default();
        let dark = board.frame(map.lights(), &deck, true);
        assert_eq!(dark, [[0x90, 5, 3], [0xB1, 6, 0], [0xB0, 7, 0]]);
        deck.playing = true;
        assert_eq!(board.frame(map.lights(), &deck, true), [[0x90, 5, 21], [0xB1, 6, 127]]);
        assert_eq!(Board::dark(map.lights())[0], [0x90, 5, 0], "off at the end, not dim");
        assert_eq!(meter(1.0, 10), 10);
    }

    fn flx4() -> Map {
        Map::parse(include_str!("../../../mappings/ddj-flx4.toml")).expect("flx4 map")
    }

    fn lit(messages: &[[u8; 3]], status: u8, number: u8) -> Option<u8> {
        messages
            .iter()
            .rev()
            .find(|message| message[0] == status && message[1] == number)
            .map(|message| message[2])
    }

    #[test]
    fn the_first_frame_sends_every_light_and_an_idle_one_sends_none() {
        let map = flx4();
        let mut board = Board::new();
        let state = Deck::default();
        let first = board.frame(map.lights(), &state, true);
        assert_eq!(first.len(), map.lights().len());
        assert!(first.iter().all(|message| message[2] == 0));
        assert!(board.frame(map.lights(), &state, true).is_empty());
        board.forget();
        assert_eq!(
            board.frame(map.lights(), &state, false).len(),
            map.lights().len()
        );
    }

    #[test]
    fn play_and_cue_follow_the_deck_like_a_cdj() {
        let map = flx4();
        let mut board = Board::new();
        let mut state = Deck {
            loaded: true,
            ..Deck::default()
        };
        // Paused off the cue: both blink.
        let on = board.frame(map.lights(), &state, true);
        assert_eq!(lit(&on, 0x90, 11), Some(127));
        assert_eq!(lit(&on, 0x90, 12), Some(127));
        let off = board.frame(map.lights(), &state, false);
        assert_eq!(lit(&off, 0x90, 11), Some(0));
        assert_eq!(lit(&off, 0x90, 12), Some(0));
        // Paused on the cue: CUE holds, PLAY still blinks.
        state.at_cue = true;
        let on_cue = board.frame(map.lights(), &state, false);
        assert_eq!(lit(&on_cue, 0x90, 12), Some(127));
        assert!(board
            .frame(map.lights(), &state, true)
            .iter()
            .all(|m| m[1] != 12));
        // Playing: PLAY lit, CUE dark.
        state.at_cue = false;
        state.playing = true;
        board.forget();
        let playing = board.frame(map.lights(), &state, false);
        assert_eq!(lit(&playing, 0x90, 11), Some(127));
        assert_eq!(lit(&playing, 0x90, 12), Some(0));
        // The right deck has no track, so nothing on it lights.
        assert!(playing
            .iter()
            .filter(|message| message[0] == 0x91)
            .all(|message| message[2] == 0));
    }

    #[test]
    fn pads_light_for_a_set_cue_and_the_loop_length() {
        let map = flx4();
        let mut board = Board::new();
        let _ = board.frame(map.lights(), &Deck::default(), false);
        let state = Deck {
            pad: Some(2),
            loop_beats: Some(4.0),
            ..Deck::default()
        };
        let changed = board.frame(map.lights(), &state, false);
        // Pad 3, with and without shift.
        assert_eq!(lit(&changed, 0x97, 2), Some(127));
        assert_eq!(lit(&changed, 0x98, 2), Some(127));
        // The four-beat pad is the bottom-left BEAT LOOP pad, note 100.
        assert_eq!(lit(&changed, 0x97, 100), Some(127));
        assert_eq!(lit(&changed, 0x98, 100), Some(127));
        assert_eq!(changed.len(), 4, "only those changed: {changed:?}");
    }

    #[test]
    fn both_sync_lights_are_on_blink_on_semi_and_dark_when_off() {
        struct Synced(SyncMode);
        impl State for Synced {
            fn sync(&self) -> SyncMode {
                self.0
            }
        }
        let map = flx4();
        for (mode, lit_half, dark_half) in [
            (SyncMode::On, 127, 127),
            (SyncMode::Semi, 127, 0),
            (SyncMode::Off, 0, 0),
        ] {
            for (blink, want) in [(true, lit_half), (false, dark_half)] {
                let sent = Board::new().frame(map.lights(), &Synced(mode), blink);
                for status in [0x90, 0x91] {
                    assert_eq!(lit(&sent, status, 88), Some(want), "{mode:?} {blink}");
                }
            }
        }
    }

    #[test]
    fn only_the_mode_the_pads_are_in_is_lit() {
        let map = flx4();
        let mut board = Board::new();
        let mut state = Deck {
            mode: map.pad_mode("hot-cue"),
            ..Deck::default()
        };
        let first = board.frame(map.lights(), &state, false);
        assert_eq!(lit(&first, 0x90, 27), Some(127), "HOT CUE");
        assert_eq!(lit(&first, 0x90, 32), Some(0), "BEAT JUMP");
        assert_eq!(
            lit(&first, 0x91, 27),
            Some(0),
            "the right deck's mode is not known"
        );
        state.mode = map.pad_mode("beat-loop");
        let changed = board.frame(map.lights(), &state, false);
        assert_eq!(lit(&changed, 0x90, 27), Some(0));
        assert_eq!(lit(&changed, 0x90, 109), Some(127), "shift + BEAT JUMP");
        assert_eq!(changed.len(), 2, "{changed:?}");
    }

    #[test]
    fn the_meters_follow_the_level_in_decibels() {
        struct Loud(f64);
        impl State for Loud {
            fn level(&self, deck: u8) -> f64 {
                if deck == 1 {
                    self.0
                } else {
                    0.0
                }
            }
        }
        let map = flx4();
        let mut board = Board::new();
        for (peak, value) in [(0.0, 0), (1.0, 127), (0.177_828, 64), (3.0, 127)] {
            board.forget();
            let sent = board.frame(map.lights(), &Loud(peak), false);
            assert_eq!(lit(&sent, 0xB1, 2), Some(value), "{peak}");
            assert_eq!(lit(&sent, 0xB0, 2), Some(0));
        }
    }

    #[test]
    fn dark_turns_every_light_off() {
        let map = flx4();
        let dark = Board::dark(map.lights());
        assert_eq!(dark.len(), map.lights().len());
        assert!(dark.iter().all(|message| message[2] == 0));
    }
}
