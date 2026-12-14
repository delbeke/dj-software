//! A mapping file is data. Adding a controller does not add engine code.
//!
//! Channels and decks in the file are numbered from 1, the way they are
//! printed on the hardware. The messages that come out use deck 0 for the
//! first deck.

use std::str::FromStr;

use dj_engine::{Command, CueSlot};
use serde::Deserialize;

use crate::midi::{centered_ticks, relative_ticks, MidiMessage};
use crate::takeover::Takeover;

/// Scratch rate for one jog tick when a mapping does not set `scale`.
///
/// A touched platter uses this rate. A free wheel on a playing deck bends by
/// a quarter of it. 0.02 left both too small to hear: one step was a 2%
/// scratch and a 0.5% pitch bend, and each fades in a twentieth of a second.
/// At 0.16 a few steps reach recorded speed, and the ring is a pitch change
/// you can hear.
const DEFAULT_JOG_SCALE: f64 = 0.16;

/// What a MIDI message asked for, already turned into an engine command.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Output {
    Deck { deck: u8, command: Command },
    Crossfader(f32),
}

#[derive(Debug, Clone)]
pub struct Map {
    pub name: String,
    /// Case-insensitive substring of the MIDI port name.
    pub port: String,
    binds: Vec<Bind>,
}

#[derive(Debug, Clone)]
struct Bind {
    message: MessageKind,
    channel: u8,
    number: u8,
    deck: u8,
    action: Action,
    edge: Edge,
    invert: bool,
    /// Half-width of the tempo fader. `0.08` is ±8% around 1.0.
    range: f64,
    /// Scratch rate for one jog tick. A free wheel on a playing deck bends by
    /// a quarter of this. Omitted in the file means [`DEFAULT_JOG_SCALE`].
    scale: f64,
    /// Extra factor while this deck's shift button is held. `1` leaves the
    /// wheel on the fading scratch or nudge. Above 1, that wheel seeks in
    /// silence: each tick moves this many times further. Lifting the platter
    /// lets a playing deck play on and leaves a paused deck paused.
    fast: f64,
    /// The controller sends this number only while its own shift is held.
    /// A touch starts the silent seek and a turn seeks at `scale * fast`.
    search: bool,
    /// Note jog: each press is this many ticks. Relative CC ignores it.
    sign: i32,
    ticks: TickMode,
    /// Low byte of a 14-bit fader. The high byte is `number`.
    fine: Option<u8>,
    /// Hot-cue index, 0..7.
    slot: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TickMode {
    /// 1..63 forward, 65..127 backward.
    Offset,
    /// Distance from 64. 65 is one step forward.
    Center,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MessageKind {
    Note,
    Control,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Edge {
    Press,
    Release,
    Change,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    Play,
    Cue,
    Sync,
    SyncOff,
    LoopIn,
    LoopOut,
    LoopExit,
    Tempo,
    Crossfader,
    Level,
    JogTouch,
    JogTicks,
    Shift,
    HotCue,
    /// Shift and a pad: set an empty pad, clear a set one.
    HotCueEdit,
    HeadphoneCue,
}

#[derive(Debug, Deserialize)]
struct FileMap {
    name: String,
    #[serde(rename = "match")]
    port: String,
    #[serde(default)]
    input: Vec<FileBind>,
}

#[derive(Debug, Deserialize)]
struct FileBind {
    message: String,
    channel: u8,
    number: u8,
    #[serde(default)]
    deck: Option<u8>,
    action: String,
    #[serde(default)]
    edge: Option<String>,
    #[serde(default)]
    invert: bool,
    #[serde(default)]
    range: Option<f64>,
    #[serde(default)]
    scale: Option<f64>,
    /// Multiplier for `scale` while shift is held. Omitted means `1`.
    #[serde(default)]
    fast: Option<f64>,
    /// The shifted copy of a platter touch or turn, for controllers that
    /// shift in hardware.
    #[serde(default)]
    search: bool,
    #[serde(default)]
    sign: Option<i32>,
    /// `offset` or `center`. Jog wheels that step away from 64 use `center`.
    #[serde(default)]
    ticks: Option<String>,
    /// Controller number of the low byte, when the fader sends two messages.
    #[serde(default)]
    fine: Option<u8>,
    /// Hot-cue pad, numbered from 1.
    #[serde(default)]
    slot: Option<u8>,
}

impl Map {
    pub fn parse(text: &str) -> Result<Self, String> {
        let file: FileMap = toml::from_str(text).map_err(|err| err.to_string())?;
        let mut binds = Vec::with_capacity(file.input.len());
        for bind in file.input {
            binds.push(bind.into_bind()?);
        }
        if file.name.is_empty() || file.port.is_empty() {
            return Err("a mapping needs a name and a match string".into());
        }
        Ok(Self {
            name: file.name,
            port: file.port,
            binds,
        })
    }

    pub fn matches_port(&self, port_name: &str) -> bool {
        port_name.to_lowercase().contains(&self.port.to_lowercase())
    }
}

impl FromStr for Map {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::parse(text)
    }
}

impl FileBind {
    fn into_bind(self) -> Result<Bind, String> {
        let message = match self.message.as_str() {
            "note" => MessageKind::Note,
            "cc" => MessageKind::Control,
            other => return Err(format!("unknown message \"{other}\"")),
        };
        if !(1..=16).contains(&self.channel) {
            return Err(format!("MIDI channel {} is not 1..=16", self.channel));
        }
        let action = Action::parse(&self.action)?;
        let needs_deck = !matches!(action, Action::Crossfader);
        let deck = match self.deck {
            Some(deck) if deck >= 1 => deck - 1,
            Some(deck) => return Err(format!("deck {deck} is not numbered from 1")),
            None if needs_deck => return Err(format!("{} needs a deck", self.action)),
            None => 0,
        };
        let edge = match self.edge.as_deref() {
            None if matches!(action, Action::JogTouch | Action::Shift) => Edge::Change,
            None => Edge::Press,
            Some("press") => Edge::Press,
            Some("release") => Edge::Release,
            Some("change") => Edge::Change,
            Some(other) => return Err(format!("unknown edge \"{other}\"")),
        };
        let ticks = match self.ticks.as_deref() {
            None | Some("offset") => TickMode::Offset,
            Some("center") => TickMode::Center,
            Some(other) => return Err(format!("unknown ticks \"{other}\"")),
        };
        if self.fine.is_some_and(|fine| fine > 127) {
            return Err("fine controller number must be 0..=127".into());
        }
        if self.search && !matches!(action, Action::JogTouch | Action::JogTicks) {
            return Err(format!(
                "search only applies to jog-touch and jog-ticks, not {}",
                self.action
            ));
        }
        let slot = match (&action, self.slot) {
            (Action::HotCue | Action::HotCueEdit, Some(slot)) if (1..=8).contains(&slot) => {
                slot - 1
            }
            (Action::HotCue | Action::HotCueEdit, _) => {
                return Err(format!("{} needs a slot from 1 to 8", self.action))
            }
            _ => 0,
        };
        Ok(Bind {
            message,
            channel: self.channel - 1,
            number: self.number,
            deck,
            action,
            edge,
            invert: self.invert,
            range: self.range.unwrap_or(0.08),
            scale: self.scale.unwrap_or(DEFAULT_JOG_SCALE),
            fast: self.fast.unwrap_or(1.0),
            search: self.search,
            sign: self.sign.unwrap_or(1),
            ticks,
            fine: self.fine,
            slot,
        })
    }
}

impl Action {
    fn parse(text: &str) -> Result<Self, String> {
        Ok(match text {
            "play" => Self::Play,
            "cue" => Self::Cue,
            "sync" => Self::Sync,
            "sync-off" => Self::SyncOff,
            "loop-in" => Self::LoopIn,
            "loop-out" => Self::LoopOut,
            "loop-exit" => Self::LoopExit,
            "tempo" => Self::Tempo,
            "crossfader" => Self::Crossfader,
            "level" => Self::Level,
            "jog-touch" => Self::JogTouch,
            "jog-ticks" => Self::JogTicks,
            "shift" => Self::Shift,
            "hot-cue" => Self::HotCue,
            "hot-cue-edit" => Self::HotCueEdit,
            "headphone-cue" => Self::HeadphoneCue,
            other => return Err(format!("unknown action \"{other}\"")),
        })
    }
}

struct Now<'a, P, T, G, C> {
    playing: &'a P,
    tempo: &'a T,
    gain: &'a G,
    headphone_cue: &'a C,
    crossfader: f64,
}

/// Mapping state that lives across messages: which platters are held, which
/// shift buttons are down, and which faders have caught the engine.
#[derive(Debug)]
pub struct Session {
    map: Map,
    touch: Vec<bool>,
    shift: Vec<bool>,
    /// Silent seek, from shift plus the platter until the platter is released.
    search: Vec<bool>,
    takeover: Vec<Takeover>,
    /// Last high and low bytes of each 14-bit fader.
    high: Vec<u8>,
    low: Vec<u8>,
}

impl Session {
    pub fn new(map: Map) -> Self {
        let count = map.binds.len();
        let takeover = vec![Takeover::default(); count];
        Self {
            map,
            touch: vec![false; 4],
            shift: vec![false; 4],
            search: vec![false; 4],
            takeover,
            high: vec![64; count],
            low: vec![0; count],
        }
    }

