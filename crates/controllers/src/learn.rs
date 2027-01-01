//! Working out a control from what it sends.
//!
//! The user is asked for one gesture that fits the action: press the button,
//! move the fader from its low end to its high end, or turn the wheel
//! clockwise. What arrives meanwhile is kept here, and [`Learn::found`] says
//! which control that was. A button is known at its release. A fader and a wheel
//! have no last message, so the caller asks once it has been quiet for a moment.

use crate::file::Row;
use crate::midi::{centered_ticks, relative_ticks, MidiMessage};

/// The low byte of controller `n` is `n + 32`, by the MIDI standard.
const LOW_BYTE: u8 = 32;

/// A fader has to travel this much of its length to be told from a knob that
/// was brushed.
const TRAVEL: f64 = 0.5;

/// What kind of control an action needs, and so which gesture to ask for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Press it and let go.
    Button,
    /// Put it in the position. It stays there, so there is no release.
    Switch,
    /// Move it from the low end to the high end.
    Fader,
    /// Turn it clockwise.
    Wheel,
}

impl Kind {
    /// For an action as a file names it.
    pub fn of(action: &str) -> Result<Self, String> {
        crate::map::kind_of(action)
    }
}

/// A control as a row describes it. The channel counts from 1.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Control {
    message: &'static str,
    channel: u8,
    number: Option<u8>,
    fine: Option<u8>,
    fine_first: bool,
    invert: bool,
    /// How a wheel counts, and whether it counts down.
    ticks: Option<&'static str>,
    back: bool,
}

impl Control {
    /// Whether both are the same piece of hardware. When a press with shift
    /// gives the same control as one without, the row for it needs `shift`.
    /// Otherwise the controller shifts by itself.
    pub fn is(&self, other: &Self) -> bool {
        (self.message, self.channel, self.number) == (other.message, other.channel, other.number)
    }

    /// Put this control in a row, and leave what the row does.
    pub fn fill(&self, row: &mut Row) {
        row.message = self.message.into();
        row.channel = self.channel;
        row.number = self.number;
        row.fine = self.fine;
        row.fine_first = self.fine_first;
        row.invert = self.invert;
        row.ticks = self.ticks.map(Into::into);
        row.sign = match self.ticks {
            Some(_) => self.back.then_some(-1),
            // The places of a button, such as those of fx-beats.
            None => row.sign,
        };
    }
}

pub struct Learn {
    kind: Kind,
    /// The notes of the shift buttons, as channel from 1 and number. They are
    /// held during a gesture and are not the control.
    shifts: Vec<(u8, u8)>,
    heard: Vec<MidiMessage>,
}

/// More than any gesture sends: a 14-bit fader that stops at each of its
/// positions sends half of this. A wheel that is left spinning stops here.
const MOST: usize = 65_536;

impl Learn {
    pub fn new(kind: Kind, shifts: Vec<(u8, u8)>) -> Self {
        Self { kind, shifts, heard: Vec::new() }
    }

    pub fn hear(&mut self, message: MidiMessage) {
        let shift = matches!(message, MidiMessage::Note { channel, note, .. }
            if self.shifts.contains(&(channel + 1, note)));
        if !shift && self.heard.len() < MOST {
            self.heard.push(message);
        }
    }

    /// The control, or nothing while the gesture is not clear yet.
    pub fn found(&self) -> Option<Control> {
        match self.kind {
            Kind::Button => self.button(),
            Kind::Switch => self.switch(),
            Kind::Fader => self.fader(),
            Kind::Wheel => self.wheel().map(|(control, _)| control),
        }
    }

    /// The steps the wheel made, for the steps in a turn. The user turned it
    /// once.
    pub fn steps(&self) -> Option<u32> {
        self.wheel().map(|(_, ticks)| ticks.unsigned_abs())
    }

    /// Every control heard, in the order they came, with its values.
    fn controls(&self) -> Vec<(Control, Vec<u16>)> {
        let mut all: Vec<(Control, Vec<u16>)> = Vec::new();
        for &message in &self.heard {
            let (name, number, value) = match message {
                MidiMessage::Note { note, velocity, .. } => ("note", Some(note), velocity.into()),
                MidiMessage::Control { number, value, .. } => ("cc", Some(number), value.into()),
                MidiMessage::Bend { value, .. } => ("bend", None, value),
            };
            let control = Control {
                message: name,
                channel: message.channel() + 1,
                number,
                ..Control::default()
            };
            match all.iter_mut().find(|(known, _)| *known == control) {
                Some((_, values)) => values.push(value),
                None => all.push((control, vec![value])),
            }
        }
        all
    }

