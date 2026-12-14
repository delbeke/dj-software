//! Walk a library root and attach every audio file.
//!
//! Size and modification time decide whether the file is hashed again. They
//! are not the identity: a match means "this location has not changed since
//! the last scan." A file that is no longer there loses its location. The
//! track stays, with its cues, loops, and grid, so a renamed file is found
//! again by the hash.

use std::path::Path;

use crate::tags::{read_tags, FileFacts};
use crate::{normalize_relative, Error, Library, Result, TrackDraft};

/// What one scan did. A missing file drops its location and keeps the track.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Scan {
    pub added: u64,
    pub updated: u64,
    pub unchanged: u64,
    pub removed: u64,
    pub skipped: u64,
}

impl Library {
    /// Import every audio file under the root. A file that is not audio is
    /// counted as skipped. Tags come from the file. A title that is missing
    /// falls back to the file name.
    pub fn scan(&mut self, root_id: i64) -> Result<Scan> {
        let root = self.root_path(root_id)?;
        let mut files = Vec::new();
        collect_files(Path::new(&root), &mut files)?;
        files.sort();
        let mut report = Scan::default();
        for path in files {
            let relative = match path.strip_prefix(&root) {
                Ok(relative) => relative.to_string_lossy().replace('\\', "/"),
                Err(_) => {
                    report.skipped += 1;
                    continue;
                }
            };
            let Ok(relative) = normalize_relative(&relative) else {
                report.skipped += 1;
                continue;
            };
            let stamp = match crate::file_stamp(&path) {
                Ok(stamp) => stamp,
                Err(Error::Io(_)) => {
                    report.skipped += 1;
                    continue;
                }
                Err(err) => return Err(err),
            };
            if self.location_stamp(root_id, &relative)? == Some(stamp) {
                report.unchanged += 1;
                continue;
            }
            let facts = match read_tags(&path) {
                Ok(facts) => facts,
                Err(Error::NotAudio | Error::EmptyAudio | Error::Io(_)) => {
                    report.skipped += 1;
                    continue;
                }
                Err(err) => return Err(err),
            };
            let existed = self.track_at(root_id, &relative)?.is_some();
            match self.import_facts(root_id, &relative, &path, facts) {
                Ok(_) => {
                    if existed {
                        report.updated += 1;
                    } else {
                        report.added += 1;
                    }
                }
                Err(Error::NotAudio | Error::EmptyAudio | Error::Io(_)) => {
                    report.skipped += 1;
                }
                Err(err) => return Err(err),
            }
        }
        report.removed = self.forget_missing(root_id, &root)?;
        Ok(report)
    }

    /// Read one file's tags and attach it. `relative_path` is inside the root.
    pub fn import_file(&mut self, root_id: i64, relative_path: &str) -> Result<i64> {
        let root = self.root_path(root_id)?;
        let relative = normalize_relative(relative_path)?;
        let path = crate::joined(&root, &relative);
        let facts = read_tags(&path)?;
        self.import_facts(root_id, &relative, &path, facts)
    }

    /// A missing title falls back to the file name.
    fn import_facts(
        &mut self,
        root_id: i64,
        relative: &str,
        path: &Path,
        facts: FileFacts,
    ) -> Result<i64> {
        let title = if facts.title.is_empty() {
            path.file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or("")
                .to_string()
        } else {
            facts.title
        };
        self.import_with(
            root_id,
            relative,
            TrackDraft {
                title: &title,
                artist: &facts.artist,
                album: &facts.album,
                duration_frames: facts.duration_frames,
                sample_rate: facts.sample_rate,
            },
            Some(&facts.extra),
        )
    }

    /// Drop locations in this root whose file is gone.
    ///
    /// The row that goes is the location. The track stays, even when that was
    /// its last copy, so the cues, the loops, and the grid are still there
    /// when the same audio is found again.
    fn forget_missing(&mut self, root_id: i64, root: &str) -> Result<u64> {
        let stored = {
            let mut statement = self
                .conn
                .prepare("SELECT relative_path FROM locations WHERE root_id = ?1")?;
            let rows = statement
                .query_map([root_id], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            rows
        };
        let gone: Vec<String> = stored
            .into_iter()
            .filter(|relative| file_is_gone(&crate::joined(root, relative)))
            .collect();
        if gone.is_empty() {
            return Ok(0);
        }
        let tx = self.conn.transaction()?;
        for relative in &gone {
            tx.execute(
                "DELETE FROM locations WHERE root_id = ?1 AND relative_path = ?2",
                rusqlite::params![root_id, relative],
            )?;
        }
        tx.commit()?;
        Ok(gone.len() as u64)
    }
}

/// The path is not a file we can keep a location for.
///
/// A permission error is not "gone": the scan could not see the file, so the
/// location stays until a pass that can.
fn file_is_gone(path: &Path) -> bool {
    match std::fs::metadata(path) {
        Ok(meta) => !meta.is_file(),
        Err(err) => matches!(
            err.kind(),
            std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
        ),
    }
}

fn collect_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) -> Result<()> {
    let entries = std::fs::read_dir(dir)?;
    for entry in entries {
        let entry = entry?;
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            continue;
        }
        let path = entry.path();
        if file_type.is_dir() {
            collect_files(&path, out)?;
        } else if file_type.is_file() {
            out.push(path);
        }
    }
    Ok(())
}
