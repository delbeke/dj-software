//! A mapping file as it is written: text, before anything is checked.
//!
//! [`crate::Map`] is the checked form that runs. This one can be read, changed
//! row by row, and written back. Channels, decks, and slots count from 1.
//! Comments in the text are not kept.

use std::path::Path;

use serde::{Deserialize, Serialize};

const HEADER: &str = "\
# A controller mapping. One file is one device. It works in the folder
# \"Controllers\", beside the settings, and can be shared as it is.
# What a row can hold is explained in the mapping of the DDJ-FLX4:
# https://github.com/delbeke/dj-software/blob/master/mappings/ddj-flx4.toml

";

fn no(value: &bool) -> bool {
    !value
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MapFile {
    pub name: String,
    /// Part of the name of the MIDI port.
    #[serde(rename = "match")]
    pub port: String,
    /// The pad mode the controller is in when it powers up.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pad_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hello: Vec<u8>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub input: Vec<Row>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub light: Vec<LightRow>,
}

/// One control and what it does.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Row {
    /// `note`, `cc`, or `bend`.
    pub message: String,
    pub channel: u8,
    /// Note or controller number. Pitch bend has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deck: Option<u8>,
    pub action: String,
    /// Only while the shift button of this deck is held, for a controller that
    /// sends the same number with and without shift.
    #[serde(default, skip_serializing_if = "no")]
    pub shift: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edge: Option<String>,
    #[serde(default, skip_serializing_if = "no")]
    pub invert: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<f64>,
    /// Jog ticks in one full turn of the wheel. Omitted means 720.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steps: Option<f64>,
    /// Multiplier for `scale` while shift is held. Omitted means `1`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fast: Option<f64>,
    /// The shifted copy of a platter touch or turn, for controllers that
    /// shift in hardware.
    #[serde(default, skip_serializing_if = "no")]
    pub search: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sign: Option<i32>,
    /// `offset` or `center`. Jog wheels that step away from 64 use `center`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticks: Option<String>,
    /// Controller number of the low byte, when the fader sends two messages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fine: Option<u8>,
    /// The low byte is sent before the high one.
    #[serde(default, skip_serializing_if = "no")]
    pub fine_first: bool,
    /// Hot-cue pad, numbered from 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot: Option<u8>,
    /// Loop length or jump distance, in beats.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub beats: Option<f64>,
    /// `low`, `mid`, or `high`, for an EQ knob.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub band: Option<String>,
    /// The pad mode a pad-mode button selects. Any name; a light row uses
    /// the same name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
}

/// One light and what it shows.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LightRow {
    /// `note` or `cc`. Omitted, a level meter is a cc and the rest are notes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    pub channel: u8,
    pub number: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deck: Option<u8>,
    pub show: String,
    /// The value for lit, which is a colour on some controllers. Omitted
    /// means 127. A level meter has it at full scale.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<u8>,
    /// The value for dark while the app runs. Omitted means 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub off: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub beats: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
}

impl MapFile {
    pub fn parse(text: &str) -> Result<Self, String> {
        toml::from_str(text.trim_start_matches('\u{feff}')).map_err(|err| err.to_string())
    }

    pub fn to_text(&self) -> Result<String, String> {
        let body = toml::to_string(self).map_err(|err| err.to_string())?;
        Ok(format!("{HEADER}{body}"))
    }

    /// Write the file whole or not at all, so the app never reads half of it. A
    /// file that would not run is refused, and the one on disk stays.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        crate::Map::from_file(self.clone())?;
        let text = self.to_text()?;
        let fresh = path.with_extension("toml.new");
        std::fs::write(&fresh, text)
            .and_then(|()| std::fs::rename(&fresh, path))
            .map_err(|err| {
                let _ = std::fs::remove_file(&fresh);
                format!("{}: {err}", path.display())
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Map;

    const FLX4: &str = include_str!("../../../mappings/ddj-flx4.toml");

    #[test]
    fn a_file_that_is_written_reads_back_the_same() {
        let file = MapFile::parse(FLX4).unwrap();
        let text = file.to_text().unwrap();
        assert_eq!(MapFile::parse(&text).unwrap(), file);
        assert_eq!(Map::parse(&text), Map::parse(FLX4));
        assert!(!text.contains("false"), "what is not set is left out");
    }

    #[test]
    fn a_save_replaces_the_file_and_refuses_one_that_does_not_run() {
        let dir = std::env::temp_dir().join(format!("dj-mapfile-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("one.toml");
        let mut file = MapFile::parse(FLX4).unwrap();
        file.save(&path).unwrap();
        file.name = "Mine".into();
        file.save(&path).unwrap();
        let read = || MapFile::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(read(), file);
        let good = file.clone();
        file.input[0].action = "fly".into();
        assert!(file.save(&path).is_err());
        assert_eq!(read(), good);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "nothing is left beside it");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
