//! The config file. Every key has a default, so a missing file or a missing
//! key mixes the same as a new install.
//!
//! This is the start of roadmap block 18. It holds the keys that exist so far.
//! A key the host does not know is refused with its name, so a typo does not
//! silently fall back to the default.
//!
//! ```toml
//! [library]
//! # Seconds a track has to be heard on the main output before it counts as played.
//! played_after_seconds = 30
//! # Where the audio of a rekordbox stick is copied to, in a folder per stick.
//! # Left out, it is `DJ Imports` in your music folder.
//! imports = 'D:\Music\DJ Imports'
//!
//! [deck]
//! # A track with no stored main cue waits on its first sound.
//! auto_cue = true
//! # The level, in dB below full scale, that counts as sound. Pioneer's
//! # players offer -36 to -78 in steps of 6, and ship at -60.
//! auto_cue_db = -60
//! # A main or hot cue set this close to a beat, and an auto cue this close, go on
//! # the beat. 0 keeps the exact playhead.
//! cue_snap_ms = 50
//! # A deck that plays refuses another track. The settings strip switches it.
//! load_lock = true
//!
//! [mixer]
//! # Whether the crossfader is in the mix when the app starts. Off holds both
//! # decks at the level of a centred crossfader. The settings strip switches it.
//! crossfader = true
//! # Bring every track to the same loudness. The settings strip switches it.
//! auto_gain = true
//! # That loudness, in LUFS. Club tracks are made at about -8, so most are
//! # turned down, which leaves room for two at once.
//! auto_gain_lufs = -11
//!
//! [effects]
//! # How much of each echo comes back in the next one, 0 to 0.9. Lower is a
//! # shorter tail: 0.3 loses 10 dB per repeat, 0.4 loses 8, 0.6 loses 4.
//! echo_feedback = 0.4
//! # How loud the noise on the CFX knobs is, in dB against a track at
//! # auto_gain_lufs. -40 to 0. TRIM and the channel fader work on it too.
//! noise_db = -10
//! ```

use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::HostError;

pub const DEFAULT_PATH: &str = "dj.toml";

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub library: LibraryConfig,
    pub deck: DeckConfig,
    pub mixer: MixerConfig,
    pub effects: EffectsConfig,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LibraryConfig {
    /// Audible playback on the main output, in seconds, before a track is
    /// marked played and logged in the history.
    pub played_after_seconds: f64,
    /// The folder a stick's audio is copied into. `None` is `DJ Imports` in
    /// the music folder.
    pub imports: Option<PathBuf>,
}

impl LibraryConfig {
    /// The folder a stick's audio is copied into. `None` when the config
    /// names none and there is no home folder to find the music folder in.
    pub fn imports_folder(&self) -> Option<PathBuf> {
        self.imports.clone().or_else(|| {
            let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))?;
            Some(Path::new(&home).join("Music").join("DJ Imports"))
        })
    }
}

