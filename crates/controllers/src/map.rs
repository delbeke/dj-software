//! A mapping file is data. Adding a controller does not add engine code.
//!
//! Channels and decks in the file are numbered from 1, the way they are
//! printed on the hardware. The messages that come out use deck 0 for the
//! first deck.

use std::str::FromStr;

use dj_protocol::{Command, CueSlot, EqBand, FxTarget};

use crate::file::{LightRow, MapFile, Row};
use crate::knob::{eq_gain, eq_position, filter_position, trim_gain, trim_position};
use crate::learn::Kind;
use crate::lights::{Light, Show, ON};
use crate::midi::{centered_ticks, relative_ticks, MidiMessage};
use crate::state::{same_beats, State};
use crate::takeover::Takeover;

/// Strength of one jog tick when a mapping does not set `scale`.
///
/// A free wheel on a playing deck bends by a quarter of it, so one step is a
/// 4% pitch change that fades in a twentieth of a second. A silent seek moves
/// by `fast` times the distance this speed covers while it fades.
const DEFAULT_JOG_SCALE: f64 = 0.16;

/// Ticks in one turn of the wheel when a mapping does not set `steps`.
const DEFAULT_JOG_STEPS: f64 = 720.0;

/// Seconds of recording in one turn of a record at 33⅓ rpm.
const TURN_SECONDS: f64 = 1.8;

/// What a MIDI message asked for, already turned into an engine command.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Output {
    Deck {
        deck: u8,
        command: Command,
    },
    Crossfader(f32),
    /// Headphone cue mix, `0` channel cues to `1` master.
    CueMix(f32),
    /// The browse knob turned this many clicks. Positive is clockwise, which
    /// moves down the library list. The engine never sees it.
    Browse(i32),
    /// The browse knob was pressed. The screen decides what that means.
    BrowsePress,
    /// Open the list of effects for the filter knobs, or go to the next one while
    /// it is open. The host knows which.
    ColorFxList,
    /// Load the library's current row onto this deck, from 0.
    Load(u8),
    /// The controller switched this deck's pads to `mode`, numbered as in
    /// [`Map::pad_mode`]. The engine never sees it; the lights do.
    PadMode { deck: u8, mode: u8 },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Map {
    pub name: String,
    /// Case-insensitive substring of the MIDI port name.
    pub port: String,
    binds: Vec<Bind>,
    lights: Vec<Light>,
    /// Pad mode names, in the order the file first uses them. A mode's
    /// number is its place in this list.
    modes: Vec<String>,
    /// The mode the controller starts in, when the file says.
    start_mode: Option<u8>,
    /// Sent to the controller once it is connected. See [`Map::hello`].
    hello: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq)]
struct Bind {
    message: MessageKind,
    channel: u8,
    number: u8,
    deck: u8,
    action: Action,
    /// Only while shift is held on this deck.
    shift: bool,
    /// Another row, or this one, has the same control with shift.
    layered: bool,
    edge: Edge,
    invert: bool,
    /// Half-width of the tempo fader. `0.08` is ±8% around 1.0.
    range: f64,
    /// Strength of one jog tick, for the pitch bend and the silent seek.
    /// Omitted in the file means [`DEFAULT_JOG_SCALE`].
    scale: f64,
    /// Seconds of recording that pass under one jog tick, for a scratch and
    /// for a scrub on a paused deck.
    step: f64,
    /// Extra factor while this deck's shift button is held. `1` leaves the
    /// wheel on the scratch or nudge. Above 1, that wheel seeks in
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
    /// The low byte comes first, so the high byte completes a move.
    fine_first: bool,
    /// Hot-cue index, 0..7.
    slot: u8,
    /// Loop length or jump distance, in beats. A jump back is negative.
    beats: f64,
    band: EqBand,
    /// Pad mode number, for a pad-mode button.
    mode: u8,
}

impl Bind {
    /// Whether both rows are about the same control.
    fn shares(&self, other: &Self) -> bool {
        (self.message, self.channel, self.number) == (other.message, other.channel, other.number)
    }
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
    Bend,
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
    /// Make the deck the master.
    Master,
    /// Wait to start on the master's next cue, or stop waiting.
    StartOnNextCue,
    LoopIn,
    LoopOut,
    LoopExit,
    Tempo,
    Crossfader,
    Level,
    JogTouch,
    JogTicks,
    Shift,
    /// A pad: jump to its cue, or set one when it is empty.
    HotCue,
    /// Shift and a pad: clear it.
    HotCueClear,
    HeadphoneCue,
    /// The master in the headphones, on or off.
    MasterCue,
    Eq,
    Trim,
    Filter,
    CueMix,
    /// The filter knobs on or off.
    ColorFx,
    /// The list of effects for the filter knobs.
    ColorFxList,
    /// The effect's on/off button.
    Fx,
    FxDepth,
    /// Along the list of effect lengths: `sign` places.
    FxBeats,
    /// The effect channel switch has this deck. Held together with another
    /// deck's row, the effect is on the master.
    FxTarget,
    /// A latched loop of `beats`. The same pad again, while that loop is on,
    /// turns it off. Another length replaces it.
    BeatLoop,
    /// 4 BEAT/EXIT: a latched loop of `beats`, or off while any loop is on.
    BeatLoopExit,
    /// A loop of `beats` while held. The release returns to the slip playhead.
    LoopRoll,
    BeatJump,
    LoopHalve,
    LoopDouble,
    Browse,
    BrowsePress,
    Load,
    /// A pad-mode button. The controller changes what its pads send; this
    /// only remembers the mode so its button can be lit.
    PadMode,
}

impl Map {
    pub fn parse(text: &str) -> Result<Self, String> {
        Self::from_file(MapFile::parse(text)?)
    }

    /// Check a file and make it ready to run.
    pub fn from_file(file: MapFile) -> Result<Self, String> {
        let mut modes = Vec::new();
        let mut binds = Vec::with_capacity(file.input.len());
        for bind in file.input {
            binds.push(bind.into_bind(&mut modes)?);
        }
        // A control with a row for shift has to choose between its rows.
        for index in 0..binds.len() {
            binds[index].layered = binds.iter().any(|other| other.shift && binds[index].shares(other));
        }
        let mut lights = Vec::with_capacity(file.light.len());
        for light in file.light {
            lights.push(light.into_light(&mut modes)?);
        }
        let start_mode = match file.pad_mode.as_deref() {
            Some(name) => Some(
                modes
                    .iter()
                    .position(|known| known == name)
                    .ok_or_else(|| format!("pad_mode \"{name}\" has no pad-mode row"))?
                    as u8,
            ),
            None => None,
        };
        if file.name.is_empty() || file.port.is_empty() {
            return Err("a mapping needs a name and a match string".into());
        }
        if !file.hello.is_empty() && (file.hello[0] != 0xF0 || file.hello.last() != Some(&0xF7)) {
            return Err("hello is one system exclusive message, F0 to F7".into());
        }
        Ok(Self {
            hello: file.hello,
            name: file.name,
            port: file.port,
            binds,
            lights,
            modes,
            start_mode,
        })
    }

    pub fn lights(&self) -> &[Light] {
        &self.lights
    }

    /// The number the map gave pad mode `name`.
    pub fn pad_mode(&self, name: &str) -> Option<u8> {
        self.modes
            .iter()
            .position(|known| known == name)
            .map(|at| at as u8)
    }

    /// The name of pad mode `number`, which is another number in another map.
    pub fn pad_mode_name(&self, number: u8) -> Option<&str> {
        self.modes.get(usize::from(number)).map(String::as_str)
    }

    /// Half the travel of the tempo faders, from the first one in the file.
    pub fn tempo_range(&self) -> Option<f64> {
        self.binds
            .iter()
            .find(|bind| bind.action == Action::Tempo)
            .map(|bind| bind.range)
    }

    /// The pad mode the controller powers up in, when the file says.
    pub fn start_mode(&self) -> Option<u8> {
        self.start_mode
    }

