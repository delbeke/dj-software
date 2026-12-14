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
//! ```

use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::HostError;

pub const DEFAULT_PATH: &str = "dj.toml";

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub library: LibraryConfig,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LibraryConfig {
    /// Audible playback on the main output, in seconds, before a track is
    /// marked played and logged in the history.
    pub played_after_seconds: f64,
}

impl Default for LibraryConfig {
    fn default() -> Self {
        Self {
            played_after_seconds: 30.0,
        }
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
    fn a_missing_file_is_the_defaults() {
        let path = std::env::temp_dir().join("dj-no-such-config.toml");
        assert_eq!(Config::load(&path).unwrap(), Config::default());
    }
}
