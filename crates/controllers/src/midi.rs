//! Short MIDI messages. Running status is not accepted: a controller packet
//! carries its own status byte.

/// One note, control change, or pitch bend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MidiMessage {
    /// `velocity` 0 is a release, including a note-on sent with velocity 0.
    Note {
        channel: u8,
        note: u8,
        velocity: u8,
    },
    Control {
        channel: u8,
        number: u8,
        value: u8,
    },
    /// 14 bits in one message. Some controllers send a fader this way.
    Bend { channel: u8, value: u16 },
}

impl MidiMessage {
    pub fn channel(self) -> u8 {
        match self {
            MidiMessage::Note { channel, .. }
            | MidiMessage::Control { channel, .. }
            | MidiMessage::Bend { channel, .. } => channel,
        }
    }

    /// Note number or controller number. Pitch bend has none, and says 0.
    pub fn number(self) -> u8 {
        match self {
            MidiMessage::Note { note, .. } => note,
            MidiMessage::Control { number, .. } => number,
            MidiMessage::Bend { .. } => 0,
        }
    }
}

/// Read one voice message. System messages and short buffers are ignored.
pub fn parse_midi(bytes: &[u8]) -> Option<MidiMessage> {
    let status = *bytes.first()?;
    let kind = status & 0xF0;
    let channel = status & 0x0F;
    match kind {
        0x80 => Some(MidiMessage::Note {
            channel,
            note: *bytes.get(1)?,
            velocity: 0,
        }),
        0x90 => Some(MidiMessage::Note {
            channel,
            note: *bytes.get(1)?,
            velocity: *bytes.get(2)?,
        }),
        0xB0 => Some(MidiMessage::Control {
            channel,
            number: *bytes.get(1)?,
            value: *bytes.get(2)?,
        }),
        0xE0 => Some(MidiMessage::Bend {
            channel,
            value: u16::from(*bytes.get(1)? & 0x7F) | (u16::from(*bytes.get(2)? & 0x7F) << 7),
        }),
        _ => None,
    }
}

/// Steps away from 64. The FLX4 jog sends 65 for one step clockwise and 63
/// for one step the other way. A faster spin sends a value further from 64.
pub fn centered_ticks(value: u8) -> i32 {
    i32::from(value) - 64
}

/// Relative CC: 1..63 is forward, 65..127 is backward, 0 and 64 are still.
pub fn relative_ticks(value: u8) -> i32 {
    if value == 0 || value == 64 {
        0
    } else if value < 64 {
        i32::from(value)
    } else {
        i32::from(value) - 128
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn note_on_and_a_zero_velocity_are_distinguished() {
        let on = parse_midi(&[0x90, 11, 127]).unwrap();
        assert_eq!(
            on,
            MidiMessage::Note {
                channel: 0,
                note: 11,
                velocity: 127
            }
        );
        let off = parse_midi(&[0x90, 11, 0]).unwrap();
        assert!(matches!(off, MidiMessage::Note { velocity: 0, .. }));
        let off = parse_midi(&[0x81, 4, 0]).unwrap();
        assert_eq!(off.channel(), 1);
    }

    #[test]
    fn a_pitch_bend_has_its_low_byte_first() {
        let bend = |low, high| parse_midi(&[0xE2, low, high]);
        assert_eq!(bend(127, 127), Some(MidiMessage::Bend { channel: 2, value: 16383 }));
        assert_eq!(bend(1, 64), Some(MidiMessage::Bend { channel: 2, value: 8193 }));
    }

    #[test]
    fn relative_encoder_signs() {
        assert_eq!(relative_ticks(1), 1);
        assert_eq!(relative_ticks(127), -1);
        assert_eq!(relative_ticks(64), 0);
    }

    #[test]
    fn a_jog_step_is_one_count_either_side_of_64() {
        assert_eq!(centered_ticks(65), 1);
        assert_eq!(centered_ticks(63), -1);
        assert_eq!(centered_ticks(64), 0);
    }
}