    /// A message that asks the controller where its faders, knobs, and
    /// switches are. Empty when the file has none. The answer comes back as
    /// ordinary input, for [`Session::believe`].
    pub fn hello(&self) -> &[u8] {
        &self.hello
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

/// The number for pad mode `name`, adding it the first time it is used.
fn mode_number(modes: &mut Vec<String>, name: &str) -> Result<u8, String> {
    if let Some(at) = modes.iter().position(|known| known == name) {
        return Ok(at as u8);
    }
    if modes.len() >= u8::MAX as usize {
        return Err("too many pad modes".into());
    }
    modes.push(name.to_string());
    Ok((modes.len() - 1) as u8)
}

impl Row {
    fn into_bind(self, modes: &mut Vec<String>) -> Result<Bind, String> {
        let message = match self.message.as_str() {
            "note" => MessageKind::Note,
            "cc" => MessageKind::Control,
            "bend" => MessageKind::Bend,
            other => return Err(format!("unknown message \"{other}\"")),
        };
        if !(1..=16).contains(&self.channel) {
            return Err(format!("MIDI channel {} is not 1..=16", self.channel));
        }
        let action = Action::parse(&self.action)?;
        let number = match (message, self.number) {
            (MessageKind::Bend, None) => 0,
            (MessageKind::Bend, Some(_)) => return Err("bend has no number".into()),
            (_, Some(number)) if number <= 127 => number,
            (_, _) => return Err(format!("{} needs a number from 0 to 127", self.action)),
        };
        match (action.kind(), message) {
            (Kind::Fader, MessageKind::Note) => {
                return Err(format!("{} is a fader or a knob, so it needs cc or bend", self.action))
            }
            (Kind::Button | Kind::Switch | Kind::Wheel, MessageKind::Bend) => {
                return Err(format!("{} cannot be a bend", self.action))
            }
            _ => {}
        }
        if self.shift && matches!(action, Action::Shift | Action::JogTouch | Action::JogTicks) {
            return Err(format!("{} follows shift by itself, without a row for it", self.action));
        }
        if self.fine_first && self.fine.is_none() {
            return Err("fine_first needs fine".into());
        }
        if self.fine.is_some() && message != MessageKind::Control {
            return Err("fine only applies to cc".into());
        }
        let needs_deck = !matches!(
            action,
            Action::Crossfader
                | Action::MasterCue
                | Action::CueMix
                | Action::Browse
                | Action::BrowsePress
                | Action::ColorFx
                | Action::ColorFxList
                | Action::Fx
                | Action::FxDepth
                | Action::FxBeats
        );

        let deck = match self.deck {
            Some(deck) if deck >= 1 => deck - 1,
            Some(deck) => return Err(format!("deck {deck} is not numbered from 1")),
            None if needs_deck => return Err(format!("{} needs a deck", self.action)),
            None => 0,
        };
        let edge = match self.edge.as_deref() {
            None if matches!(action, Action::JogTouch | Action::Shift | Action::FxTarget) => {
                Edge::Change
            }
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
        let steps = self.steps.unwrap_or(DEFAULT_JOG_STEPS);
        if !(steps.is_finite() && steps > 0.0) {
            return Err("steps must be above 0".into());
        }
        let slot = match (&action, self.slot) {
            (Action::HotCue | Action::HotCueClear, Some(slot)) if (1..=8).contains(&slot) => {
                slot - 1
            }
            (Action::HotCue | Action::HotCueClear, _) => {
                return Err(format!("{} needs a slot from 1 to 8", self.action))
            }
            _ => 0,
        };
        let beats = match (&action, self.beats) {
            (Action::BeatJump, Some(beats)) if beats.is_finite() && beats != 0.0 => beats,
            (Action::BeatLoop | Action::BeatLoopExit | Action::LoopRoll, Some(beats))
                if beats.is_finite() && beats > 0.0 =>
            {
                beats
            }
            (Action::BeatJump, _) => {
                return Err(format!("{} needs beats, not 0", self.action));
            }
            (Action::BeatLoop | Action::BeatLoopExit | Action::LoopRoll, _) => {
                return Err(format!("{} needs beats above 0", self.action));
            }
            _ => 0.0,
        };
        let band = match (&action, self.band.as_deref()) {
            (Action::Eq, Some("low")) | (_, None) => EqBand::Low,
            (Action::Eq, Some("mid")) => EqBand::Mid,
            (Action::Eq, Some("high")) => EqBand::High,
            (Action::Eq, Some(other)) => return Err(format!("unknown band \"{other}\"")),
            (_, Some(_)) => return Err(format!("band only applies to eq, not {}", self.action)),
        };
        if matches!(action, Action::Eq) && self.band.is_none() {
            return Err("eq needs a band: low, mid, or high".into());
        }
        let mode = match (&action, self.mode.as_deref()) {
            (Action::PadMode, Some(name)) if !name.is_empty() => mode_number(modes, name)?,
            (Action::PadMode, _) => return Err("pad-mode needs a mode name".into()),
            (_, Some(_)) => {
                return Err(format!("mode only applies to pad-mode, not {}", self.action))
            }
            (_, None) => 0,
        };
        Ok(Bind {
            message,
            channel: self.channel - 1,
            number,
            deck,
            action,
            shift: self.shift,
            layered: false,
            edge,
            invert: self.invert,
            range: self.range.unwrap_or(0.08),
            scale: self.scale.unwrap_or(DEFAULT_JOG_SCALE),
            step: TURN_SECONDS / steps,
            fast: self.fast.unwrap_or(1.0),
            search: self.search,
            sign: self.sign.unwrap_or(1),
            ticks,
            fine: self.fine,
            fine_first: self.fine_first,
            slot,
            beats,
            band,
            mode,
        })
    }
}

impl LightRow {
    fn into_light(self, modes: &mut Vec<String>) -> Result<Light, String> {
        if !(1..=16).contains(&self.channel) {
            return Err(format!("MIDI channel {} is not 1..=16", self.channel));
        }
        let deck = match self.deck {
            Some(deck) if deck >= 1 => deck - 1,
            None if matches!(self.show.as_str(), "fx" | "color-fx" | "master-cue") => 0,
            _ => return Err("a light's deck is numbered from 1".into()),
        };
        let show = match self.show.as_str() {
            "play" => Show::Play,
            "cue" => Show::Cue,
            "sync" => Show::Sync,
            "headphone-cue" => Show::HeadphoneCue,
            "master-cue" => Show::MasterCue,
            "fx" => Show::Fx,
            "color-fx" => Show::ColorFx,
            "level" => Show::Level,
            "hot-cue" => match self.slot {
                Some(slot) if (1..=8).contains(&slot) => Show::HotCue(slot - 1),
                _ => return Err("a hot-cue light needs a slot from 1 to 8".into()),
            },
            "beat-loop" => match self.beats {
                Some(beats) if beats.is_finite() && beats > 0.0 => Show::BeatLoop(beats),
                _ => return Err("a beat-loop light needs beats above 0".into()),
            },
            "pad-mode" => match self.mode.as_deref() {
                Some(name) if !name.is_empty() => Show::PadMode(mode_number(modes, name)?),
                _ => return Err("a pad-mode light needs a mode name".into()),
            },
            other => return Err(format!("unknown light \"{other}\"")),
        };
        let control = match self.message.as_deref() {
            None => show == Show::Level,
            Some("note") => false,
            Some("cc") => true,
            Some(other) => return Err(format!("a light cannot be a \"{other}\"")),
        };
        let (on, off) = (self.on.unwrap_or(ON), self.off.unwrap_or(0));
        if self.number > 127 || on > 127 || off > 127 {
            return Err("the number and the values of a light go from 0 to 127".into());
        }
        Ok(Light {
            channel: self.channel - 1,
            number: self.number,
            deck,
            show,
            control,
            on,
            off,
        })
    }
}

/// What kind of control an action needs, by its name in a file.
pub(crate) fn kind_of(action: &str) -> Result<Kind, String> {
    Action::parse(action).map(Action::kind)
}

impl Action {
    fn kind(self) -> Kind {
        match self {
            Self::Tempo
            | Self::Crossfader
            | Self::Level
            | Self::Eq
            | Self::Trim
            | Self::Filter
            | Self::CueMix
            | Self::FxDepth => Kind::Fader,
            Self::JogTicks | Self::Browse => Kind::Wheel,
            Self::FxTarget => Kind::Switch,
            _ => Kind::Button,
        }
    }

    fn parse(text: &str) -> Result<Self, String> {
        Ok(match text {
            "play" => Self::Play,
            "cue" => Self::Cue,
            "sync" => Self::Sync,
            "master" => Self::Master,
            "start-on-next-cue" => Self::StartOnNextCue,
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
            "hot-cue-clear" => Self::HotCueClear,
            "headphone-cue" => Self::HeadphoneCue,
            "master-cue" => Self::MasterCue,
            "eq" => Self::Eq,
            "trim" => Self::Trim,
            "filter" => Self::Filter,
            "cue-mix" => Self::CueMix,
            "color-fx" => Self::ColorFx,
            "color-fx-list" => Self::ColorFxList,
            "fx" => Self::Fx,
            "fx-depth" => Self::FxDepth,
            "fx-beats" => Self::FxBeats,
            "fx-target" => Self::FxTarget,
            "beat-loop" => Self::BeatLoop,
            "beat-loop-exit" => Self::BeatLoopExit,
            "loop-roll" => Self::LoopRoll,
            "beat-jump" => Self::BeatJump,
            "loop-halve" => Self::LoopHalve,
            "loop-double" => Self::LoopDouble,
            "browse" => Self::Browse,
            "browse-press" => Self::BrowsePress,
            "load" => Self::Load,
            "pad-mode" => Self::PadMode,
            other => return Err(format!("unknown action \"{other}\"")),
        })
    }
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
    /// What each tempo fader was last compared under: the engine's count of
    /// tempo moves, and the range.
    tempo_seen: Vec<(u64, f64)>,
    /// Where each deck's tempo fader is. `-1` is the slow end, `1` the fast
    /// end. A fader is unknown until it moves or the controller reports it.
    tempo_fader: Vec<Option<f64>>,
    /// What arrives is the answer to [`Map::hello`].
    believing: bool,
    /// The decks the effect channel switch holds, one bit each.
    fx_decks: u32,
    /// Last high and low bytes of each 14-bit fader.
    high: Vec<u8>,
    low: Vec<u8>,
    /// Buttons whose press was taken, for a control change that repeats itself
    /// and for a row that has to get the release of its own press.
    down: Vec<bool>,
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
            tempo_seen: vec![(0, 0.0); count],
            tempo_fader: vec![None; 4],
            believing: false,
            fx_decks: 0,
            high: vec![64; count],
            low: vec![0; count],
            down: vec![false; count],
        }
    }

    pub fn map(&self) -> &Map {
        &self.map
    }

    /// Go on with another map for the same controller. What comes out lets go of
    /// everything a hand may still hold, because the new map may not know the
    /// release. A control that both maps read the same way stays caught, and a
    /// 14-bit fader keeps its high byte: the controller may send only the low
    /// one next.
    pub fn swap(&mut self, map: Map) -> Vec<Output> {
        let mut releases = Vec::new();
        for bind in &self.map.binds {
            let deck = bind.deck;
            let command = match bind.action {
                Action::JogTouch if self.touched(deck) => Command::ScratchRelease,
                // The deck ignores these two when nothing is held.
                Action::Cue => Command::CueRelease,
                Action::LoopRoll => Command::LoopRollRelease,
                _ => continue,
            };
            let release = Output::Deck { deck, command };
            if !releases.contains(&release) {
                releases.push(release);
            }
        }
        let old = std::mem::replace(self, Self::new(map));
        self.tempo_fader = old.tempo_fader;
        self.fx_decks = old.fx_decks;
        for (index, bind) in self.map.binds.iter().enumerate() {
            let same_control = |was: &Bind| {
                was.shares(bind) && (was.fine, was.fine_first) == (bind.fine, bind.fine_first)
            };
            let Some(from) = old.map.binds.iter().position(same_control) else {
                continue;
            };
            self.high[index] = old.high[from];
            self.low[index] = old.low[from];
            let same_use = |was: &Bind| {
                same_control(was)
                    && (was.action, was.deck, was.band, was.invert, was.shift)
                        == (bind.action, bind.deck, bind.band, bind.invert, bind.shift)
            };
            if let Some(from) = old.map.binds.iter().position(same_use) {
                self.takeover[index] = old.takeover[from];
                self.tempo_seen[index] = old.tempo_seen[from];
            }
        }
        releases
    }

    /// While this is on, the engine takes every fader and knob where it is,
    /// without waiting for it to be caught. It is for the answer to
    /// [`Map::hello`]. The tempo of a deck that plays is the exception: it may
    /// be synced to the other deck, so its fader still has to be caught.
    pub fn believe(&mut self, on: bool) {
        self.believing = on;
    }

    fn catches(&mut self, index: usize, hardware: f64, engine: f64) -> bool {
        if self.believing {
            self.takeover[index].take(hardware);
            return true;
        }
        self.takeover[index].accept(hardware, engine)
    }

    /// Where the tempo fader of `deck` points, caught or not. `-1` is the
    /// slow end and `1` the fast end. Nothing until it is known.
    pub fn tempo_fader(&self, deck: u8) -> Option<f64> {
        self.tempo_fader.get(deck as usize).copied().flatten()
    }

    /// `now` is the engine as last published: a toggle reads it, and a fader
    /// or knob waits until the hardware catches it.
    pub fn handle(&mut self, message: MidiMessage, now: &impl State) -> Vec<Output> {
        let mut outputs = Vec::new();
        for index in 0..self.map.binds.len() {
            if !self.matches(index, message) {
                continue;
            }
            let bind = self.map.binds[index].clone();
            if !self.admits(index, &bind, message) {
                continue;
            }
            if let Some(output) = self.fire(index, &bind, message, now) {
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
                | (MessageKind::Bend, MidiMessage::Bend { .. })
        )
    }

    /// Whether this row gets the message: the right one of a control with two
    /// rows, and a press or a release that is not a repeat.
    fn admits(&mut self, index: usize, bind: &Bind, message: MidiMessage) -> bool {
        let active = !bind.layered || self.in_layer(bind);
        let control = bind.message == MessageKind::Control;
        match bind.action.kind() {
            Kind::Wheel => active,
            Kind::Fader => {
                if !active {
                    // The knob moves for the other row. This one has to be
                    // caught again, and knows the bytes that went by.
                    self.fader_position(index, bind, message);
                    self.takeover[index] = Takeover::default();
                }
                active
            }
            Kind::Button | Kind::Switch if !bind.layered && !control => true,
            Kind::Button | Kind::Switch if pressed(bind, message) => {
                if !active || (control && self.down[index]) {
                    return false;
                }
                self.down[index] = true;
                true
            }
            // Shift can change while a button is held, so the release goes to
            // the row that had the press.
            Kind::Button | Kind::Switch => std::mem::take(&mut self.down[index]),
        }
    }

    /// The row with shift works while shift is held, and the plain one while no
    /// row with shift does.
    fn in_layer(&self, bind: &Bind) -> bool {
        if bind.shift {
            return self.shifted(bind.deck);
        }
        !self
            .map
            .binds
            .iter()
            .any(|other| other.shift && bind.shares(other) && self.shifted(other.deck))
    }

    fn fire(
        &mut self,
        index: usize,
        bind: &Bind,
        message: MidiMessage,
        now: &impl State,
    ) -> Option<Output> {
        let pressed = pressed(bind, message);
        let edge_ok = match bind.edge {
            Edge::Press => pressed,
            Edge::Release => !pressed,
            Edge::Change => true,
        };
        let both_edges = matches!(
            bind.action,
            Action::JogTouch | Action::Shift | Action::Cue | Action::LoopRoll
        );
        if !edge_ok && !both_edges {
            return None;
        }

        let deck = bind.deck;
        let command = match bind.action {
            Action::Play if now.playing(deck) => Command::Pause,
            Action::Play => Command::Play,
            Action::HeadphoneCue => Command::SetHeadphoneCue(!now.headphone_cue(deck)),
            Action::MasterCue => Command::SetMasterCue(!now.master_cue()),
            Action::BeatLoop
                if now
                    .loop_beats(deck)
                    .is_some_and(|length| same_beats(length, bind.beats)) =>
            {
                Command::ClearLoop
            }
            Action::BeatLoopExit if now.looping(deck) => Command::ClearLoop,
            Action::BeatLoop | Action::BeatLoopExit => Command::BeatLoop(bind.beats),
            // A pad lifted during a roll returns to the slip playhead, even
            // if the roll ended some other way first: the deck ignores a
            // release with no roll.
            Action::LoopRoll if pressed => Command::LoopRoll(bind.beats),
            Action::LoopRoll => Command::LoopRollRelease,
            Action::BeatJump => Command::BeatJump(bind.beats),
            Action::ColorFx => Command::SetColorFxOn(!now.color_fx_on()),
            Action::ColorFxList => return Some(Output::ColorFxList),
            Action::Fx => Command::SetFx(!now.fx()),
            Action::FxBeats => Command::StepFxBeats(bind.sign.clamp(-100, 100) as i8),
            Action::FxTarget => {
                let bit = 1u32.checked_shl(u32::from(deck)).unwrap_or(0);
                let before = self.fx_decks;
                self.fx_decks = if pressed { before | bit } else { before & !bit };
                // Between two positions the switch holds nothing for a moment.
                if self.fx_decks == before || self.fx_decks == 0 {
                    return None;
                }
                let target = if self.fx_decks.is_power_of_two() {
                    FxTarget::Deck(self.fx_decks.trailing_zeros() as u8)
                } else {
                    FxTarget::Master
                };
                return Some(Output::Deck {
                    deck: 0,
                    command: Command::SetFxTarget(target),
                });
            }
            Action::LoopHalve => Command::LoopHalve,
            Action::LoopDouble => Command::LoopDouble,
            Action::Load => return Some(Output::Load(deck)),
            Action::BrowsePress => return Some(Output::BrowsePress),
            Action::PadMode => {
                return Some(Output::PadMode {
                    deck,
                    mode: bind.mode,
                })
            }
            Action::Browse => {
                let MidiMessage::Control { value, .. } = message else {
                    return None;
                };
                let ticks = match bind.ticks {
                    TickMode::Offset => relative_ticks(value),
                    TickMode::Center => centered_ticks(value),
                } * bind.sign;
                return (ticks != 0).then_some(Output::Browse(ticks));
            }
            // The deck decides what a press means: it knows whether the
            // playhead sits on the main cue. The release ends a preview hold.
            Action::Cue if pressed => Command::CuePress,
            Action::Cue => Command::CueRelease,
            // A pad only jumps, playing or paused. An empty pad does nothing.
            Action::HotCue => Command::PressCue(CueSlot::Hot(bind.slot)),
            Action::HotCueClear => Command::ClearCue(CueSlot::Hot(bind.slot)),
            Action::Sync => Command::Sync,
            Action::Master => Command::SetMaster,
            Action::StartOnNextCue if now.armed(deck) => Command::ClearStartOnNextCue,
            Action::StartOnNextCue if now.loaded(deck) && !now.playing(deck) => {
                Command::ArmStartOnNextCue
            }
            Action::StartOnNextCue => return None,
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
                    MidiMessage::Control { value, .. } => {
                        bind.sign
                            * match bind.ticks {
                                TickMode::Offset => relative_ticks(value),
                                TickMode::Center => centered_ticks(value),
                            }
                    }
                    MidiMessage::Note { .. } if pressed => bind.sign,
                    _ => 0,
                };
                if ticks == 0 {
                    return None;
                }
                let rate = f64::from(ticks) * bind.scale;
                let turned = f64::from(ticks) * bind.step;
                // Shift plus the platter top seeks in silence. The seek lasts
                // until the finger lifts, even if shift is released first.
                // Touch scratches, and a free wheel while paused scrubs: both
                // move the record as far as the hand moved. A free wheel while
                // playing is a nudge, a quarter of the scale. A seek needs the finger down: the engine stays silent until the
                // release.
                let seek = bind.search
                    || (bind.fast > 1.0 && (self.shifted(deck) || self.searching(deck)));
                let command = if seek && self.touched(deck) {
                    self.set_search(deck, true);
                    Command::Scan(rate * bind.fast)
                } else if self.touched(deck) {
                    Command::Scratch(turned)
                } else if now.playing(deck) {
                    Command::Jog(rate * 0.25)
                } else {
                    Command::Scrub(turned)
                };
                return Some(Output::Deck { deck, command });
            }
            Action::Tempo => {
                let hardware = self.fader_position(index, bind, message)?;
                if let Some(place) = self.tempo_fader.get_mut(deck as usize) {
                    let throw = if bind.invert { 1.0 - hardware } else { hardware };
                    *place = Some(throw * 2.0 - 1.0);
                }
                let range = now.tempo_range().unwrap_or(bind.range);
                // Sync, a glide, or another range leaves the fader pointing
                // elsewhere. Without this its next step would pull the tempo.
                let seen = (now.tempo_moves(deck), range);
                if self.tempo_seen[index] != seen {
                    self.tempo_seen[index] = seen;
                    self.takeover[index].release();
                }
                let engine = tempo_throw(now.tempo(deck), range, bind.invert);
                let caught = if now.playing(deck) {
                    self.takeover[index].accept(hardware, engine)
                } else {
                    self.catches(index, hardware, engine)
                };
                if !caught {
                    return None;
                }
                return Some(Output::Deck {
                    deck,
                    command: Command::SetTempo(tempo_from_throw(hardware, range, bind.invert)),
                });
            }
            Action::Level => {
                let mut hardware = self.fader_position(index, bind, message)?;
                if bind.invert {
                    hardware = 1.0 - hardware;
                }
                if !self.catches(index, hardware, now.gain(deck).clamp(0.0, 1.0)) {
                    return None;
                }
                return Some(Output::Deck {
                    deck,
                    command: Command::SetGain(hardware as f32),
                });
            }
            Action::Crossfader => {
                let mut hardware = self.fader_position(index, bind, message)?;
                if bind.invert {
                    hardware = 1.0 - hardware;
                }
                if !self.catches(index, hardware, now.crossfader().clamp(0.0, 1.0)) {
                    return None;
                }
                return Some(Output::Crossfader(hardware as f32));
            }
            Action::Eq | Action::Trim | Action::Filter | Action::CueMix | Action::FxDepth => {
                let mut hardware = self.fader_position(index, bind, message)?;
                if bind.invert {
                    hardware = 1.0 - hardware;
                }
                let engine = match bind.action {
                    Action::Eq => eq_position(now.eq(deck, bind.band)),
                    Action::Trim => trim_position(now.trim(deck)),
                    Action::Filter => now.filter(deck),
                    // Nothing hears the knob while the effect is off, so
                    // there is nothing to catch.
                    Action::FxDepth if !now.fx() => hardware,
                    Action::FxDepth => now.fx_depth(),
                    _ => now.cue_mix(),
                };
                if !self.catches(index, hardware, engine.clamp(0.0, 1.0)) {
                    return None;
                }
                let command = match bind.action {
                    Action::Eq => Command::SetEq(bind.band, eq_gain(hardware) as f32),
                    Action::Trim => Command::SetTrim(trim_gain(hardware) as f32),
                    Action::Filter => Command::SetFilter(filter_position(hardware) as f32),
                    Action::FxDepth => Command::SetFxDepth(hardware as f32),
                    _ => return Some(Output::CueMix(hardware as f32)),
                };
                return Some(Output::Deck { deck, command });
            }
        };
        Some(Output::Deck { deck, command })
    }