impl Default for LibraryConfig {
    fn default() -> Self {
        Self {
            played_after_seconds: 30.0,
            imports: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DeckConfig {
    /// Put the main cue on the first sound of a track that has none stored.
    pub auto_cue: bool,
    /// A sample at or above this level, in dBFS, is the first sound.
    pub auto_cue_db: f64,
    /// Milliseconds. A main or hot cue set, or a first sound found, this close to a
    /// beat of the grid is stored on that beat. 0 turns the snap off.
    pub cue_snap_ms: f64,
    /// Whether a deck that plays refuses another track, at the start.
    pub load_lock: bool,
}

impl Default for DeckConfig {
    fn default() -> Self {
        Self {
            auto_cue: true,
            auto_cue_db: -60.0,
            cue_snap_ms: 50.0,
            load_lock: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MixerConfig {
    /// Whether the crossfader is in the mix at the start.
    pub crossfader: bool,
    /// Whether tracks are brought to one loudness at the start.
    pub auto_gain: bool,
    /// The loudness auto gain aims for, in LUFS.
    pub auto_gain_lufs: f64,
}

impl Default for MixerConfig {
    fn default() -> Self {
        Self {
            crossfader: true,
            auto_gain: true,
            auto_gain_lufs: -11.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EffectsConfig {
    /// How much of each repeat of Low Cut Echo comes back in the next one.
    pub echo_feedback: f64,
    /// Loudness of the noise on the channel knob, against `auto_gain_lufs`.
    pub noise_db: f64,
}

impl Default for EffectsConfig {
    fn default() -> Self {
        Self {
            echo_feedback: 0.4,
            noise_db: -10.0,
        }
    }
}

impl DeckConfig {
    /// The auto-cue level as a linear sample value, or `None` when auto cue is off.
    /// The cue snap in seconds.
    pub fn cue_snap_seconds(&self) -> f64 {
        self.cue_snap_ms / 1000.0
    }

    pub fn auto_cue_level(&self) -> Option<f32> {
        self.auto_cue
            .then(|| 10f64.powf(self.auto_cue_db / 20.0) as f32)
    }
}

impl Config {
    pub fn parse(text: &str) -> Result<Self, HostError> {
        let config: Config =
            toml::from_str(text).map_err(|err| HostError::Usage(format!("config: {err}")))?;
        let seconds = config.library.played_after_seconds;
        if !seconds.is_finite() || seconds < 0.0 {
            return Err(HostError::Usage(format!(
                "config: library.played_after_seconds has to be 0 or more, got {seconds}"
            )));
        }
        let level = config.deck.auto_cue_db;
        if !level.is_finite() || !(-120.0..=0.0).contains(&level) {
            return Err(HostError::Usage(format!(
                "config: deck.auto_cue_db has to be between -120 and 0, got {level}"
            )));
        }
        let snap = config.deck.cue_snap_ms;
        if !snap.is_finite() || !(0.0..=500.0).contains(&snap) {
            return Err(HostError::Usage(format!(
                "config: deck.cue_snap_ms has to be between 0 and 500, got {snap}"
            )));
        }
        if let Some(folder) = &config.library.imports {
            if !folder.is_absolute() {
                return Err(HostError::Usage(format!(
                    "config: library.imports has to be a full path, got {}",
                    folder.display()
                )));
            }
        }
        let lufs = config.mixer.auto_gain_lufs;
        if !(-30.0..=0.0).contains(&lufs) {
            return Err(HostError::Usage(format!(
                "config: mixer.auto_gain_lufs has to be between -30 and 0, got {lufs}"
            )));
        }
        let feedback = config.effects.echo_feedback;
        if !(0.0..=0.9).contains(&feedback) {
            return Err(HostError::Usage(format!(
                "config: effects.echo_feedback has to be between 0 and 0.9, got {feedback}"
            )));
        }
        let noise = config.effects.noise_db;
        if !(-40.0..=0.0).contains(&noise) {
            return Err(HostError::Usage(format!(
                "config: effects.noise_db has to be between -40 and 0, got {noise}"
            )));
        }
        Ok(config)
    }

    /// The file at `path`, or the defaults when there is no file there.
    pub fn load(path: &Path) -> Result<Self, HostError> {
        match std::fs::read_to_string(path) {
            Ok(text) => Self::parse(&text),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(err) => Err(HostError::Usage(format!("{}: {err}", path.display()))),
        }
    }
}

pub fn config_path(flag: Option<PathBuf>) -> PathBuf {
    flag.unwrap_or_else(|| PathBuf::from(DEFAULT_PATH))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_file_is_the_defaults() {
        assert_eq!(Config::parse("").unwrap(), Config::default());
        assert_eq!(Config::default().library.played_after_seconds, 30.0);
    }

    #[test]
    fn the_played_threshold_is_read_and_checked() {
        let config = Config::parse("[library]\nplayed_after_seconds = 45\n").unwrap();
        assert_eq!(config.library.played_after_seconds, 45.0);
        assert!(Config::parse("[library]\nplayed_after_seconds = -1\n").is_err());
        assert!(Config::parse("[library]\nplayed_after = 4\n").is_err());
    }

    #[test]
    fn the_imports_folder_is_in_the_music_folder_and_can_be_moved() {
        let folder = Config::default().library.imports_folder().unwrap();
        assert!(folder.ends_with("Music/DJ Imports"));
        let there = std::env::temp_dir();
        let text = format!("[library]\nimports = '{}'\n", there.display());
        assert_eq!(Config::parse(&text).unwrap().library.imports_folder(), Some(there));
        assert!(Config::parse("[library]\nimports = 'imports'\n").is_err());
    }

    #[test]
    fn auto_cue_is_on_at_minus_60_and_can_be_moved_or_turned_off() {
        let level = Config::default().deck.auto_cue_level().unwrap();
        assert!((level - 0.001).abs() < 1e-7);
        let config = Config::parse("[deck]\nauto_cue_db = -36\n").unwrap();
        assert!((config.deck.auto_cue_level().unwrap() - 0.015_848_932).abs() < 1e-6);
        let off = Config::parse("[deck]\nauto_cue = false\n").unwrap();
        assert_eq!(off.deck.auto_cue_level(), None);
        assert!(Config::parse("[deck]\nauto_cue_db = 6\n").is_err());
    }

    #[test]
    fn the_cue_snap_is_50_ms_and_can_be_moved_or_turned_off() {
        assert!((Config::default().deck.cue_snap_seconds() - 0.05).abs() < 1e-12);
        let config = Config::parse("[deck]\ncue_snap_ms = 20\n").unwrap();
        assert!((config.deck.cue_snap_seconds() - 0.02).abs() < 1e-12);
        let off = Config::parse("[deck]\ncue_snap_ms = 0\n").unwrap();
        assert_eq!(off.deck.cue_snap_seconds(), 0.0);
        assert!(Config::parse("[deck]\ncue_snap_ms = -1\n").is_err());
        assert!(Config::parse("[deck]\ncue_snap_ms = 900\n").is_err());
    }

    #[test]
    fn the_load_lock_is_on_and_can_start_off() {
        assert!(Config::default().deck.load_lock);
        let off = Config::parse("[deck]\nload_lock = false\n").unwrap();
        assert!(!off.deck.load_lock);
    }

    #[test]
    fn the_crossfader_is_on_and_can_start_off() {
        assert!(Config::default().mixer.crossfader);
        let off = Config::parse("[mixer]\ncrossfader = false\n").unwrap();
        assert!(!off.mixer.crossfader);
    }

    #[test]
    fn auto_gain_is_on_at_minus_11_and_can_be_moved_or_turned_off() {
        assert!(Config::default().mixer.auto_gain);
        assert_eq!(Config::default().mixer.auto_gain_lufs, -11.0);
        let config = Config::parse("[mixer]\nauto_gain = false\nauto_gain_lufs = -14\n").unwrap();
        assert!(!config.mixer.auto_gain);
        assert_eq!(config.mixer.auto_gain_lufs, -14.0);
        assert!(Config::parse("[mixer]\nauto_gain_lufs = 3\n").is_err());
        assert!(Config::parse("[mixer]\nauto_gain_lufs = nan\n").is_err());
    }

    #[test]
    fn the_echo_feedback_is_read_and_checked() {
        assert_eq!(Config::default().effects.echo_feedback, 0.4);
        let config = Config::parse("[effects]\necho_feedback = 0.3\n").unwrap();
        assert_eq!(config.effects.echo_feedback, 0.3);
        assert!(Config::parse("[effects]\necho_feedback = 1\n").is_err());
        assert!(Config::parse("[effects]\necho_feedback = -0.1\n").is_err());
        assert!(Config::parse("[effects]\necho_feedback = nan\n").is_err());
    }

    #[test]
    fn the_noise_level_is_read_and_checked() {
        assert_eq!(Config::default().effects.noise_db, -10.0);
        let config = Config::parse("[effects]\nnoise_db = -6\n").unwrap();
        assert_eq!(config.effects.noise_db, -6.0);
        for wrong in ["1", "-41", "nan"] {
            assert!(Config::parse(&format!("[effects]\nnoise_db = {wrong}\n")).is_err());
        }
    }

    #[test]
    fn a_missing_file_is_the_defaults() {
        let path = std::env::temp_dir().join("dj-no-such-config.toml");
        assert_eq!(Config::load(&path).unwrap(), Config::default());
    }
}