    pub fn map(&self) -> &Map {
        &self.map
    }

    /// `playing`, `headphone_cue`, and `tempo` describe the engine right now.
    /// `tempo` is the fader (1.0 is the recorded speed), not the scratch rate.
    /// `headphone_cue` is whether that deck is already in the channel-cue sum.
    pub fn handle(
        &mut self,
        message: MidiMessage,
        playing: impl Fn(u8) -> bool,
        tempo: impl Fn(u8) -> f64,
        gain: impl Fn(u8) -> f64,
        headphone_cue: impl Fn(u8) -> bool,
        crossfader: f64,
    ) -> Vec<Output> {
        let mut outputs = Vec::new();
        for index in 0..self.map.binds.len() {
            if !self.matches(index, message) {
                continue;
            }
            let bind = self.map.binds[index].clone();
            let now = Now {
                playing: &playing,
                tempo: &tempo,
                gain: &gain,
                headphone_cue: &headphone_cue,
                crossfader,
            };
            if let Some(output) = self.fire(index, &bind, message, &now) {
                outputs.push(output);
            }
        }
        outputs
    }

    fn matches(&self, index: usize, message: MidiMessage) -> bool {
        let bind = &self.map.binds[index];
        let number = message.number();
        let number_ok = bind.number == number || bind.fine == Some(number);
        if bind.channel != message.channel() || !number_ok {
            return false;
        }
        matches!(
            (bind.message, message),
            (MessageKind::Note, MidiMessage::Note { .. })
                | (MessageKind::Control, MidiMessage::Control { .. })
        )
    }