    /// A plain fader is `value / 127`. A 14-bit fader waits for the byte that
    /// comes second, then uses both. The first one alone changes nothing.
    fn fader_position(&mut self, index: usize, bind: &Bind, message: MidiMessage) -> Option<f64> {
        let (number, value) = match message {
            MidiMessage::Control { number, value, .. } => (number, value),
            MidiMessage::Bend { value, .. } => return Some(f64::from(value) / 16383.0),
            MidiMessage::Note { .. } => return None,
        };
        if bind.fine.is_none() {
            return Some(f64::from(value) / 127.0);
        }
        let high = number == bind.number;
        if high {
            self.high[index] = value;
        } else {
            self.low[index] = value;
        }
        if high != bind.fine_first {
            return None;
        }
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

/// Whether a button goes down. A control change does at any value but 0, and
/// one that carries a position is always a press.
fn pressed(bind: &Bind, message: MidiMessage) -> bool {
    match message {
        MidiMessage::Note { velocity, .. } => velocity > 0,
        MidiMessage::Control { value, .. } => {
            value > 0 || !matches!(bind.action.kind(), Kind::Button | Kind::Switch)
        }
        MidiMessage::Bend { .. } => true,
    }
}

fn tempo_from_throw(hardware: f64, range: f64, invert: bool) -> f64 {
    let throw = if invert { 1.0 - hardware } else { hardware };
    // The middle of a 14-bit fader is 64 and 0, half a step off the centre.
    // Exactly 1 plays the file as it is, without key lock.
    if (throw - 0.5).abs() < 1.0 / 16383.0 {
        return 1.0;
    }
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

    use dj_engine::Audio;
    use super::*;
    use crate::solo::Deck;

    /// The engine as the old closures described it: playing, tempo, gain,
    /// headphone cue, and the crossfader.
    struct Fake<P, T, G, H> {
        playing: P,
        tempo: T,
        gain: G,
        headphone: H,
        crossfader: f64,
    }

    impl<P, T, G, H> State for Fake<P, T, G, H>
    where
        P: Fn(u8) -> bool,
        T: Fn(u8) -> f64,
        G: Fn(u8) -> f64,
        H: Fn(u8) -> bool,
    {
        fn playing(&self, deck: u8) -> bool {
            (self.playing)(deck)
        }
        fn tempo(&self, deck: u8) -> f64 {
            (self.tempo)(deck)
        }
        fn gain(&self, deck: u8) -> f64 {
            (self.gain)(deck)
        }
        fn headphone_cue(&self, deck: u8) -> bool {
            (self.headphone)(deck)
        }
        fn crossfader(&self) -> f64 {
            self.crossfader
        }
    }

    fn now<P, T, G, H>(
        playing: P,
        tempo: T,
        gain: G,
        headphone: H,
        crossfader: f64,
    ) -> Fake<P, T, G, H>
    where
        P: Fn(u8) -> bool,
        T: Fn(u8) -> f64,
        G: Fn(u8) -> f64,
        H: Fn(u8) -> bool,
    {
        Fake {
            playing,
            tempo,
            gain,
            headphone,
            crossfader,
        }
    }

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

    fn rows(text: &str) -> Session {
        Session::new(Map::parse(&format!("name = \"T\"\nmatch = \"T\"\n{text}")).unwrap())
    }

    fn wrong(row: &str) -> String {
        Map::parse(&format!("name = \"T\"\nmatch = \"T\"\n[[input]]\nchannel = 1\n{row}")).unwrap_err()
    }

    fn on_first(command: Command) -> Vec<Output> {
        vec![Output::Deck { deck: 0, command }]
    }

    fn gain(outputs: &[Output]) -> f64 {
        let [Output::Deck { command: Command::SetGain(gain), .. }] = outputs else {
            panic!("{outputs:?}");
        };
        f64::from(*gain)
    }

    #[test]
    fn a_button_that_sends_a_cc_fires_once_per_press() {
        let mut session = rows(r#"
input = [
  { message = "cc", channel = 1, number = 5, deck = 1, action = "sync" },
  { message = "cc", channel = 1, number = 6, deck = 1, action = "cue" },
]"#);
        assert_eq!(session.handle(cc(0, 5, 127), &rest()), on_first(Command::Sync));
        assert_eq!(session.handle(cc(0, 5, 90), &rest()), [], "the pressure of one press");
        assert_eq!(session.handle(cc(0, 5, 0), &rest()), []);
        assert_eq!(session.handle(cc(0, 5, 127), &rest()), on_first(Command::Sync));
        assert_eq!(session.handle(cc(0, 6, 127), &rest()), on_first(Command::CuePress));
        assert_eq!(session.handle(cc(0, 6, 0), &rest()), on_first(Command::CueRelease));
    }

    const LAYERS: &str = r#"
input = [
  { message = "note", channel = 1, number = 1, deck = 1, action = "shift" },
  { message = "note", channel = 1, number = 5, deck = 1, action = "cue" },
  { message = "note", channel = 1, number = 5, deck = 1, action = "sync", shift = true },
  { message = "cc", channel = 1, number = 7, deck = 1, action = "level" },
  { message = "cc", channel = 1, number = 7, action = "cue-mix", shift = true },
]"#;

    #[test]
    fn a_shift_that_leaves_the_numbers_chooses_the_row() {
        let mut session = rows(LAYERS);
        assert_eq!(session.handle(note(0, 5, 127), &rest()), on_first(Command::CuePress));
        assert_eq!(session.handle(note(0, 5, 0), &rest()), on_first(Command::CueRelease));
        session.handle(note(0, 1, 127), &rest());
        assert_eq!(session.handle(note(0, 5, 127), &rest()), on_first(Command::Sync));
        assert_eq!(session.handle(note(0, 5, 0), &rest()), []);
        session.handle(note(0, 1, 0), &rest());
        assert_eq!(session.handle(note(0, 5, 127), &rest()), on_first(Command::CuePress));
    }

    #[test]
    fn a_held_button_is_released_by_its_own_row_when_shift_changes() {
        let mut session = rows(LAYERS);
        session.handle(note(0, 5, 127), &rest());
        session.handle(note(0, 1, 127), &rest());
        assert_eq!(session.handle(note(0, 5, 0), &rest()), on_first(Command::CueRelease));
        session.handle(note(0, 5, 127), &rest());
        session.handle(note(0, 1, 0), &rest());
        assert_eq!(session.handle(note(0, 5, 0), &rest()), [], "sync had the press");
    }

    #[test]
    fn a_knob_that_moved_with_shift_has_to_be_caught_again() {
        let state = now(|_| false, |_| 1.0, |_| 0.2, |_| false, 0.5);
        let mut session = rows(LAYERS);
        assert_eq!(session.handle(cc(0, 7, 25), &state).len(), 1);
        session.handle(note(0, 1, 127), &state);
        // The cue mix is at 0, so it waits as well.
        assert_eq!(session.handle(cc(0, 7, 100), &state), []);
        session.handle(note(0, 1, 0), &state);
        assert_eq!(session.handle(cc(0, 7, 101), &state), [], "the fader is at 0.2");
        assert_eq!(session.handle(cc(0, 7, 24), &state).len(), 1);
    }

    #[test]
    fn a_fader_can_be_a_pitch_bend() {
        let mut session = rows(r#"
input = [{ message = "bend", channel = 1, deck = 1, action = "level" }]"#);
        session.believe(true);
        let bend = |channel, value| MidiMessage::Bend { channel, value };
        assert!((gain(&session.handle(bend(0, 8192), &rest())) - 0.5).abs() < 1e-3);
        assert!((gain(&session.handle(bend(0, 16383), &rest())) - 1.0).abs() < 1e-6);
        assert_eq!(session.handle(bend(1, 0), &rest()), []);
    }

    #[test]
    fn a_low_byte_that_comes_first_waits_for_its_high_byte() {
        let mut session = rows(r#"
input = [{ message = "cc", channel = 1, number = 3, fine = 35, fine_first = true, deck = 1, action = "level" }]"#);
        session.believe(true);
        assert_eq!(session.handle(cc(0, 35, 127), &rest()), []);
        assert!((gain(&session.handle(cc(0, 3, 20), &rest())) - f64::from(20 * 128 + 127) / 16383.0).abs() < 1e-6);
    }

    #[test]
    fn a_wheel_can_run_the_other_way() {
        let mut session = rows(r#"
input = [{ message = "cc", channel = 1, number = 3, deck = 1, action = "jog-ticks", ticks = "center", sign = -1 }]"#);
        let turned = session.handle(cc(0, 3, 65), &rest());
        assert!(matches!(turned[..], [Output::Deck { command: Command::Jog(rate), .. }] if rate < 0.0), "{turned:?}");
    }

    #[test]
    fn a_row_that_cannot_work_says_why() {
        assert!(wrong("message = \"bend\"\ndeck = 1\naction = \"play\"").contains("cannot be a bend"));
        assert!(wrong("message = \"note\"\nnumber = 1\ndeck = 1\naction = \"level\"").contains("fader"));
        assert!(wrong("message = \"cc\"\ndeck = 1\naction = \"level\"").contains("needs a number"));
        assert!(wrong("message = \"note\"\nnumber = 1\ndeck = 1\naction = \"shift\"\nshift = true").contains("by itself"));
    }

    fn rest() -> impl State {
        now(|_| true, |_| 1.0, |_| 1.0, |_| false, 0.5)
    }

    #[test]
    fn a_swap_lets_go_of_a_held_platter_once() {
        let touch = |velocity| MidiMessage::Note { channel: 0, note: 20, velocity };
        let mut session = session();
        let held = Output::Deck { deck: 1, command: Command::ScratchRelease };
        assert!(!session.swap(Map::parse(MAP).unwrap()).contains(&held));
        session.handle(touch(127), &rest());
        assert!(session.swap(Map::parse(MAP).unwrap()).contains(&held));
        assert_eq!(session.handle(touch(0), &rest()), [], "it was let go already");
    }

    #[test]
    fn a_swap_ends_a_cue_hold_and_a_roll_once_per_deck() {
        let flx4 = || Map::parse(include_str!("../../../mappings/ddj-flx4.toml")).unwrap();
        let releases = Session::new(flx4()).swap(flx4());
        for deck in 0..2 {
            for command in [Command::CueRelease, Command::LoopRollRelease] {
                let release = Output::Deck { deck, command };
                assert_eq!(releases.iter().filter(|out| **out == release).count(), 1);
            }
        }
        assert_eq!(releases.len(), 4);
    }

    #[test]
    fn a_swap_uses_the_new_rows() {
        let mut session = session();
        session.swap(Map::parse(&MAP.replace("number = 11", "number = 50")).unwrap());
        let press = |note| MidiMessage::Note { channel: 0, note, velocity: 127 };
        assert_eq!(session.handle(press(11), &rest()), []);
        assert_eq!(session.handle(press(50), &rest()).len(), 1);
    }

    #[test]
    fn a_swap_keeps_a_fader_caught_and_its_high_byte() {
        const FADER: &str = r#"
name = "Fader"
match = "TEST"
[[input]]
message = "cc"
channel = 1
number = 19
fine = 51
deck = 1
action = "level"
"#;
        let move_to = |number, value| MidiMessage::Control { channel: 0, number, value };
        let state = now(|_| false, |_| 1.0, |_| 0.8, |_| false, 0.5);
        let mut session = Session::new(Map::parse(FADER).unwrap());
        session.believe(true);
        session.handle(move_to(19, 20), &state);
        assert_eq!(session.handle(move_to(51, 0), &state).len(), 1);
        session.believe(false);
        session.swap(Map::parse(FADER).unwrap());
        // Far from the engine's 0.8, so only a fader that is caught is taken.
        let moved = session.handle(move_to(51, 9), &state);
        let [Output::Deck { command: Command::SetGain(gain), .. }] = moved[..] else {
            panic!("{moved:?}");
        };
        assert!((f64::from(gain) - f64::from(20 * 128 + 9) / 16383.0).abs() < 1e-6);
    }

    #[test]
    fn a_pad_mode_is_found_by_name_in_another_map() {
        let map = Map::parse(include_str!("../../../mappings/ddj-flx4.toml")).unwrap();
        let number = map.pad_mode("hot-cue").unwrap();
        assert_eq!(map.pad_mode_name(number), Some("hot-cue"));
        assert_eq!(map.pad_mode_name(u8::MAX), None);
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
            &now(|_| false, |_| 1.0, |_| 1.0, |_| false, 0.5),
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
            &now(|_| false, |_| 1.0, |_| 1.0, |_| false, 0.5),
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
            &now(|_| false, |_| 1.0, |_| 1.0, |_| false, 0.5),
        );
        assert!(quiet.is_empty(), "a fader parked at the end must not jump");

        let caught = session.handle(
            MidiMessage::Control {
                channel: 0,
                number: 1,
                value: 64,
            },
            &now(|_| false, |_| 1.0, |_| 1.0, |_| false, 0.5),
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
    fn a_tempo_moved_by_sync_has_to_be_caught_again() {
        struct Synced(std::cell::Cell<(f64, u64, f64)>);
        impl State for Synced {
            fn tempo(&self, _deck: u8) -> f64 {
                self.0.get().0
            }
            fn tempo_moves(&self, _deck: u8) -> u64 {
                self.0.get().1
            }
            fn tempo_range(&self) -> Option<f64> {
                Some(self.0.get().2)
            }
        }
        let mut session = session();
        let engine = Synced(std::cell::Cell::new((1.0, 0, 0.08)));
        let mut fader = |value: u8| {
            let sent = session.handle(
                MidiMessage::Control {
                    channel: 0,
                    number: 1,
                    value,
                },
                &engine,
            );
            (sent.len(), session.tempo_fader(0))
        };
        assert_eq!(fader(64).0, 1, "caught in the middle");
        assert_eq!(fader(60).0, 1);
        // Sync takes the deck to +4%. The next small step must not undo it.
        engine.0.set((1.04, 1, 0.08));
        let (sent, at) = fader(58);
        assert_eq!(sent, 0);
        assert!((at.unwrap() - 0.0866).abs() < 1e-3, "down is faster: {at:?}");
        assert_eq!(fader(30).0, 1, "through the tempo, it is caught");
        // The same place on a wider fader is another tempo.
        engine.0.set((1.04, 1, 0.16));
        assert_eq!(fader(29).0, 0);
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
            &now(|_| false, |_| 1.0, |_| 1.0, |_| false, 0.5),
        );
        assert!(high.is_empty());
        // Catch the fader at the centre before the far end, or soft takeover drops it.
        let _ = session.handle(
            MidiMessage::Control {
                channel: 0,
                number: 0,
                value: 64,
            },
            &now(|_| false, |_| 1.0, |_| 1.0, |_| false, 0.5),
        );
        let _ = session.handle(
            MidiMessage::Control {
                channel: 0,
                number: 32,
                value: 0,
            },
            &now(|_| false, |_| 1.0, |_| 1.0, |_| false, 0.5),
        );
        let _ = session.handle(
            MidiMessage::Control {
                channel: 0,
                number: 0,
                value: 127,
            },
            &now(|_| false, |_| 1.0, |_| 1.0, |_| false, 0.5),
        );
        let full = session.handle(
            MidiMessage::Control {
                channel: 0,
                number: 32,
                value: 127,
            },
            &now(|_| false, |_| 1.0, |_| 1.0, |_| false, 0.5),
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
            &now(|_| true, |_| 1.0, |_| 1.0, |_| false, 0.5),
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
            &now(|_| true, |_| 1.0, |_| 1.0, |_| false, 0.5),
        );
        assert_eq!(
            scratch,
            vec![Output::Deck {
                deck: 1,
                command: Command::Scratch(STEP)
            }]
        );
        let _ = session.handle(
            MidiMessage::Note {
                channel: 0,
                note: 20,
                velocity: 0,
            },
            &now(|_| true, |_| 1.0, |_| 1.0, |_| false, 0.5),
        );
        let nudge = session.handle(
            MidiMessage::Control {
                channel: 0,
                number: 21,
                value: 127,
            },
            &now(|_| true, |_| 1.0, |_| 1.0, |_| false, 0.5),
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
            &now(|_| false, |_| 1.0, |_| 1.0, |_| false, 0.5),
        );
        assert_eq!(
            scrub,
            vec![Output::Deck {
                deck: 1,
                command: Command::Scrub(STEP)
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
    fn flx4_beat_sync_is_a_short_press_and_the_master_a_long_one() {
        struct Idle;
        impl State for Idle {}
        let text = include_str!("../../../mappings/ddj-flx4.toml");
        let mut session = Session::new(Map::parse(text).unwrap());
        let mut press = |channel: u8, note: u8| {
            let mut sent = Vec::new();
            for velocity in [127, 0] {
                let message = MidiMessage::Note {
                    channel,
                    note,
                    velocity,
                };
                sent.extend(session.handle(message, &Idle));
            }
            sent
        };
        for deck in [0, 1] {
            let only = |command| vec![Output::Deck { deck, command }];
            assert_eq!(press(deck, 88), only(Command::Sync));
            assert_eq!(press(deck, 92), only(Command::SetMaster));
        }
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
            &now(|_| false, |_| 1.0, |_| 1.0, |_| false, 0.5),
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
            &now(|_| false, |_| 1.0, |_| 1.0, |_| true, 0.5),
        );
        assert!(release.is_empty());
        let off = session.handle(
            MidiMessage::Note {
                channel: 0,
                note: 84,
                velocity: 127,
            },
            &now(|_| false, |_| 1.0, |_| 1.0, |deck| deck == 0, 0.5),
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
            &now(|_| false, |_| 1.0, |_| 1.0, |deck| deck == 0, 0.5),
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
            &now(|_| false, |_| 1.0, |_| 1.0, |_| true, 0.5),
        );
        assert!(right_release.is_empty());
    }

    /// One of the 720 steps in a turn of the wheel, which is 1.8 s of a record.
    const STEP: f64 = 1.8 / 720.0;

    #[test]
    fn one_flx4_turn_is_one_turn_of_a_record() {
        for channel in [0, 1] {
            assert_eq!(flx4_tick(channel, 34, true, false), Command::Scratch(STEP));
            assert_eq!(flx4_tick(channel, 33, false, false), Command::Jog(0.16 * 0.25));
        }

        // The same turn by a slow and by a fast hand: single steps, then the
        // larger counts the controller sends when it is spun.
        for ticks in [1u8, 6, 40] {
            let mut session = Session::new(
                Map::parse(include_str!("../../../mappings/ddj-flx4.toml")).expect("flx4 map"),
            );
            let mut turned = 0.0;
            for _ in 0..720 / u32::from(ticks) {
                let message = MidiMessage::Control {
                    channel: 0,
                    number: 33,
                    value: 64 + ticks,
                };
                for output in
                    session.handle(message, &now(|_| false, |_| 1.0, |_| 1.0, |_| false, 0.5))
                {
                    let Output::Deck {
                        command: Command::Scrub(seconds),
                        ..
                    } = output
                    else {
                        panic!("a paused ring should scrub, got {output:?}");
                    };
                    turned += seconds;
                }
            }
            assert!((turned - 1.8).abs() < 1e-9, "{ticks} at a time: {turned}");
        }
        assert!(
            Map::parse(&include_str!("../../../mappings/ddj-flx4.toml").replace("steps = 720", "steps = 0"))
                .is_err(),
            "a wheel without steps is refused"
        );
    }

    #[test]
    fn shift_makes_the_platter_top_seek_and_leaves_the_ring() {
        let plain = flx4_tick(0, 34, true, false);
        let fast = flx4_tick(0, 34, true, true);
        assert_eq!(fast, Command::Scan(0.16 * 10.0));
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
            &now(|_| true, |_| 1.0, |_| 1.0, |_| false, 0.5),
        );
        session.handle(
            MidiMessage::Note {
                channel: 1,
                note: 63,
                velocity: 127,
            },
            &now(|_| true, |_| 1.0, |_| 1.0, |_| false, 0.5),
        );
        let other = session.handle(
            MidiMessage::Control {
                channel: 0,
                number: 34,
                value: 65,
            },
            &now(|_| true, |_| 1.0, |_| 1.0, |_| false, 0.5),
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
        let mut hold =
            |message| seeking.handle(message, &now(|_| false, |_| 1.0, |_| 1.0, |_| false, 0.5));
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
                for output in
                    session.handle(*message, &now(|_| true, |_| 1.0, |_| 1.0, |_| false, 0.5))
                {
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
                Command::Scratch(STEP),
                Command::Search,
                Command::Search,
                seek,
                seek,
                Command::ScratchRelease,
                Command::Scratch(0.0),
                Command::Scratch(STEP),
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
                Command::Scratch(STEP),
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
                &now(move |_| playing, |_| 1.0, |_| 1.0, |_| false, 0.5),
            )
        };
        let deck = |command| vec![Output::Deck { deck: 0, command }];
        assert_eq!(cue(127, true), deck(Command::CuePress));
        assert_eq!(cue(0, true), deck(Command::CueRelease));
        assert_eq!(cue(127, false), deck(Command::CuePress));
        assert_eq!(cue(0, false), deck(Command::CueRelease));
    }

    #[test]
    fn a_flx4_pad_jumps_or_sets_and_shift_with_the_pad_clears() {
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
                &now(move |_| playing, |_| 1.0, |_| 1.0, |_| false, 0.5),
            )
        };
        let on = |deck, command| vec![Output::Deck { deck, command }];
        // Channels count from 0 here: 7 and 9 are the plain pads, 8 and 10 shifted.
        assert_eq!(
            pad(7, 0, 127, true),
            on(0, Command::PressCue(CueSlot::Hot(0)))
        );
        assert_eq!(
            pad(7, 0, 127, false),
            on(0, Command::PressCue(CueSlot::Hot(0)))
        );
        assert_eq!(
            pad(9, 7, 127, false),
            on(1, Command::PressCue(CueSlot::Hot(7)))
        );
        assert_eq!(
            pad(8, 0, 127, true),
            on(0, Command::ClearCue(CueSlot::Hot(0)))
        );
        assert_eq!(
            pad(10, 7, 127, false),
            on(1, Command::ClearCue(CueSlot::Hot(7)))
        );
        assert!(pad(7, 0, 0, true).is_empty(), "a pad release does nothing");
        assert!(
            pad(8, 0, 0, true).is_empty(),
            "a shifted release does nothing"
        );
    }

    /// The engine as a plain record, for the rows that read more than the
    /// old closures did.
    #[derive(Default)]
    struct Deckish {
        playing: bool,
        loaded: bool,
        armed: bool,
        tempo: Option<f64>,
        color_fx_off: bool,
        fx: bool,
        fx_depth: f64,
        eq_high: Option<f64>,
        filter: Option<f64>,
        master_cue: bool,
        cue_mix: f64,
        looping: bool,
        loop_beats: Option<f64>,
    }

    impl State for Deckish {
        fn playing(&self, _deck: u8) -> bool {
            self.playing
        }
        fn tempo(&self, _deck: u8) -> f64 {
            self.tempo.unwrap_or(1.0)
        }
        fn loaded(&self, _deck: u8) -> bool {
            self.loaded
        }
        fn armed(&self, _deck: u8) -> bool {
            self.armed
        }
        fn color_fx_on(&self) -> bool {
            !self.color_fx_off
        }
        fn fx(&self) -> bool {
            self.fx
        }
        fn fx_depth(&self) -> f64 {
            self.fx_depth
        }
        fn eq(&self, _deck: u8, band: EqBand) -> f64 {
            match band {
                EqBand::High => self.eq_high.unwrap_or(1.0),
                _ => 1.0,
            }
        }
        fn filter(&self, _deck: u8) -> f64 {
            self.filter.unwrap_or(0.5)
        }
        fn master_cue(&self) -> bool {
            self.master_cue
        }
        fn cue_mix(&self) -> f64 {
            self.cue_mix
        }
        fn looping(&self, _deck: u8) -> bool {
            self.looping || self.loop_beats.is_some()
        }
        fn loop_beats(&self, _deck: u8) -> Option<f64> {
            self.loop_beats
        }
    }

    fn flx4() -> Session {
        Session::new(Map::parse(include_str!("../../../mappings/ddj-flx4.toml")).expect("flx4 map"))
    }

    fn note(channel: u8, note: u8, velocity: u8) -> MidiMessage {
        MidiMessage::Note {
            channel,
            note,
            velocity,
        }
    }

    fn cc(channel: u8, number: u8, value: u8) -> MidiMessage {
        MidiMessage::Control {
            channel,
            number,
            value,
        }
    }

    /// A 14-bit knob sends its coarse byte, then its fine byte.
    fn knob(
        session: &mut Session,
        state: &Deckish,
        channel: u8,
        coarse: u8,
        wide: u16,
    ) -> Vec<Output> {
        let mut outputs = session.handle(cc(channel, coarse, (wide >> 7) as u8), state);
        outputs.extend(session.handle(cc(channel, coarse + 32, (wide & 0x7F) as u8), state));
        outputs
    }

    #[test]
    fn flx4_eq_knobs_are_flat_at_twelve_and_kill_fully_left() {
        let mut session = flx4();
        let flat = Deckish::default();
        // 12 o'clock is 64 and 0: flat, and already where the engine is.
        assert_eq!(
            knob(&mut session, &flat, 0, 7, 64 << 7),
            vec![Output::Deck {
                deck: 0,
                command: Command::SetEq(EqBand::High, 1.0)
            }]
        );
        assert_eq!(
            knob(&mut session, &flat, 0, 7, 0),
            vec![Output::Deck {
                deck: 0,
                command: Command::SetEq(EqBand::High, 0.0)
            }],
            "a sweep to fully left is taken"
        );
        // The right deck's LOW knob is CC 15 and 47 on channel 2.
        let mut session = flx4();
        let outputs = knob(&mut session, &flat, 1, 15, 16383);
        assert!(
            outputs.is_empty(),
            "far from flat, the knob waits: {outputs:?}"
        );
        let outputs = knob(&mut session, &flat, 1, 15, 8200);
        let [Output::Deck {
            deck: 1,
            command: Command::SetEq(EqBand::Low, gain),
        }] = outputs.as_slice()
        else {
            panic!("crossing flat takes the knob, got {outputs:?}");
        };
        assert!(*gain >= 1.0 && *gain < 1.01, "{gain}");
    }

    #[test]
    fn an_eq_knob_waits_for_a_killed_band() {
        let mut session = flx4();
        let killed = Deckish {
            eq_high: Some(0.0),
            ..Deckish::default()
        };
        assert!(knob(&mut session, &killed, 0, 7, 64 << 7).is_empty());
        assert_eq!(
            knob(&mut session, &killed, 0, 7, 3000),
            vec![],
            "a quarter turn above the kill has not reached it"
        );
        let outputs = knob(&mut session, &killed, 0, 7, 0);
        assert_eq!(
            outputs,
            vec![Output::Deck {
                deck: 0,
                command: Command::SetEq(EqBand::High, 0.0)
            }]
        );
    }

    #[test]
    fn flx4_shift_and_cue_arms_a_waiting_deck_and_drops_the_arm() {
        let mut session = flx4();
        let map = session.map().clone();
        for deck in [0, 1] {
            let mut press = |state: &Deckish| {
                let sent = session.handle(note(deck, 72, 127), state);
                assert!(session.handle(note(deck, 72, 0), state).is_empty());
                sent
            };
            let only = |command| vec![Output::Deck { deck, command }];
            let mut state = Deckish::default();
            assert!(press(&state).is_empty(), "an empty deck");
            state.loaded = true;
            assert_eq!(press(&state), only(Command::ArmStartOnNextCue));
            state.playing = true;
            assert!(press(&state).is_empty(), "a playing deck");
            state.playing = false;
            state.armed = true;
            assert_eq!(press(&state), only(Command::ClearStartOnNextCue));

            // CUE is dark while PLAY is lit, and the other way round.
            for blink in [true, false] {
                let lit = |show| {
                    let light = map
                        .lights()
                        .iter()
                        .find(|light| light.deck == deck && light.show == show)
                        .unwrap();
                    light.value(&state, blink) > 0
                };
                assert_eq!(lit(Show::Play), blink);
                assert_eq!(lit(Show::Cue), !blink);
            }
        }
    }

    #[test]
    fn flx4_master_cue_toggles_and_its_light_follows() {
        let mut session = flx4();
        let map = session.map().clone();
        let mut state = Deckish::default();
        let lit = |state: &Deckish| {
            let lights: Vec<_> = map
                .lights()
                .iter()
                .filter(|light| light.show == Show::MasterCue)
                .map(|light| light.message(light.value(state, false)))
                .collect();
            lights
        };
        // Recorded on the unit: a press and a release, then the same with
        // shift held, which sends another note.
        for on in [true, false] {
            assert_eq!(
                session.handle(note(6, 99, 127), &state),
                vec![Output::Deck {
                    deck: 0,
                    command: Command::SetMasterCue(on)
                }]
            );
            state.master_cue = on;
            assert_eq!(lit(&state), vec![[0x96, 99, if on { 127 } else { 0 }]]);
            assert!(session.handle(note(6, 99, 0), &state).is_empty());
        }
        for message in [note(6, 120, 127), note(6, 120, 0)] {
            assert!(session.handle(message, &state).is_empty());
        }
    }

    #[test]
    fn flx4_filter_and_cue_mix_knobs() {
        let mut session = flx4();
        let state = Deckish::default();
        assert_eq!(
            knob(&mut session, &state, 6, 23, 64 << 7),
            vec![Output::Deck {
                deck: 0,
                command: Command::SetFilter(0.5)
            }]
        );
        let outputs = knob(&mut session, &state, 6, 24, 70 << 7);
        assert!(
            outputs.is_empty(),
            "the right filter waits for bypass: {outputs:?}"
        );
        let outputs = knob(&mut session, &state, 6, 24, 60 << 7);
        assert!(
            matches!(
                outputs.as_slice(),
                [Output::Deck {
                    deck: 1,
                    command: Command::SetFilter(position)
                }] if *position < 0.5
            ),
            "crossing bypass to the left is a low-pass: {outputs:?}"
        );
        assert_eq!(
            knob(&mut session, &state, 6, 12, 0),
            vec![Output::CueMix(0.0)]
        );
        assert_eq!(
            knob(&mut session, &state, 6, 12, 16383),
            vec![Output::CueMix(1.0)],
            "a sweep across the whole knob is taken"
        );
    }

    #[test]
    fn flx4_smart_cfx_switches_the_knobs_and_with_shift_opens_the_list() {
        let mut session = flx4();
        let mut state = Deckish::default();
        let one = |on| vec![Output::Deck { deck: 0, command: Command::SetColorFxOn(on) }];
        let light = |state: &Deckish| {
            let map = flx4().map().clone();
            let light = map.lights().iter().find(|light| light.show == Show::ColorFx).cloned();
            light.map(|light| light.message(light.value(state, false)))
        };
        assert_eq!(light(&state), Some([0x96, 0, 127]));
        assert_eq!(session.handle(note(6, 0, 127), &state), one(false));
        assert_eq!(session.handle(note(6, 0, 0), &state), vec![]);
        state.color_fx_off = true;
        assert_eq!(light(&state), Some([0x96, 0, 0]));
        assert_eq!(session.handle(note(6, 0, 127), &state), one(true));
        // Shift is in the number. It works with the knobs off too.
        assert_eq!(session.handle(note(6, 8, 127), &state), vec![Output::ColorFxList]);
        assert_eq!(session.handle(note(6, 8, 0), &state), vec![]);
    }

    #[test]
    fn flx4_effect_section() {
        let mut session = flx4();
        let mut state = Deckish::default();
        let one = |command| vec![Output::Deck { deck: 0, command }];
        let target = |target| one(Command::SetFxTarget(target));
        // The switch lets go of one position and takes the next.
        // Recorded on the unit: 2, 1, 2, both, 2. Both is 1 and 2 together.
        // Before each press the switch also releases notes nobody binds.
        assert_eq!(session.handle(note(5, 17, 127), &state), target(FxTarget::Deck(1)));
        assert_eq!(session.handle(note(4, 17, 0), &state), vec![]);
        assert_eq!(session.handle(note(5, 16, 0), &state), vec![]);
        assert_eq!(session.handle(note(5, 17, 0), &state), vec![]);
        assert_eq!(session.handle(note(4, 16, 127), &state), target(FxTarget::Deck(0)));
        assert_eq!(session.handle(note(4, 16, 0), &state), vec![]);
        assert_eq!(session.handle(note(5, 17, 127), &state), target(FxTarget::Deck(1)));
        assert_eq!(session.handle(note(4, 16, 127), &state), target(FxTarget::Master));
        assert_eq!(session.handle(note(5, 17, 127), &state), vec![]);
        assert_eq!(session.handle(note(4, 16, 0), &state), target(FxTarget::Deck(1)));
        assert_eq!(session.handle(note(4, 74, 127), &state), one(Command::StepFxBeats(-1)));
        assert_eq!(session.handle(note(4, 75, 127), &state), one(Command::StepFxBeats(1)));

        // Off, the knob is taken wherever it is. On, it has to be caught.
        assert_eq!(knob(&mut session, &state, 4, 2, 16383), one(Command::SetFxDepth(1.0)));
        // The button sends on another channel with the switch on 2.
        assert_eq!(session.handle(note(5, 71, 127), &state), one(Command::SetFx(true)));
        state.fx = true;
        state.fx_depth = 1.0;
        assert_eq!(session.handle(note(4, 71, 127), &state), one(Command::SetFx(false)));
        assert_eq!(session.handle(note(4, 71, 0), &state), vec![]);
        assert_eq!(
            knob(&mut session, &state, 4, 2, 12_000),
            one(Command::SetFxDepth((12_000.0f64 / 16383.0) as f32)),
            "a knob that set the depth goes on from there"
        );
        let mut fresh = flx4();
        state.fx_depth = 0.2;
        assert_eq!(knob(&mut fresh, &state, 4, 2, 12_000), vec![]);

        let map = flx4().map().clone();
        assert_eq!(map.hello().first(), Some(&0xF0));
        assert_eq!(map.hello().last(), Some(&0xF7));
        let lit = |state: &Deckish| {
            map.lights()
                .iter()
                .filter(|light| light.show == Show::Fx && light.value(state, false) > 0)
                .count()
        };
        assert_eq!(lit(&state), 2);
        state.fx = false;
        assert_eq!(lit(&state), 0);
    }

    #[test]
    fn the_flx4_reports_its_state_and_the_engine_takes_it() {
        // Recorded on the unit: the answer to the map's hello. The channel
        // faders are down, the effect is on channel 1, the rest is near the middle.
        const ANSWER: &[[u8; 3]] = &[
            [0xB0, 0x04, 0x47], [0xB0, 0x24, 0x06], [0xB1, 0x04, 0x3F], [0xB1, 0x24, 0x36],
            [0xB0, 0x07, 0x40], [0xB0, 0x27, 0x00], [0xB1, 0x07, 0x40], [0xB1, 0x27, 0x00],
            [0xB0, 0x0B, 0x40], [0xB0, 0x2B, 0x00], [0xB1, 0x0B, 0x40], [0xB1, 0x2B, 0x00],
            [0xB0, 0x0F, 0x40], [0xB0, 0x2F, 0x00], [0xB1, 0x0F, 0x40], [0xB1, 0x2F, 0x00],
            [0xB0, 0x13, 0x00], [0xB0, 0x33, 0x00], [0xB1, 0x13, 0x00], [0xB1, 0x33, 0x00],
            [0xB0, 0x00, 0x40], [0xB0, 0x20, 0x00], [0xB1, 0x00, 0x40], [0xB1, 0x20, 0x00],
            [0xB6, 0x17, 0x40], [0xB6, 0x37, 0x00], [0xB6, 0x18, 0x40], [0xB6, 0x38, 0x00],
            [0xB6, 0x1F, 0x04], [0xB6, 0x3F, 0x0F], [0xB4, 0x02, 0x14], [0xB4, 0x22, 0x2C],
            [0xB5, 0x02, 0x14], [0xB5, 0x22, 0x2C], [0x90, 0x17, 0x7F], [0x91, 0x17, 0x7F],
            [0x94, 0x11, 0x00], [0x95, 0x10, 0x00], [0x95, 0x11, 0x00], [0x94, 0x10, 0x7F],
        ];
        // The engine starts with both faders up, the crossfader in the middle.
        let state = Deckish::default();
        let hear = |session: &mut Session| -> Vec<Output> {
            ANSWER
                .iter()
                .filter_map(|bytes| crate::parse_midi(bytes))
                .flat_map(|message| session.handle(message, &state))
                .collect()
        };
        let mut session = flx4();
        session.believe(true);
        let outputs = hear(&mut session);
        session.believe(false);
        for deck in 0..2 {
            assert!(outputs.contains(&Output::Deck {
                deck,
                command: Command::SetGain(0.0)
            }));
            assert!(outputs.contains(&Output::Deck {
                deck,
                command: Command::SetTempo(1.0)
            }));
            assert!(session.tempo_fader(deck).unwrap().abs() < 0.001);
        }
        assert!(outputs
            .iter()
            .any(|output| matches!(output, Output::Crossfader(at) if *at < 0.05)));
        assert!(outputs.iter().any(|output| matches!(
            output,
            Output::Deck { command: Command::SetFxDepth(depth), .. } if (*depth - 0.159).abs() < 0.001
        )));
        assert_eq!(
            outputs.last(),
            Some(&Output::Deck {
                deck: 0,
                command: Command::SetFxTarget(FxTarget::Deck(0))
            })
        );
        // TRIM of deck 1 stood a little right of the middle, about 1 dB up.
        assert!(outputs.iter().any(|output| matches!(
            output,
            Output::Deck { deck: 0, command: Command::SetTrim(gain) } if (*gain - 1.12).abs() < 0.01
        )));
        assert!(outputs.contains(&Output::Deck {
            deck: 1,
            command: Command::SetTrim(1.0)
        }));
        // Later moves go on from there, though the engine's answer is late.
        assert_eq!(knob(&mut session, &state, 0, 19, 400).len(), 1);

        // Unplugged and back while deck 1 plays, off the tempo its fader is
        // at: the mixer is taken as it is, and the tempo of deck 1 is not.
        let state = Deckish {
            playing: true,
            tempo: Some(1.05),
            ..Deckish::default()
        };
        let mut session = flx4();
        session.believe(true);
        let outputs: Vec<Output> = ANSWER
            .iter()
            .filter_map(|bytes| crate::parse_midi(bytes))
            .flat_map(|message| session.handle(message, &state))
            .collect();
        assert!(outputs.contains(&Output::Deck {
            deck: 0,
            command: Command::SetGain(0.0)
        }));
        assert!(outputs
            .iter()
            .any(|output| matches!(output, Output::Crossfader(_))));
        assert!(!outputs.iter().any(|output| matches!(
            output,
            Output::Deck { deck: 0, command: Command::SetTempo(_) }
        )));

        let unasked = hear(&mut flx4());
        assert!(!unasked
            .iter()
            .any(|output| matches!(output, Output::Crossfader(_))));
    }

    #[test]
    fn flx4_browse_turns_and_load_buttons() {
        let mut session = flx4();
        let state = Deckish::default();
        assert_eq!(
            session.handle(cc(6, 64, 1), &state),
            vec![Output::Browse(1)]
        );
        assert_eq!(
            session.handle(cc(6, 64, 127), &state),
            vec![Output::Browse(-1)]
        );
        assert_eq!(
            session.handle(note(6, 70, 127), &state),
            vec![Output::Load(0)]
        );
        assert_eq!(
            session.handle(note(6, 71, 127), &state),
            vec![Output::Load(1)]
        );
        assert!(session.handle(note(6, 71, 0), &state).is_empty());
        assert_eq!(
            session.handle(note(6, 65, 127), &state),
            vec![Output::BrowsePress]
        );
        assert!(session.handle(note(6, 65, 0), &state).is_empty());
    }

    #[test]
    fn flx4_loop_buttons_and_pads() {
        let mut session = flx4();
        let on = |deck, command| vec![Output::Deck { deck, command }];
        let free = Deckish::default();
        let four = Deckish {
            loop_beats: Some(4.0),
            ..Deckish::default()
        };
        let unknown = Deckish {
            looping: true,
            ..Deckish::default()
        };
        // 4 BEAT/EXIT.
        assert_eq!(
            session.handle(note(0, 77, 127), &free),
            on(0, Command::BeatLoop(4.0))
        );
        assert_eq!(
            session.handle(note(1, 77, 127), &unknown),
            on(1, Command::ClearLoop)
        );
        assert!(session.handle(note(0, 77, 0), &free).is_empty());
        // CUE/LOOP CALL.
        assert_eq!(
            session.handle(note(0, 81, 127), &four),
            on(0, Command::LoopHalve)
        );
        assert_eq!(
            session.handle(note(1, 83, 127), &four),
            on(1, Command::LoopDouble)
        );
        // BEAT LOOP pads: the bottom-left pad is four beats.
        assert_eq!(
            session.handle(note(7, 100, 127), &free),
            on(0, Command::BeatLoop(4.0))
        );
        assert_eq!(
            session.handle(note(7, 100, 127), &four),
            on(0, Command::ClearLoop)
        );
        assert_eq!(
            session.handle(note(9, 96, 127), &four),
            on(1, Command::BeatLoop(0.25))
        );
        assert!(
            session.handle(note(7, 100, 0), &four).is_empty(),
            "a latched loop stays"
        );
        // Shift and a BEAT LOOP pad rolls while held.
        assert_eq!(
            session.handle(note(8, 98, 127), &free),
            on(0, Command::LoopRoll(1.0))
        );
        assert_eq!(
            session.handle(note(8, 98, 0), &free),
            on(0, Command::LoopRollRelease)
        );
        // BEAT JUMP: the top row goes back, the bottom row forward.
        assert_eq!(
            session.handle(note(7, 32, 127), &free),
            on(0, Command::BeatJump(-1.0))
        );
        assert_eq!(
            session.handle(note(9, 39, 127), &free),
            on(1, Command::BeatJump(8.0))
        );
    }

    /// Pads replayed into a deck: a pad sets four beats, the same pad clears
    /// them, and a roll leaves the latched loop as it found it.
    #[test]
    fn flx4_beat_loop_pads_drive_a_deck() {
        let mut session = flx4();
        let mut deck = Deck::new();
        deck.load(Audio::from_frames(48_000, vec![[0.1, 0.1]; 48_000 * 30]));
        deck.set_grid(Some(dj_protocol::BeatGrid {
            bpm: 120.0,
            origin: 0.0,
        }));
        deck.apply(Command::Play);
        let mut out = vec![[0.0f32; 2]; 4800];
        deck.process(&mut out, 48_000);

        struct Seen<'a>(&'a Deck);
        impl State for Seen<'_> {
            fn playing(&self, _deck: u8) -> bool {
                self.0.is_playing()
            }
            fn looping(&self, _deck: u8) -> bool {
                self.0.loop_region().is_some()
            }
            fn loop_beats(&self, _deck: u8) -> Option<f64> {
                let (start, end) = self.0.loop_region()?;
                Some((end - start) / 24_000.0)
            }
        }
        let mut press = |deck: &mut Deck, message: MidiMessage| {
            for output in session.handle(message, &Seen(deck)) {
                let Output::Deck { command, .. } = output else {
                    panic!("a pad drives its deck, got {output:?}");
                };
                deck.apply(command);
            }
        };

        press(&mut deck, note(7, 100, 127));
        press(&mut deck, note(7, 100, 0));
        let (start, end) = deck.loop_region().expect("a latched loop");
        assert!(
            (end - start - 96_000.0).abs() < 1.0,
            "four beats at 120 BPM"
        );
        deck.process(&mut out, 48_000);

        press(&mut deck, note(8, 98, 127));
        let (start, end) = deck.loop_region().expect("the roll");
        assert!((end - start - 24_000.0).abs() < 1.0, "a one-beat roll");
        deck.process(&mut out, 48_000);
        press(&mut deck, note(8, 98, 0));
        let (start, end) = deck.loop_region().expect("the latched loop is back");
        assert!((end - start - 96_000.0).abs() < 1.0);

        press(&mut deck, note(7, 100, 127));
        assert_eq!(deck.loop_region(), None, "the same pad turns it off");
    }

    #[test]
    fn flx4_mode_buttons_name_the_pad_mode() {
        let map = Map::parse(include_str!("../../../mappings/ddj-flx4.toml")).unwrap();
        let hot = map.pad_mode("hot-cue").expect("hot cue mode");
        let jump = map.pad_mode("beat-jump").expect("beat jump mode");
        let looped = map.pad_mode("beat-loop").expect("beat loop mode");
        assert_eq!(map.start_mode(), Some(hot), "the FLX4 powers up in HOT CUE");
        let mut session = Session::new(map);
        let state = Deckish::default();
        assert_eq!(
            session.handle(note(0, 32, 127), &state),
            vec![Output::PadMode { deck: 0, mode: jump }]
        );
        assert_eq!(
            session.handle(note(1, 109, 127), &state),
            vec![Output::PadMode {
                deck: 1,
                mode: looped
            }]
        );
        assert!(session.handle(note(0, 32, 0), &state).is_empty(), "the release does nothing");
    }

    #[test]
    fn a_bad_row_is_refused() {
        let base = "name = \"x\"\nmatch = \"x\"\n[[input]]\nmessage = \"note\"\nchannel = 1\nnumber = 1\ndeck = 1\n";
        for row in [
            "action = \"eq\"",
            "action = \"eq\"\nband = \"treble\"",
            "action = \"play\"\nband = \"low\"",
            "action = \"beat-loop\"",
            "action = \"beat-loop\"\nbeats = -1.0",
            "action = \"beat-jump\"\nbeats = 0.0",
            "action = \"pad-mode\"",
            "action = \"play\"\nmode = \"hot-cue\"",
        ] {
            assert!(Map::parse(&format!("{base}{row}\n")).is_err(), "{row}");
        }
        let light = "name = \"x\"\nmatch = \"x\"\n[[light]]\nchannel = 1\nnumber = 1\ndeck = 1\n";
        for row in [
            "show = \"hot-cue\"",
            "show = \"beat-loop\"",
            "show = \"pad-mode\"",
            "show = \"fog\"",
        ] {
            assert!(Map::parse(&format!("{light}{row}\n")).is_err(), "{row}");
        }
        assert!(
            Map::parse("name = \"x\"\nmatch = \"x\"\npad_mode = \"nowhere\"\n").is_err(),
            "a start mode needs a pad-mode row"
        );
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
                &now(|_| true, |_| 1.0, |_| 1.0, |_| false, 0.5),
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
                &now(|_| true, |_| 1.0, |_| 1.0, |_| false, 0.5),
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
            &now(|_| true, |_| 1.0, |_| 1.0, |_| false, 0.5),
        );
        match outputs.as_slice() {
            [Output::Deck { deck, command }] if *deck == channel => *command,
            other => panic!("one tick should be one command, got {other:?}"),
        }
    }
}
