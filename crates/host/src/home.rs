//! The folder with the catalogue and the settings.
//!
//! It is `DJ Library` in the music folder, beside `DJ Imports`, wherever the
//! host is started from. Up to December 2026 both files were in the folder the
//! host started from. They are copied from there once, and the old ones stay.

use std::path::{Path, PathBuf};

pub(crate) const CATALOGUE: &str = "dj-library.sqlite";
pub(crate) const SETTINGS: &str = "dj.toml";

/// The settings file with its comments, for a new install.
const NEW_SETTINGS: &str = include_str!("../../../dj.toml");

/// The user's music folder.
pub(crate) fn music() -> Option<PathBuf> {
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))?;
    Some(Path::new(&home).join("Music"))
}

/// A file in the folder. Without a home folder it is the working directory.
pub(crate) fn file(name: &str) -> PathBuf {
    music().map_or_else(|| PathBuf::from(name), |music| music.join("DJ Library").join(name))
}

/// Before the catalogue is opened. Only the one in the fixed folder is filled
/// in: a file the user named is left alone. After an error the host must not go
/// on, because it would make an empty catalogue there, and the old one would
/// never be copied.
pub(crate) fn bring_catalogue(db: &Path) -> Result<(), String> {
    if db != file(CATALOGUE) {
        return Ok(());
    }
    bring_from(Path::new(CATALOGUE), db)
}

fn bring_from(old: &Path, db: &Path) -> Result<(), String> {
    if db.exists() {
        return Ok(());
    }
    if let Some(folder) = db.parent() {
        std::fs::create_dir_all(folder).map_err(|err| format!("{}: {err}", folder.display()))?;
    }
    if !old.is_file() {
        return Ok(());
    }
    crate::backup::copy(old, db)
        .map_err(|err| format!("the catalogue in this folder was not copied to {}: {err}", db.display()))?;
    println!(
        "The catalogue is now {}. The old one, {CATALOGUE} in this folder, is not used any more.",
        db.display()
    );
    Ok(())
}

/// Before the settings are read, the same way.
pub(crate) fn bring_settings(path: &Path) {
    if path != file(SETTINGS) || path.exists() {
        return;
    }
    let text = std::fs::read_to_string(SETTINGS).unwrap_or_else(|_| NEW_SETTINGS.into());
    let made = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(path, text));
    if let Err(err) = made {
        eprintln!("{}: {err}", path.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dj_library::Library;

    #[test]
    fn the_old_catalogue_is_copied_once_and_stays() {
        let dir = std::env::temp_dir().join(format!("dj-home-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (old, new) = (dir.join(CATALOGUE), dir.join("fixed").join(CATALOGUE));
        Library::open(&old).unwrap().create_playlist("first").unwrap();
        bring_from(&old, &new).unwrap();
        assert!(old.is_file());
        assert!(Library::open(&new).unwrap().create_playlist("first").is_err());
        Library::open(&old).unwrap().create_playlist("second").unwrap();
        bring_from(&old, &new).unwrap();
        assert!(Library::open(&new).unwrap().create_playlist("second").is_ok(), "not copied again");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_catalogue_that_cannot_be_copied_leaves_no_empty_one() {
        let dir = std::env::temp_dir().join(format!("dj-home-broken-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (old, new) = (dir.join(CATALOGUE), dir.join("fixed").join(CATALOGUE));
        std::fs::write(&old, "not a database, and long enough to be read as one".repeat(100)).unwrap();
        assert!(bring_from(&old, &new).is_err());
        assert!(!new.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_new_install_gets_settings_that_are_read() {
        crate::config::Config::parse(NEW_SETTINGS).unwrap();
    }
}