    fn fire(
        &mut self,
        index: usize,
        bind: &Bind,
        message: MidiMessage,
        now: &Now<impl Fn(u8) -> bool, impl Fn(u8) -> f64, impl Fn(u8) -> f64, impl Fn(u8) -> bool>,
    ) -> Option<Output> {
        let pressed = match message {
            MidiMessage::Note { velocity, .. } => velocity > 0,
            MidiMessage::Control { .. } => true,
        };
        let edge_ok = match bind.edge {
            Edge::Press => pressed,
            Edge::Release => !pressed,
            Edge::Change => true,
        };
        if !edge_ok && !matches!(bind.action, Action::JogTouch | Action::Shift | Action::Cue) {
            return None;
        }

        let deck = bind.deck;
        let command = match bind.action {
            Action::Play if (now.playing)(deck) => Command::Pause,
            Action::Play => Command::Play,
            Action::HeadphoneCue => Command::SetHeadphoneCue(!(now.headphone_cue)(deck)),
            // The deck decides what a press means: it knows whether the
            // playhead sits on the main cue. The release ends a preview hold.
            Action::Cue if pressed => Command::CuePress,
            Action::Cue => Command::CueRelease,
            // A pad only jumps, playing or paused. An empty pad does nothing.
            Action::HotCue => Command::JumpCue(CueSlot::Hot(bind.slot)),
            Action::HotCueEdit => Command::ToggleCue(CueSlot::Hot(bind.slot)),
            Action::Sync => Command::Sync,
            Action::SyncOff => Command::SyncOff,
            Action::LoopIn => Command::LoopIn,
            Action::LoopOut => Command::LoopOut,
            Action::LoopExit => Command::ClearLoop,
            Action::JogTouch => {
                // A hardware shift gives one platter two touch notes. Holding
                // shift mid-touch presses the shifted note without releasing
                // the plain one, and the shifted release can arrive after the
                // platter is already free. The last note decides, and a
                // release of a free platter does nothing.
                self.touch_mut(deck);
                let was_touched = self.touched(deck);
                self.touch[deck as usize] = pressed;
                let command = if pressed && (bind.search || self.shifted(deck)) {
                    self.set_search(deck, true);
                    Command::Search
                } else if pressed && was_touched && self.searching(deck) {
                    return None;
                } else if pressed {
                    Command::Scratch(0.0)
                } else if was_touched {
                    self.set_search(deck, false);
                    Command::ScratchRelease
                } else {
                    return None;
                };
                return Some(Output::Deck { deck, command });
            }
            Action::Shift => {
                self.flag_mut(deck, true);
                self.shift[deck as usize] = pressed;
                if pressed && self.touched(deck) {
                    self.set_search(deck, true);
                    return Some(Output::Deck {
                        deck,
                        command: Command::Search,
                    });
                }
                return None;
            }
            Action::JogTicks => {
                let ticks = match message {
                    MidiMessage::Control { value, .. } => match bind.ticks {
                        TickMode::Offset => relative_ticks(value),
                        TickMode::Center => centered_ticks(value),
                    },
                    MidiMessage::Note { .. } if pressed => bind.sign,
                    _ => 0,
                };
                if ticks == 0 {
                    return None;
                }
                let mut rate = ticks as f64 * bind.scale;
                // Shift plus the platter top seeks in silence. The seek lasts
                // until the finger lifts, even if shift is released first.
                // Touch scratches. A free wheel while playing is a nudge, a
                // quarter of the scratch rate for the same movement. A free
                // wheel while paused scrubs at the wheel speed and fades, so
                // the platter is not left held when the wheel stops. A seek
                // needs the finger down: the engine stays silent until the
                // release.
                let seek = bind.search
                    || (bind.fast > 1.0 && (self.shifted(deck) || self.searching(deck)));
                let command = if seek && self.touched(deck) {
                    rate *= bind.fast;
                    self.set_search(deck, true);
                    Command::Scan(rate)
                } else if self.touched(deck) {
                    Command::Scratch(rate)
                } else if (now.playing)(deck) {
                    Command::Jog(rate * 0.25)
                } else {
                    Command::Jog(rate)
                };
                return Some(Output::Deck { deck, command });
            }
            Action::Tempo => {
                let MidiMessage::Control { number, value, .. } = message else {
                    return None;
                };
                let hardware = self.fader_position(index, bind, number, value)?;
                let engine = tempo_throw((now.tempo)(deck), bind.range, bind.invert);
                if !self.takeover[index].accept(hardware, engine) {
                    return None;
                }
                return Some(Output::Deck {
                    deck,
                    command: Command::SetTempo(tempo_from_throw(hardware, bind.range, bind.invert)),
                });
            }
            Action::Level => {
                let MidiMessage::Control { number, value, .. } = message else {
                    return None;
                };
                let mut hardware = self.fader_position(index, bind, number, value)?;
                if bind.invert {
                    hardware = 1.0 - hardware;
                }
                if !self.takeover[index].accept(hardware, (now.gain)(deck).clamp(0.0, 1.0)) {
                    return None;
                }
                return Some(Output::Deck {
                    deck,
                    command: Command::SetGain(hardware as f32),
                });
            }
            Action::Crossfader => {
                let MidiMessage::Control { number, value, .. } = message else {
                    return None;
                };
                let mut hardware = self.fader_position(index, bind, number, value)?;
                if bind.invert {
                    hardware = 1.0 - hardware;
                }
                if !self.takeover[index].accept(hardware, now.crossfader.clamp(0.0, 1.0)) {
                    return None;
                }
                return Some(Output::Crossfader(hardware as f32));
            }
        };
        Some(Output::Deck { deck, command })
    }