    fn button(&self) -> Option<Control> {
        let released = |values: &[u16]| {
            let down = values.iter().position(|value| *value > 0);
            down.is_some_and(|down| values[down..].contains(&0))
        };
        let all = self.controls();
        // A pad can send its pressure as a cc beside its note, and a knob that
        // is brushed passes many values. A button sends one.
        let first = |name: &str| {
            all.iter().find(|(control, values)| {
                control.message == name
                    && released(values)
                    && (name == "note" || values.iter().all(|value| matches!(value, 0 | 127)))
            })
        };
        first("note").or_else(|| first("cc")).map(|(control, _)| control.clone())
    }

    /// The last one that went down, and is still down.
    fn switch(&self) -> Option<Control> {
        let all = self.controls();
        let held = |message: &&MidiMessage| match message {
            MidiMessage::Note { velocity, .. } => *velocity > 0,
            MidiMessage::Control { value, .. } => *value == 127,
            MidiMessage::Bend { .. } => false,
        };
        let last = self.heard.iter().rev().find(held)?;
        all.into_iter()
            .find(|(control, values)| {
                control.message == if matches!(last, MidiMessage::Note { .. }) { "note" } else { "cc" }
                    && control.channel == last.channel() + 1
                    && control.number == Some(last.number())
                    && values.last() != Some(&0)
            })
            .map(|(control, _)| control)
    }

    fn fader(&self) -> Option<Control> {
        let all = self.controls();
        let full = |control: &Control| if control.message == "bend" { 16383.0 } else { 127.0 };
        // How far it went from start to end, and how far with every way back. A
        // low byte runs round many times while its fader goes up once.
        let travel = |(control, values): &(Control, Vec<u16>)| {
            let net = f64::from(*values.last()?) - f64::from(*values.first()?);
            let whole: f64 = values
                .windows(2)
                .map(|pair| (f64::from(pair[1]) - f64::from(pair[0])).abs())
                .sum();
            let far = control.message != "note" && net.abs() / full(control) >= TRAVEL;
            far.then_some((net, whole / net.abs()))
        };
        let pair = |control: &Control| {
            let number = control.number.filter(|number| *number < LOW_BYTE)?;
            all.iter()
                .map(|(other, _)| other)
                .find(|other| {
                    (other.message, other.channel, other.number)
                        == (control.message, control.channel, Some(number + LOW_BYTE))
                })
                .filter(|_| control.message == "cc")
        };
        let (control, net) = all
            .iter()
            .filter_map(|heard| travel(heard).map(|(net, detour)| (&heard.0, net, detour)))
            // A very fast move can send a low byte that looks as straight as
            // the high one, so the one with a low byte of its own goes first.
            .min_by(|a, b| {
                let alone = |control| pair(control).is_none();
                alone(a.0).cmp(&alone(b.0)).then(a.2.total_cmp(&b.2))
            })
            .map(|(control, net, _)| (control.clone(), net))?;
        let fine = pair(&control).or_else(|| self.partner(&control, &all));
        let fine_first = fine.is_some_and(|fine| {
            let mut bytes = self.heard.iter().filter_map(|message| match message {
                MidiMessage::Control { channel, number, .. } if channel + 1 == control.channel => {
                    [control.number, fine.number].contains(&Some(*number)).then_some(*number)
                }
                _ => None,
            });
            // Both ends have to agree. The standard is the high byte first.
            bytes.next() == fine.number && bytes.next_back() == control.number
        });
        Some(Control {
            fine: fine.and_then(|fine| fine.number),
            fine_first,
            invert: net < 0.0,
            ..control
        })
    }

