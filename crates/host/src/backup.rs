//! Copies of the catalogue, in `backups` beside it.
//!
//! One a day, made when the host starts, and one before an upgrade changes the
//! file. The oldest go. Only files with the exact names made here are removed.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use dj_library::Library;

const DAYS: usize = 5;
const UPGRADES: usize = 3;

/// Today's copy, unless there is one. Slow on a large catalogue, so not for a
/// thread that somebody waits for. Writing goes on meanwhile.
pub(crate) fn daily(db: &Path) -> Result<Option<PathBuf>, String> {
    let to = place(db, &format!("{}.sqlite", today()))?;
    if to.exists() {
        return Ok(None);
    }
    copy(db, &to)?;
    prune(db);
    Ok(Some(to))
}

/// The file as it is at `version`, before it is changed.
pub(crate) fn before_upgrade(db: &Path, version: i64) -> Result<PathBuf, String> {
    let to = place(db, &format!("{} version {version}.sqlite", today()))?;
    if !to.exists() {
        copy(db, &to)?;
        prune(db);
    }
    Ok(to)
}

/// A whole copy or none: it gets its name once it is complete.
pub(crate) fn copy(db: &Path, to: &Path) -> Result<(), String> {
    let text = |err: std::io::Error| err.to_string();
    if let Some(folder) = to.parent() {
        fs::create_dir_all(folder).map_err(text)?;
    }
    let part = to.with_extension("part");
    match fs::remove_file(&part) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => return Err(text(err)),
        _ => {}
    }
    let copied = Library::copy_file(db, &part)
        .map_err(|err| err.to_string())
        .and_then(|()| {
            fs::File::options().write(true).open(&part).and_then(|file| file.sync_all()).map_err(text)?;
            fs::rename(&part, to).map_err(text)
        });
    if copied.is_err() {
        let _ = fs::remove_file(&part);
    }
    copied
}

fn stem(db: &Path) -> Option<String> {
    Some(db.file_stem()?.to_str()?.to_string())
}

fn place(db: &Path, name: &str) -> Result<PathBuf, String> {
    let stem = stem(db).ok_or("the catalogue has no name")?;
    Ok(db.with_file_name("backups").join(format!("{stem} {name}")))
}

fn prune(db: &Path) {
    let Some(stem) = stem(db) else { return };
    let Ok(entries) = fs::read_dir(db.with_file_name("backups")) else {
        return;
    };
    let names = entries
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect();
    for name in surplus(&stem, names) {
        let _ = fs::remove_file(db.with_file_name("backups").join(name));
    }
}

/// The copies that are too old to keep. The date is in the name, so the names
/// sort by age.
fn surplus(stem: &str, mut names: Vec<String>) -> Vec<String> {
    names.sort_by(|a, b| b.cmp(a));
    let (mut days, mut upgrades) = (0, 0);
    names.retain(|name| {
        let Some(rest) = name
            .strip_prefix(stem)
            .and_then(|rest| rest.strip_prefix(' '))
            .and_then(|rest| rest.strip_suffix(".sqlite"))
        else {
            return false;
        };
        let Some((date, rest)) = rest.split_at_checked(10) else {
            return false;
        };
        let dated = date.bytes().enumerate().all(|(at, byte)| match at {
            4 | 7 => byte == b'-',
            _ => byte.is_ascii_digit(),
        });
        if !dated {
            return false;
        }
        let version = rest.strip_prefix(" version ");
        if rest.is_empty() {
            days += 1;
            days > DAYS
        } else if version.is_some_and(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit())) {
            upgrades += 1;
            upgrades > UPGRADES
        } else {
            false
        }
    });
    names
}

/// `2026-12-29`, in universal time.
fn today() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    date((seconds / 86_400) as i64)
}

/// The calendar date `days` after 1 January 1970. Years are counted from
/// March, so a leap day is the last day of one.
fn date(days: i64) -> String {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let day = days.rem_euclid(146_097);
    let year = (day - day / 1_460 + day / 36_524 - day / 146_096) / 365;
    let in_year = day - (365 * year + year / 4 - year / 100);
    let shifted = (5 * in_year + 2) / 153;
    let month = if shifted < 10 { shifted + 3 } else { shifted - 9 };
    let year = year + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{:02}", in_year - (153 * shifted + 2) / 5 + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_day_number_is_its_date() {
        for (days, text) in [
            (0, "1970-01-01"),
            (11_016, "2000-02-29"),
            (20_453, "2025-12-31"),
            (20_454, "2026-01-01"),
            (20_816, "2026-12-29"),
        ] {
            assert_eq!(date(days), text);
        }
    }

    #[test]
    fn only_the_oldest_of_our_own_copies_go() {
        let mut names: Vec<String> = (1..=7).map(|day| format!("dj-library 2026-12-0{day}.sqlite")).collect();
        names.extend((1..=4).map(|v| format!("dj-library 2026-11-0{v} version {v}.sqlite")));
        let others = [
            "dj-library.before-v3.sqlite",
            "dj-library 2020-01-01 by hand.sqlite",
            "dj-library 2020-01-01.part",
            "dj-library mine.sqlite",
            "other 2020-01-01.sqlite",
        ];
        names.extend(others.map(String::from));
        let mut gone = surplus("dj-library", names);
        gone.sort();
        assert_eq!(
            gone,
            [
                "dj-library 2026-11-01 version 1.sqlite",
                "dj-library 2026-12-01.sqlite",
                "dj-library 2026-12-02.sqlite",
            ]
        );
    }

    #[test]
    fn a_copy_holds_what_is_still_in_the_log_and_is_made_once_a_day() {
        let dir = std::env::temp_dir().join(format!("dj-backup-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let db = dir.join("dj-library.sqlite");
        let mut library = Library::open(&db).unwrap();
        library.create_playlist("tonight").unwrap();
        // The catalogue is still open, so the playlist is only in the log.
        let made = daily(&db).unwrap().expect("a copy");
        assert_eq!(made.parent(), Some(dir.join("backups").as_path()));
        assert_eq!(daily(&db).unwrap(), None);
        let mut copy = Library::open(&made).unwrap();
        assert!(copy.create_playlist("tonight").is_err(), "it is in the copy");
        assert!(before_upgrade(&db, 7).unwrap().is_file());
        drop((library, copy));
        fs::remove_dir_all(&dir).unwrap();
    }
}