    /// A plain fader is `value / 127`. A 14-bit fader waits for its low byte,
    /// then uses both. The high byte alone changes nothing.
    fn fader_position(&mut self, index: usize, bind: &Bind, number: u8, value: u8) -> Option<f64> {
        if bind.fine.is_none() {
            return Some(f64::from(value) / 127.0);
        }
        if number == bind.number {
            self.high[index] = value;
            return None;
        }
        self.low[index] = value;
        let wide = (u16::from(self.high[index]) << 7) | u16::from(self.low[index]);
        Some(f64::from(wide) / 16383.0)
    }

    fn touched(&self, deck: u8) -> bool {
        self.touch.get(deck as usize).copied().unwrap_or(false)
    }

    fn touch_mut(&mut self, deck: u8) {
        self.flag_mut(deck, false);
    }

    fn shifted(&self, deck: u8) -> bool {
        self.shift.get(deck as usize).copied().unwrap_or(false)
    }

    fn searching(&self, deck: u8) -> bool {
        self.search.get(deck as usize).copied().unwrap_or(false)
    }

    fn set_search(&mut self, deck: u8, on: bool) {
        if deck as usize >= self.search.len() {
            self.search.resize(deck as usize + 1, false);
        }
        self.search[deck as usize] = on;
    }

    fn flag_mut(&mut self, deck: u8, shift: bool) {
        let flags = if shift { &mut self.shift } else { &mut self.touch };
        if deck as usize >= flags.len() {
            flags.resize(deck as usize + 1, false);
        }
    }
}

fn tempo_from_throw(hardware: f64, range: f64, invert: bool) -> f64 {
    let throw = if invert { 1.0 - hardware } else { hardware };
    1.0 + (throw - 0.5) * 2.0 * range
}

fn tempo_throw(tempo: f64, range: f64, invert: bool) -> f64 {
    if range <= 0.0 {
        return 0.5;
    }
    let throw = ((tempo - 1.0) / (2.0 * range) + 0.5).clamp(0.0, 1.0);
    if invert {
        1.0 - throw
    } else {
        throw
    }
}

#[cfg(test)]
mod tests {
    use dj_engine::{Audio, Deck};

    use super::*;

    const MAP: &str = r#"
name = "Test deck"
match = "TEST"

[[input]]
message = "note"
channel = 1
number = 11
deck = 1
action = "play"

[[input]]
message = "note"
channel = 1
number = 12
deck = 1
action = "cue"

[[input]]
message = "cc"
channel = 1
number = 1
deck = 1
action = "tempo"
invert = true
range = 0.08

[[input]]
message = "cc"
channel = 1
number = 8
action = "crossfader"

[[input]]
message = "note"
channel = 1
number = 20
deck = 2
action = "jog-touch"

[[input]]
message = "cc"
channel = 1
number = 21
deck = 2
action = "jog-ticks"
scale = 0.02
"#;

    fn session() -> Session {
        Session::new(Map::parse(MAP).unwrap())
    }

