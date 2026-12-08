//! Walk a library root and attach every audio file.
//!
//! Size and modification time decide whether the file is hashed again. They
//! are not the identity: a match means "this location has not changed since
//! the last scan." A missing file stays in the catalogue so its cues survive.

use std::path::Path;

use crate::tags::read_tags;
use crate::{normalize_relative, Error, Library, Result, TrackDraft};

/// What one scan did. A missing file is left in place.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Scan {
    pub added: u64,
    pub updated: u64,
    pub unchanged: u64,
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
            let title = if facts.title.is_empty() {
                path.file_stem()
                    .and_then(|stem| stem.to_str())
                    .unwrap_or("")
                    .to_string()
            } else {
                facts.title
            };
            match self.import(
                root_id,
                &relative,
                TrackDraft {
                    title: &title,
                    artist: &facts.artist,
                    album: &facts.album,
                    duration_frames: facts.duration_frames,
                    sample_rate: facts.sample_rate,
                },
            ) {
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
        Ok(report)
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