    /// The low byte of a fader that does not follow the standard: a cc on the
    /// same channel that comes about as often, each time beside it.
    fn partner<'a>(&self, control: &Control, all: &'a [(Control, Vec<u16>)]) -> Option<&'a Control> {
        if control.message != "cc" {
            return None;
        }
        let count = all.iter().find(|(known, _)| known == control)?.1.len();
        let number = |message: &MidiMessage| match message {
            MidiMessage::Control { channel, number, .. } if channel + 1 == control.channel => Some(*number),
            _ => None,
        };
        all.iter()
            .map(|(other, _)| other)
            .filter(|other| other.message == "cc" && other.channel == control.channel && *other != control)
            .find(|other| {
                let beside = self
                    .heard
                    .windows(2)
                    .filter(|two| number(&two[0]) == control.number && number(&two[1]) == other.number)
                    .count();
                count >= 4 && beside * 10 >= count * 8
            })
    }

    /// The wheel that sent the most, and the steps it made clockwise.
    fn wheel(&self) -> Option<(Control, i32)> {
        let (control, values) = self
            .controls()
            .into_iter()
            .filter(|(control, _)| control.message == "cc")
            .max_by_key(|(_, values)| values.len())?;
        let values: Vec<u8> = values.iter().map(|value| *value as u8).collect();
        // One way counts from 64, the other from 0 and back from 128. Near 64
        // is the first: no hand turns 32 steps between two messages all along.
        let near = values.iter().filter(|value| (32..=96).contains(*value)).count();
        let (name, count): (_, fn(u8) -> i32) = if near * 2 > values.len() {
            ("center", centered_ticks)
        } else {
            ("offset", relative_ticks)
        };
        let ticks: i32 = values.iter().map(|value| count(*value)).sum();
        (ticks != 0).then_some((
            Control {
                ticks: Some(name),
                back: ticks < 0,
                ..control
            },
            ticks,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MapFile;

    fn note(channel: u8, note: u8, velocity: u8) -> MidiMessage {
        MidiMessage::Note { channel: channel - 1, note, velocity }
    }

    fn cc(channel: u8, number: u8, value: u8) -> MidiMessage {
        MidiMessage::Control { channel: channel - 1, number, value }
    }

    fn learn(kind: Kind, messages: impl IntoIterator<Item = MidiMessage>) -> Learn {
        let mut learn = Learn::new(kind, vec![(1, 63)]);
        messages.into_iter().for_each(|message| learn.hear(message));
        learn
    }

    fn row(kind: Kind, messages: impl IntoIterator<Item = MidiMessage>) -> Option<Row> {
        let mut row = Row::default();
        learn(kind, messages).found()?.fill(&mut row);
        Some(row)
    }

    /// The messages of a 14-bit fader that goes from one end to the other.
    fn sweep(from: u16, to: u16, step: u16) -> Vec<(u8, u8)> {
        let mut at = from;
        let mut out = vec![];
        while at != to {
            at = if to > at { to.min(at.saturating_add(step)) } else { to.max(at.saturating_sub(step)) };
            out.push(((at >> 7) as u8, (at & 127) as u8));
        }
        out
    }

    /// Every control of the FLX4, moved as the screen will ask for it, gives
    /// the row we wrote by hand.
    #[test]
    fn every_control_of_the_flx4_is_found() {
        let file = MapFile::parse(include_str!("../../../mappings/ddj-flx4.toml")).unwrap();
        for known in &file.input {
            let (channel, number) = (known.channel, known.number.unwrap());
            let kind = Kind::of(&known.action).unwrap();
            let messages: Vec<MidiMessage> = match kind {
                Kind::Button => vec![note(channel, number, 127), note(channel, number, 0)],
                Kind::Switch => vec![note(9, 9, 0), note(channel, number, 127)],
                Kind::Fader => sweep(0, 16383, 97)
                    .into_iter()
                    .flat_map(|(high, low)| {
                        [Some(cc(channel, number, high)), known.fine.map(|fine| cc(channel, fine, low))]
                    })
                    .flatten()
                    .collect(),
                Kind::Wheel => {
                    let step = if known.ticks.as_deref() == Some("center") { 65 } else { 1 };
                    vec![cc(channel, number, step); 12]
                }
            };
            let mut learn = Learn::new(kind, vec![]);
            messages.into_iter().for_each(|message| learn.hear(message));
            let mut found = known.clone();
            learn.found().unwrap_or_else(|| panic!("{known:?}")).fill(&mut found);
            // A wheel that counts from 0 may leave that out.
            found.ticks = found.ticks.filter(|ticks| known.ticks.is_some() || ticks != "offset");
            assert_eq!(&found, known);
        }
    }

    #[test]
    fn a_button_is_known_at_its_release() {
        assert_eq!(row(Kind::Button, [note(1, 11, 127)]), None);
        let found = row(Kind::Button, [note(1, 11, 127), note(1, 11, 0)]).unwrap();
        assert_eq!((found.message.as_str(), found.channel, found.number), ("note", 1, Some(11)));
        let found = row(Kind::Button, [cc(3, 20, 127), cc(3, 20, 0)]).unwrap();
        assert_eq!((found.message.as_str(), found.channel, found.number), ("cc", 3, Some(20)));
    }

    #[test]
    fn a_held_shift_a_brushed_knob_and_pressure_are_not_the_button() {
        let found = row(
            Kind::Button,
            [
                note(1, 63, 127),
                cc(1, 7, 2),
                cc(1, 7, 1),
                cc(1, 7, 0),
                note(1, 30, 90),
                cc(1, 30, 127),
                cc(1, 30, 0),
                note(1, 63, 0),
                note(1, 30, 0),
            ],
        )
        .unwrap();
        assert_eq!((found.message.as_str(), found.number), ("note", Some(30)));
    }

    #[test]
    fn the_same_button_with_shift_is_told_from_one_that_changes_its_number() {
        let press = |number| learn(Kind::Button, [note(1, number, 127), note(1, number, 0)]).found().unwrap();
        assert!(press(5).is(&press(5)));
        assert!(!press(54).is(&press(103)));
    }

    #[test]
    fn a_switch_is_the_position_it_stays_in() {
        let moved = [note(5, 16, 127), note(5, 16, 0), note(6, 17, 127)];
        let found = row(Kind::Switch, moved).unwrap();
        assert_eq!((found.channel, found.number), (6, Some(17)));
        assert_eq!(row(Kind::Switch, [note(5, 16, 127), note(5, 16, 0)]), None);
    }

    #[test]
    fn a_fader_tells_its_direction_and_needs_a_real_move() {
        let up = row(Kind::Fader, (0..=127).map(|value| cc(1, 40, value))).unwrap();
        assert_eq!((up.number, up.fine, up.invert), (Some(40), None, false));
        let down = row(Kind::Fader, (0..=127).rev().map(|value| cc(1, 40, value))).unwrap();
        assert!(down.invert);
        assert_eq!(row(Kind::Fader, (0..40).map(|value| cc(1, 40, value))), None);
        let bend = |value| MidiMessage::Bend { channel: 1, value };
        let bent = row(Kind::Fader, (0..=127).map(|step| bend(step * 129))).unwrap();
        assert_eq!((bent.message.as_str(), bent.channel, bent.number), ("bend", 2, None));
    }

    #[test]
    fn the_two_bytes_of_a_fader_are_found_in_any_order_and_speed() {
        for step in [1, 40, 300, 1500, 4000] {
            for (from, to) in [(0, 16383), (16383, 0)] {
                let sent = |number: u8, fine: u8, first: bool| {
                    let messages = sweep(from, to, step).into_iter().flat_map(move |(high, low)| {
                        let (high, low) = (cc(1, number, high), cc(1, fine, low));
                        if first { [low, high] } else { [high, low] }
                    });
                    let found = row(Kind::Fader, messages).unwrap();
                    (found.number, found.fine, found.fine_first, found.invert)
                };
                let back = from > to;
                assert_eq!(sent(19, 51, false), (Some(19), Some(51), false, back), "step {step}");
                assert_eq!(sent(19, 51, true), (Some(19), Some(51), true, back), "step {step}");
                // Without the standard number it has to be a move with some steps.
                if step <= 300 {
                    assert_eq!(sent(70, 90, false), (Some(70), Some(90), false, back), "step {step}");
                }
            }
        }
    }

    #[test]
    fn a_wheel_tells_how_it_counts_which_way_and_how_far() {
        let turn = |value, times| learn(Kind::Wheel, vec![cc(2, 34, value); times]);
        let found = |value| {
            let mut row = Row::default();
            turn(value, 9).found().unwrap().fill(&mut row);
            (row.ticks.unwrap(), row.sign)
        };
        assert_eq!(found(66), ("center".into(), None));
        assert_eq!(found(62), ("center".into(), Some(-1)));
        assert_eq!(found(2), ("offset".into(), None));
        assert_eq!(found(126), ("offset".into(), Some(-1)));
        assert_eq!(turn(65, 720).steps(), Some(720));
        assert_eq!(turn(126, 300).steps(), Some(600));
    }

    #[test]
    fn the_places_of_a_button_stay_when_it_moves_to_another_control() {
        let mut row = Row { action: "fx-beats".into(), sign: Some(-1), ..Row::default() };
        learn(Kind::Button, [note(1, 5, 127), note(1, 5, 0)]).found().unwrap().fill(&mut row);
        assert_eq!(row.sign, Some(-1));
    }
}