    #[test]
    fn play_toggles_and_cue_goes_to_the_deck() {
        let mut session = session();
        let outputs = session.handle(
            MidiMessage::Note {
                channel: 0,
                note: 11,
                velocity: 127,
            },
            |_| false,
            |_| 1.0,
            |_| 1.0,
            |_| false,
            0.5,
        );
        assert_eq!(
            outputs,
            vec![Output::Deck {
                deck: 0,
                command: Command::Play
            }]
        );
        let outputs = session.handle(
            MidiMessage::Note {
                channel: 0,
                note: 12,
                velocity: 127,
            },
            |_| false,
            |_| 1.0,
            |_| 1.0,
            |_| false,
            0.5,
        );
        assert_eq!(
            outputs,
            vec![Output::Deck {
                deck: 0,
                command: Command::CuePress
            }]
        );
    }

    #[test]
    fn pioneer_tempo_up_is_slower_and_waits_for_takeover() {
        let mut session = session();
        let quiet = session.handle(
            MidiMessage::Control {
                channel: 0,
                number: 1,
                value: 127,
            },
            |_| false,
            |_| 1.0,
            |_| 1.0,
            |_| false,
            0.5,
        );
        assert!(quiet.is_empty(), "a fader parked at the end must not jump");

        let caught = session.handle(
            MidiMessage::Control {
                channel: 0,
                number: 1,
                value: 64,
            },
            |_| false,
            |_| 1.0,
            |_| 1.0,
            |_| false,
            0.5,
        );
        let Output::Deck {
            command: Command::SetTempo(tempo),
            ..
        } = caught[0]
        else {
            panic!("expected a tempo, got {caught:?}");
        };
        // Invert: hardware centre stays 1.0. Hardware 0 is the fast end.
        assert!((tempo - 1.0).abs() < 0.02, "{tempo}");
    }

    #[test]
    fn a_tempo_fader_waits_for_its_low_byte() {
        let mut session = Session::new(
            Map::parse(
                r#"
name = "Tempo"
match = "TEST"

[[input]]
message = "cc"
channel = 1
number = 0
deck = 1
action = "tempo"
fine = 32
range = 0.08
"#,
            )
            .unwrap(),
        );
        let high = session.handle(
            MidiMessage::Control {
                channel: 0,
                number: 0,
                value: 127,
            },
            |_| false,
            |_| 1.0,
            |_| 1.0,
            |_| false,
            0.5,
        );
        assert!(high.is_empty());
        // Catch the fader at the centre before the far end, or soft takeover drops it.
        let _ = session.handle(
            MidiMessage::Control {
                channel: 0,
                number: 0,
                value: 64,
            },
            |_| false,
            |_| 1.0,
            |_| 1.0,
            |_| false,
            0.5,
        );
        let _ = session.handle(
            MidiMessage::Control {
                channel: 0,
                number: 32,
                value: 0,
            },
            |_| false,
            |_| 1.0,
            |_| 1.0,
            |_| false,
            0.5,
        );
        let _ = session.handle(
            MidiMessage::Control {
                channel: 0,
                number: 0,
                value: 127,
            },
            |_| false,
            |_| 1.0,
            |_| 1.0,
            |_| false,
            0.5,
        );
        let full = session.handle(
            MidiMessage::Control {
                channel: 0,
                number: 32,
                value: 127,
            },
            |_| false,
            |_| 1.0,
            |_| 1.0,
            |_| false,
            0.5,
        );
        let Output::Deck {
            command: Command::SetTempo(tempo),
            ..
        } = full[0]
        else {
            panic!("expected a tempo, got {full:?}");
        };
        assert!((tempo - 1.08).abs() < 0.001, "{tempo}");
    }

    #[test]
    fn a_touched_platter_scratches_and_a_free_wheel_nudges() {
        let mut session = session();
        let down = session.handle(
            MidiMessage::Note {
                channel: 0,
                note: 20,
                velocity: 127,
            },
            |_| true,
            |_| 1.0,
            |_| 1.0,
            |_| false,
            0.5,
        );
        assert_eq!(
            down,
            vec![Output::Deck {
                deck: 1,
                command: Command::Scratch(0.0)
            }]
        );
        let scratch = session.handle(
            MidiMessage::Control {
                channel: 0,
                number: 21,
                value: 1,
            },
            |_| true,
            |_| 1.0,
            |_| 1.0,
            |_| false,
            0.5,
        );
        assert_eq!(
            scratch,
            vec![Output::Deck {
                deck: 1,
                command: Command::Scratch(0.02)
            }]
        );
        let _ = session.handle(
            MidiMessage::Note {
                channel: 0,
                note: 20,
                velocity: 0,
            },
            |_| true,
            |_| 1.0,
            |_| 1.0,
            |_| false,
            0.5,
        );
        let nudge = session.handle(
            MidiMessage::Control {
                channel: 0,
                number: 21,
                value: 127,
            },
            |_| true,
            |_| 1.0,
            |_| 1.0,
            |_| false,
            0.5,
        );
        assert_eq!(
            nudge,
            vec![Output::Deck {
                deck: 1,
                command: Command::Jog(-0.02 * 0.25)
            }]
        );
    }

    #[test]
    fn a_free_wheel_while_paused_scrubs_without_holding_the_platter() {
        let mut session = session();
        let scrub = session.handle(
            MidiMessage::Control {
                channel: 0,
                number: 21,
                value: 1,
            },
            |_| false,
            |_| 1.0,
            |_| 1.0,
            |_| false,
            0.5,
        );
        assert_eq!(
            scrub,
            vec![Output::Deck {
                deck: 1,
                command: Command::Jog(0.02)
            }]
        );
    }

    #[test]
    fn the_shipped_flx4_file_parses_and_matches_the_port() {
        let text = include_str!("../../../mappings/ddj-flx4.toml");
        let map = Map::parse(text).expect("flx4 map");
        assert!(map.matches_port("DDJ-FLX4"));
        assert!(!map.matches_port("Speakers"));
    }

    #[test]
    fn flx4_headphone_cue_press_toggles_and_release_does_not() {
        let text = include_str!("../../../mappings/ddj-flx4.toml");
        let mut session = Session::new(Map::parse(text).unwrap());
        let on = session.handle(
            MidiMessage::Note {
                channel: 0,
                note: 84,
                velocity: 127,
            },
            |_| false,
            |_| 1.0,
            |_| 1.0,
            |_| false,
            0.5,
        );
        assert_eq!(
            on,
            vec![Output::Deck {
                deck: 0,
                command: Command::SetHeadphoneCue(true)
            }]
        );
        let release = session.handle(
            MidiMessage::Note {
                channel: 0,
                note: 84,
                velocity: 0,
            },
            |_| false,
            |_| 1.0,
            |_| 1.0,
            |_| true,
            0.5,
        );
        assert!(release.is_empty());
        let off = session.handle(
            MidiMessage::Note {
                channel: 0,
                note: 84,
                velocity: 127,
            },
            |_| false,
            |_| 1.0,
            |_| 1.0,
            |deck| deck == 0,
            0.5,
        );
        assert_eq!(
            off,
            vec![Output::Deck {
                deck: 0,
                command: Command::SetHeadphoneCue(false)
            }]
        );
        let right = session.handle(
            MidiMessage::Note {
                channel: 1,
                note: 84,
                velocity: 127,
            },
            |_| false,
            |_| 1.0,
            |_| 1.0,
            |deck| deck == 0,
            0.5,
        );
        assert_eq!(
            right,
            vec![Output::Deck {
                deck: 1,
                command: Command::SetHeadphoneCue(true)
            }]
        );
        let right_release = session.handle(
            MidiMessage::Note {
                channel: 1,
                note: 84,
                velocity: 0,
            },
            |_| false,
            |_| 1.0,
            |_| 1.0,
            |_| true,
            0.5,
        );
        assert!(right_release.is_empty());
    }

    /// What one clockwise step used to do. Scratch took the scale as a rate.
    /// A playing ring bent by a quarter of it.
    const OLD_JOG_SCALE: f64 = 0.02;

    #[test]
    fn one_flx4_tick_moves_further_than_the_old_scale() {
        let scratch = flx4_tick(0, 34, true, false);
        let bend = flx4_tick(0, 33, false, false);
        assert_eq!(scratch, flx4_tick(1, 34, true, false), "both platters");
        assert_eq!(bend, flx4_tick(1, 33, false, false), "both rings");
        assert!(
            matches!(scratch, Command::Scratch(rate) if rate > OLD_JOG_SCALE),
            "a platter tick should scratch harder, got {scratch:?}"
        );
        assert!(
            matches!(bend, Command::Jog(amount) if amount > OLD_JOG_SCALE * 0.25),
            "a ring tick should bend harder, got {bend:?}"
        );

        // One buffer, so the fade that follows a tick has not run yet.
        let frames = 4_800;
        let old_scratch = playhead(Some(Command::Scratch(OLD_JOG_SCALE)), false, frames);
        let new_scratch = playhead(Some(scratch), false, frames);
        assert!(
            new_scratch > old_scratch * 4.0,
            "one scratch tick moved {new_scratch} frames, the old scale moved {old_scratch}"
        );

        let coast = playhead(None, true, frames);
        let old_bend = playhead(Some(Command::Jog(OLD_JOG_SCALE * 0.25)), true, frames) - coast;
        let new_bend = playhead(Some(bend), true, frames) - coast;
        assert!(
            new_bend > old_bend * 4.0,
            "one ring tick bent {new_bend} frames, the old scale bent {old_bend}"
        );
    }

    #[test]
    fn shift_makes_the_platter_top_ten_times_faster_and_leaves_the_ring() {
        let plain = flx4_tick(0, 34, true, false);
        let fast = flx4_tick(0, 34, true, true);
        let Command::Scratch(plain_rate) = plain else {
            panic!("platter top should scratch, got {plain:?}");
        };
        let Command::Scan(fast_rate) = fast else {
            panic!("shifted platter top should seek, got {fast:?}");
        };
        assert!(
            (fast_rate - plain_rate * 10.0).abs() < 1e-9,
            "shift should be ten times {plain_rate}, got {fast_rate}"
        );
        assert_eq!(
            flx4_tick(0, 33, false, false),
            flx4_tick(0, 33, false, true),
            "the outer ring ignores shift"
        );
        assert_eq!(
            flx4_tick(1, 34, true, true),
            flx4_tick(0, 34, true, true),
            "both platter tops"
        );

        let mut session = Session::new(
            Map::parse(include_str!("../../../mappings/ddj-flx4.toml")).expect("flx4 map"),
        );
        session.handle(
            MidiMessage::Note {
                channel: 0,
                note: 54,
                velocity: 127,
            },
            |_| true,
            |_| 1.0,
            |_| 1.0,
            |_| false,
            0.5,
        );
        session.handle(
            MidiMessage::Note {
                channel: 1,
                note: 63,
                velocity: 127,
            },
            |_| true,
            |_| 1.0,
            |_| 1.0,
            |_| false,
            0.5,
        );
        let other = session.handle(
            MidiMessage::Control {
                channel: 0,
                number: 34,
                value: 65,
            },
            |_| true,
            |_| 1.0,
            |_| 1.0,
            |_| false,
            0.5,
        );
        assert_eq!(
            other,
            vec![Output::Deck {
                deck: 0,
                command: plain
            }],
            "the other deck's shift does not speed this platter"
        );

        let mut seeking = Session::new(
            Map::parse(include_str!("../../../mappings/ddj-flx4.toml")).expect("flx4 map"),
        );
        let mut hold = |message| {
            seeking.handle(message, |_| false, |_| 1.0, |_| 1.0, |_| false, 0.5)
        };
        hold(MidiMessage::Note {
            channel: 0,
            note: 54,
            velocity: 127,
        });
        assert_eq!(
            hold(MidiMessage::Note {
                channel: 0,
                note: 63,
                velocity: 127,
            }),
            vec![Output::Deck {
                deck: 0,
                command: Command::Search
            }],
            "shift while the platter is held starts the silent seek"
        );
        hold(MidiMessage::Note {
            channel: 0,
            note: 63,
            velocity: 0,
        });
        assert_eq!(
            hold(MidiMessage::Control {
                channel: 0,
                number: 34,
                value: 65,
            }),
            vec![Output::Deck {
                deck: 0,
                command: fast
            }],
            "the seek continues after shift is released"
        );
        assert_eq!(
            hold(MidiMessage::Note {
                channel: 0,
                note: 54,
                velocity: 0,
            }),
            vec![Output::Deck {
                deck: 0,
                command: Command::ScratchRelease
            }]
        );
    }

    /// Sequences recorded from the FLX4 with `dj-host listen`. Shift is note
    /// 63, the touch is note 54 or, while shift is held, note 103. The platter
    /// top turns on CC 34 or, while shift is held, CC 41.
    #[test]
    fn flx4_hardware_shift_seeks_and_always_lets_go() {
        fn note(channel: u8, note: u8, velocity: u8) -> MidiMessage {
            MidiMessage::Note {
                channel,
                note,
                velocity,
            }
        }
        fn turn(channel: u8, number: u8, value: u8) -> MidiMessage {
            MidiMessage::Control {
                channel,
                number,
                value,
            }
        }
        fn replay(messages: &[MidiMessage]) -> Vec<Command> {
            let mut session = Session::new(
                Map::parse(include_str!("../../../mappings/ddj-flx4.toml")).expect("flx4 map"),
            );
            let mut commands = Vec::new();
            for message in messages {
                for output in session.handle(*message, |_| true, |_| 1.0, |_| 1.0, |_| false, 0.5) {
                    let Output::Deck { deck, command } = output else {
                        panic!("a platter only drives its deck, got {output:?}");
                    };
                    assert_eq!(deck, message.channel());
                    commands.push(command);
                }
            }
            commands
        }
        let seek = Command::Scan(0.16 * 10.0);

        for channel in [0, 1] {
            assert_eq!(
                replay(&[
                    note(channel, 63, 127),
                    note(channel, 103, 127),
                    turn(channel, 41, 65),
                    note(channel, 103, 0),
                    note(channel, 63, 0),
                ]),
                vec![Command::Search, seek, Command::ScratchRelease],
                "shift, then touch and turn"
            );
        }

        assert_eq!(
            replay(&[
                note(0, 54, 127),
                turn(0, 34, 65),
                note(0, 63, 127),
                note(0, 103, 127),
                turn(0, 41, 65),
                note(0, 63, 0),
                turn(0, 34, 65),
                note(0, 54, 0),
                note(0, 103, 0),
                note(0, 54, 127),
                turn(0, 34, 65),
            ]),
            vec![
                Command::Scratch(0.0),
                Command::Scratch(0.16),
                Command::Search,
                Command::Search,
                seek,
                seek,
                Command::ScratchRelease,
                Command::Scratch(0.0),
                Command::Scratch(0.16),
            ],
            "touch, then shift; the late 103 release does not drop the next touch"
        );

        assert_eq!(
            replay(&[
                note(0, 63, 127),
                note(0, 103, 127),
                turn(0, 41, 65),
                note(0, 63, 0),
                note(0, 54, 127),
                turn(0, 34, 65),
                note(0, 54, 0),
                note(0, 54, 127),
                turn(0, 34, 65),
            ]),
            vec![
                Command::Search,
                seek,
                seek,
                Command::ScratchRelease,
                Command::Scratch(0.0),
                Command::Scratch(0.16),
            ],
            "shift released mid-seek hands the touch to 54 without a 103 release"
        );
    }

    #[test]
    fn the_flx4_cue_sends_its_press_and_its_release_whatever_the_deck_is_doing() {
        let mut session = Session::new(
            Map::parse(include_str!("../../../mappings/ddj-flx4.toml")).expect("flx4 map"),
        );
        let mut cue = |velocity: u8, playing: bool| {
            session.handle(
                MidiMessage::Note {
                    channel: 0,
                    note: 12,
                    velocity,
                },
                move |_| playing,
                |_| 1.0,
                |_| 1.0,
                |_| false,
                0.5,
            )
        };
        let deck = |command| vec![Output::Deck { deck: 0, command }];
        assert_eq!(cue(127, true), deck(Command::CuePress));
        assert_eq!(cue(0, true), deck(Command::CueRelease));
        assert_eq!(cue(127, false), deck(Command::CuePress));
        assert_eq!(cue(0, false), deck(Command::CueRelease));
    }

    #[test]
    fn a_flx4_pad_jumps_and_shift_with_the_pad_sets_or_clears() {
        let mut session = Session::new(
            Map::parse(include_str!("../../../mappings/ddj-flx4.toml")).expect("flx4 map"),
        );
        let mut pad = |channel: u8, note: u8, velocity: u8, playing: bool| {
            session.handle(
                MidiMessage::Note {
                    channel,
                    note,
                    velocity,
                },
                move |_| playing,
                |_| 1.0,
                |_| 1.0,
                |_| false,
                0.5,
            )
        };
        let on = |deck, command| vec![Output::Deck { deck, command }];
        // Channels count from 0 here: 7 and 9 are the plain pads, 8 and 10 shifted.
        assert_eq!(pad(7, 0, 127, true), on(0, Command::JumpCue(CueSlot::Hot(0))));
        assert_eq!(pad(7, 0, 127, false), on(0, Command::JumpCue(CueSlot::Hot(0))));
        assert_eq!(pad(9, 7, 127, false), on(1, Command::JumpCue(CueSlot::Hot(7))));
        assert_eq!(pad(8, 0, 127, true), on(0, Command::ToggleCue(CueSlot::Hot(0))));
        assert_eq!(pad(10, 7, 127, false), on(1, Command::ToggleCue(CueSlot::Hot(7))));
        assert!(pad(7, 0, 0, true).is_empty(), "a pad release does nothing");
        assert!(pad(8, 0, 0, true).is_empty(), "a shifted release does nothing");
    }

    /// One clockwise step. Channel 0 is the left deck. Controller 34 is the
    /// platter top and 33 is the outer ring, the bindings already in the map.
    fn flx4_tick(channel: u8, number: u8, touched: bool, shift: bool) -> Command {
        let mut session = Session::new(
            Map::parse(include_str!("../../../mappings/ddj-flx4.toml")).expect("flx4 map"),
        );
        if shift {
            let held = session.handle(
                MidiMessage::Note {
                    channel,
                    note: 63,
                    velocity: 127,
                },
                |_| true,
                |_| 1.0,
                |_| 1.0,
                |_| false,
                0.5,
            );
            assert!(held.is_empty(), "shift is a modifier, got {held:?}");
        }
        if touched {
            let down = session.handle(
                MidiMessage::Note {
                    channel,
                    note: 54,
                    velocity: 127,
                },
                |_| true,
                |_| 1.0,
                |_| 1.0,
                |_| false,
                0.5,
            );
            let command = if shift {
                Command::Search
            } else {
                Command::Scratch(0.0)
            };
            assert_eq!(
                down,
                vec![Output::Deck {
                    deck: channel,
                    command
                }]
            );
        }
        let outputs = session.handle(
            MidiMessage::Control {
                channel,
                number,
                value: 65,
            },
            |_| true,
            |_| 1.0,
            |_| 1.0,
            |_| false,
            0.5,
        );
        match outputs.as_slice() {
            [Output::Deck { deck, command }] if *deck == channel => *command,
            other => panic!("one tick should be one command, got {other:?}"),
        }
    }

    fn playhead(command: Option<Command>, playing: bool, frames: u32) -> f64 {
        let mut deck = Deck::new();
        deck.load(Audio::from_frames(48_000, vec![[0.0, 0.0]; 16_000]));
        if playing {
            deck.apply(Command::Play);
        }
        if let Some(command) = command {
            deck.apply(command);
        }
        let mut out = vec![[0.0; 2]; frames as usize];
        deck.process(&mut out, 48_000);
        deck.position_frames()
    }
}
