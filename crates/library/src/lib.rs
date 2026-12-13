//! The track catalogue. Playlists, search, and filters are queries against
//! SQLite. Analysis results live in the same file, so a backup of the database
//! keeps the grid, the cues, and the waveform summary.
//!
//! A track is an audio hash. Where the file sits is a library root plus a
//! relative path, so moving the music folder changes one row. The engine does
//! not open this. A caller hands it a location and, later, the frames the deck
//! should jump to.

mod hash;
mod scan;
mod schema;
mod tags;

pub use scan::Scan;

use std::path::{Path, PathBuf};

use rusqlite::{params, Connection, OptionalExtension};

pub use hash::audio_hash;
pub use schema::VERSION as SCHEMA_VERSION;

/// One unsigned byte per column. `0` is silence and `255` is full scale.
/// The library stores the bytes and does not resample them.
pub type Waveform = Vec<u8>;

#[derive(Debug)]
pub enum Error {
    Sqlite(rusqlite::Error),
    UnknownTrack(i64),
    UnknownPlaylist(i64),
    EmptyPlaylist,
    DuplicatePlaylist,
    HotCueSlot(u8),
    EmptyGrid,
    LoopOrder,
    UnknownLoop(i64),
    Schema(i64),
    Io(std::io::Error),
    NotAudio,
    EmptyAudio,
    BadPath,
    BadRoot,
    UnknownRoot(i64),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Sqlite(err) => write!(f, "{err}"),
            Error::UnknownTrack(id) => write!(f, "no track {id}"),
            Error::UnknownPlaylist(id) => write!(f, "no playlist {id}"),
            Error::EmptyPlaylist => write!(f, "a playlist needs a name"),
            Error::DuplicatePlaylist => write!(f, "a playlist already has that name"),
            Error::HotCueSlot(slot) => write!(f, "hot cue slot {slot} is outside 0..8"),
            Error::EmptyGrid => write!(f, "a flexible grid needs at least one beat"),
            Error::LoopOrder => write!(f, "a loop ends after it starts"),
            Error::UnknownLoop(id) => write!(f, "no loop {id}"),
            Error::Schema(version) => write!(f, "unsupported library schema {version}"),
            Error::Io(err) => write!(f, "{err}"),
            Error::NotAudio => write!(f, "unrecognised audio file"),
            Error::EmptyAudio => write!(f, "the audio payload is empty"),
            Error::BadPath => write!(f, "a location has to stay inside its library root"),
            Error::BadRoot => write!(f, "a library root has to be a folder"),
            Error::UnknownRoot(id) => write!(f, "no library root {id}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Sqlite(err) => Some(err),
            Error::Io(err) => Some(err),
            _ => None,
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(err: std::io::Error) -> Self {
        Error::Io(err)
    }
}

impl From<rusqlite::Error> for Error {
    fn from(err: rusqlite::Error) -> Self {
        Error::Sqlite(err)
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// What an import knows before analysis. Key, loudness, the grid, and the
/// waveform are written later. A second import of the same file refreshes
/// these tags and leaves the analysis alone.
#[derive(Debug, Clone, Copy)]
pub struct TrackDraft<'a> {
    pub title: &'a str,
    pub artist: &'a str,
    pub album: &'a str,
    pub duration_frames: Option<i64>,
    pub sample_rate: Option<u32>,
}

/// A folder of music. Tracks store a path relative to this.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Root {
    pub id: i64,
    pub path: PathBuf,
}

/// One copy of a track on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placement {
    pub root_id: i64,
    pub relative_path: String,
    pub path: PathBuf,
}

/// A named list. Membership is ordered separately from the catalogue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Playlist {
    pub id: i64,
    pub name: String,
}

/// A catalogue row for the screen. The waveform stays out of this, so a
/// search does not pull every peak blob.
#[derive(Debug, Clone, PartialEq)]
pub struct BrowseHit {
    pub id: i64,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub musical_key: Option<String>,
    pub duration_frames: Option<i64>,
    pub sample_rate: Option<u32>,
    pub bpm: Option<f64>,
}

/// A row the screen can paint without opening the audio file.
#[derive(Debug, Clone, PartialEq)]
pub struct Track {
    pub id: i64,
    /// BLAKE3 of the audio payload. Tag bytes are not part of it.
    pub audio_hash: [u8; 32],
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_frames: Option<i64>,
    pub sample_rate: Option<u32>,
    pub musical_key: Option<String>,
    pub loudness_lufs: Option<f64>,
    pub waveform: Waveform,
    /// Largest sample, `1.0` is full scale. Stored with the loudness.
    pub peak: Option<f64>,
}

/// One tempo for the file, or a beat at every marker.
///
/// `bpm` on a flexible grid is the tempo a filter can use. The markers stay
/// exact either way. Frames are source frames, the same unit a cue stores.
#[derive(Debug, Clone, PartialEq)]
pub enum Grid {
    Fixed { bpm: f64, origin_frame: f64 },
    Flexible { bpm: Option<f64>, beats: Vec<f64> },
}

/// Where a cue sits. The sample is exact. Quantize is a later decision.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CueKind {
    Main,
    /// Performance pad. Slot `0` is the first pad.
    Hot(u8),
    Memory,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cue {
    pub id: i64,
    pub kind: CueKind,
    pub position_frame: f64,
}

/// A saved loop. Inclusive start, exclusive end, in source frames.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SavedLoop {
    pub id: i64,
    pub start_frame: f64,
    pub end_frame: f64,
}

/// A browse. Empty fields do not narrow the list.
#[derive(Debug, Clone, Default)]
pub struct Query {
    pub text: Option<String>,
    pub musical_key: Option<String>,
    pub min_bpm: Option<f64>,
    pub max_bpm: Option<f64>,
}

/// An open catalogue. Methods take `&mut self` because a write is a transaction.
pub struct Library {
    conn: Connection,
}

impl Library {
    /// Open or create the file and bring it up to [`SCHEMA_VERSION`].
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let conn = Connection::open(path)?;
        Self::from_connection(conn)
    }

    /// A private database for tests and for a host that has not chosen a file.
    pub fn memory() -> Result<Self> {
        Self::from_connection(Connection::open_in_memory()?)
    }

    fn from_connection(conn: Connection) -> Result<Self> {
        conn.execute_batch("PRAGMA foreign_keys = ON;")?;
        let library = Self { conn };
        library.migrate()?;
        Ok(library)
    }

    fn migrate(&self) -> Result<()> {
        let exists: bool = self.conn.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM sqlite_master
                WHERE type = 'table' AND name = 'schema_version'
            )",
            [],
            |row| row.get(0),
        )?;
        let version = if exists {
            self.conn
                .query_row("SELECT version FROM schema_version LIMIT 1", [], |row| {
                    row.get(0)
                })
                .optional()?
        } else {
            None
        };
        match version {
            Some(schema::VERSION) => Ok(()),
            Some(1) => {
                let tx = self.conn.unchecked_transaction()?;
                tx.execute_batch(schema::TO_2)?;
                tx.execute("UPDATE schema_version SET version = ?1", [schema::VERSION])?;
                tx.commit()?;
                Ok(())
            }
            Some(other) => Err(Error::Schema(other)),
            None => {
                let tx = self.conn.unchecked_transaction()?;
                tx.execute_batch(schema::CREATE)?;
                tx.execute(
                    "INSERT INTO schema_version (version) VALUES (?1)",
                    [schema::VERSION],
                )?;
                tx.commit()?;
                Ok(())
            }
        }
    }

    /// Remember a music folder. The same folder returns the same id.
    /// The folder has to exist; a later move uses [`Self::set_root_path`].
    pub fn add_root(&mut self, path: &Path) -> Result<i64> {
        let stored = normalize_root(path)?;
        if let Some(id) = self
            .conn
            .query_row("SELECT id FROM roots WHERE path = ?1", [&stored], |row| {
                row.get(0)
            })
            .optional()?
        {
            return Ok(id);
        }
        let id = self.conn.query_row(
            "INSERT INTO roots (path) VALUES (?1) RETURNING id",
            [&stored],
            |row| row.get(0),
        )?;
        Ok(id)
    }

    pub fn roots(&self) -> Result<Vec<Root>> {
        let mut statement = self
            .conn
            .prepare("SELECT id, path FROM roots ORDER BY id")?;
        let roots = statement
            .query_map([], |row| {
                Ok(Root {
                    id: row.get(0)?,
                    path: PathBuf::from(row.get::<_, String>(1)?),
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(roots)
    }

    /// Point a root at a folder that has moved. Relative paths stay as they are.
    pub fn set_root_path(&mut self, id: i64, path: &Path) -> Result<()> {
        let _ = self.root_path(id)?;
        let stored = normalize_root(path)?;
        self.conn.execute(
            "UPDATE roots SET path = ?2 WHERE id = ?1",
            params![id, stored],
        )?;
        Ok(())
    }

    /// Hash the file at `relative_path` and attach it to the matching track.
    ///
    /// The same audio at a new location shares the track, including its cues.
    /// Importing the same location again refreshes the tags. A different file
    /// at that location becomes its own track, and the previous cues stay on
    /// the previous one.
    pub fn import(
        &mut self,
        root_id: i64,
        relative_path: &str,
        draft: TrackDraft<'_>,
    ) -> Result<i64> {
        let root = self.root_path(root_id)?;
        let relative = normalize_relative(relative_path)?;
        let absolute = joined(&root, &relative);
        let hash = audio_hash(&absolute)?;
        let (size_bytes, modified_ms) = file_stamp(&absolute)?;
        let tx = self.conn.transaction()?;
        let existing: Option<(i64, Vec<u8>)> = tx
            .query_row(
                "SELECT locations.track_id, tracks.audio_hash
                 FROM locations
                 JOIN tracks ON tracks.id = locations.track_id
                 WHERE locations.root_id = ?1 AND locations.relative_path = ?2",
                params![root_id, &relative],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Vec<u8>>(1)?)),
            )
            .optional()?;
        if let Some((track_id, old_hash)) = existing {
            if old_hash.as_slice() == hash.as_slice() {
                write_tags(&tx, track_id, draft)?;
                write_stamp(&tx, root_id, &relative, size_bytes, modified_ms)?;
                tx.commit()?;
                return Ok(track_id);
            }
            tx.execute(
                "DELETE FROM locations WHERE root_id = ?1 AND relative_path = ?2",
                params![root_id, &relative],
            )?;
        }
        let track_id = match tx
            .query_row(
                "SELECT id FROM tracks WHERE audio_hash = ?1",
                [hash.as_slice()],
                |row| row.get(0),
            )
            .optional()?
        {
            Some(id) => id,
            None => tx.query_row(
                "INSERT INTO tracks
                    (audio_hash, title, artist, album, duration_frames, sample_rate)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 RETURNING id",
                params![
                    hash.as_slice(),
                    draft.title,
                    draft.artist,
                    draft.album,
                    draft.duration_frames,
                    draft.sample_rate.map(i64::from),
                ],
                |row| row.get(0),
            )?,
        };
        tx.execute(
            "INSERT INTO locations
                (track_id, root_id, relative_path, size_bytes, modified_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![track_id, root_id, &relative, size_bytes, modified_ms],
        )?;
        tx.commit()?;
        Ok(track_id)
    }

    /// The track for a file that lives under one of the roots.
    /// A file outside every root is `None`.
    pub fn track_for_file(&self, path: &Path) -> Result<Option<i64>> {
        let file = plain_path(&std::fs::canonicalize(path)?);
        for root in self.roots()? {
            let root_path = match std::fs::canonicalize(&root.path) {
                Ok(canon) => plain_path(&canon),
                Err(_) => root.path.clone(),
            };
            let Ok(relative) = file.strip_prefix(&root_path) else {
                continue;
            };
            let relative = relative.to_string_lossy().replace('\\', "/");
            if relative.is_empty() {
                continue;
            }
            let Ok(relative) = normalize_relative(&relative) else {
                continue;
            };
            if let Some(id) = self.track_at(root.id, &relative)? {
                return Ok(Some(id));
            }
        }
        Ok(None)
    }

    pub fn track_at(&self, root_id: i64, relative_path: &str) -> Result<Option<i64>> {
        let relative = normalize_relative(relative_path)?;
        self.conn
            .query_row(
                "SELECT track_id FROM locations WHERE root_id = ?1 AND relative_path = ?2",
                params![root_id, relative],
                |row| row.get(0),
            )
            .optional()
            .map_err(Error::from)
    }

    pub fn placements(&self, track_id: i64) -> Result<Vec<Placement>> {
        self.require_track(track_id)?;
        let mut statement = self.conn.prepare(
            "SELECT locations.root_id, locations.relative_path, roots.path
             FROM locations
             JOIN roots ON roots.id = locations.root_id
             WHERE locations.track_id = ?1
             ORDER BY locations.id",
        )?;
        let placements = statement
            .query_map([track_id], |row| {
                let relative: String = row.get(1)?;
                let root: String = row.get(2)?;
                Ok(Placement {
                    root_id: row.get(0)?,
                    relative_path: relative.clone(),
                    path: Path::new(&root).join(&relative),
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(placements)
    }

    /// The first copy that is still on disk.
    pub fn existing_path(&self, track_id: i64) -> Result<Option<PathBuf>> {
        for placement in self.placements(track_id)? {
            if placement.path.is_file() {
                return Ok(Some(placement.path));
            }
        }
        Ok(None)
    }

    fn location_stamp(&self, root_id: i64, relative_path: &str) -> Result<Option<(i64, i64)>> {
        self.conn
            .query_row(
                "SELECT size_bytes, modified_ms FROM locations
                 WHERE root_id = ?1 AND relative_path = ?2",
                params![root_id, relative_path],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(Error::from)
    }

    fn root_path(&self, id: i64) -> Result<String> {
        self.conn
            .query_row("SELECT path FROM roots WHERE id = ?1", [id], |row| {
                row.get(0)
            })
            .optional()?
            .ok_or(Error::UnknownRoot(id))
    }

    pub fn track_ids(&self) -> Result<Vec<i64>> {
        let mut statement = self.conn.prepare("SELECT id FROM tracks ORDER BY id")?;
        let ids = statement
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(ids)
    }

    pub fn track(&self, id: i64) -> Result<Option<Track>> {
        self.conn
            .query_row("SELECT * FROM tracks WHERE id = ?1", [id], read_track)
            .optional()
            .map_err(Error::from)
    }

    pub fn set_key(&mut self, track_id: i64, musical_key: Option<&str>) -> Result<()> {
        self.require_track(track_id)?;
        self.conn.execute(
            "UPDATE tracks SET musical_key = ?2 WHERE id = ?1",
            params![track_id, musical_key],
        )?;
        Ok(())
    }

    /// The stored key, without reading the rest of the row.
    pub fn musical_key(&self, track_id: i64) -> Result<Option<String>> {
        let key: Option<Option<String>> = self
            .conn
            .query_row(
                "SELECT musical_key FROM tracks WHERE id = ?1",
                [track_id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(key.flatten())
    }

    /// Integrated loudness in LUFS and the sample peak, written together so
    /// a replay gain never reads one without the other.
    pub fn set_loudness(
        &mut self,
        track_id: i64,
        lufs: Option<f64>,
        peak: Option<f64>,
    ) -> Result<()> {
        self.require_track(track_id)?;
        self.conn.execute(
            "UPDATE tracks SET loudness_lufs = ?2, peak = ?3 WHERE id = ?1",
            params![track_id, lufs, peak],
        )?;
        Ok(())
    }

    /// The stored loudness and peak, without reading the rest of the row.
    pub fn loudness(&self, track_id: i64) -> Result<Option<(f64, f64)>> {
        let row: Option<(Option<f64>, Option<f64>)> = self
            .conn
            .query_row(
                "SELECT loudness_lufs, peak FROM tracks WHERE id = ?1",
                [track_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        Ok(match row {
            Some((Some(lufs), Some(peak))) => Some((lufs, peak)),
            _ => None,
        })
    }

    pub fn set_waveform(&mut self, track_id: i64, peaks: &[u8]) -> Result<()> {
        self.require_track(track_id)?;
        self.conn.execute(
            "UPDATE tracks SET waveform = ?2 WHERE id = ?1",
            params![track_id, peaks],
        )?;
        Ok(())
    }

    /// Whether the stored picture starts with `prefix`. The blob itself stays
    /// in the database, so a scan can skip a picture it already understands.
    pub fn waveform_starts_with(&self, track_id: i64, prefix: &[u8]) -> Result<bool> {
        let stored: Option<Option<Vec<u8>>> = self
            .conn
            .query_row(
                "SELECT substr(waveform, 1, ?2) FROM tracks WHERE id = ?1",
                params![track_id, prefix.len() as i32],
                |row| row.get(0),
            )
            .optional()?;
        Ok(stored.flatten().as_deref() == Some(prefix))
    }

    /// Replace whatever grid the track had. A fixed grid stores one tempo.
    /// A flexible grid stores every beat, in order. This grid did not come
    /// from the analyser, so a newer analyser leaves it alone.
    pub fn set_grid(&mut self, track_id: i64, grid: &Grid) -> Result<()> {
        self.write_grid(track_id, grid, None)
    }

    /// A grid the analyser measured, with the version of its estimator. A
    /// later version can measure it again.
    pub fn set_analysed_grid(&mut self, track_id: i64, grid: &Grid, analyser: i64) -> Result<()> {
        self.write_grid(track_id, grid, Some(analyser))
    }

    /// The estimator version that measured the stored grid. Nothing when
    /// there is no grid or it did not come from the analyser.
    pub fn grid_analyser(&self, track_id: i64) -> Result<Option<i64>> {
        let version: Option<Option<i64>> = self
            .conn
            .query_row(
                "SELECT analyser FROM grids WHERE track_id = ?1",
                [track_id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(version.flatten())
    }

    fn write_grid(&mut self, track_id: i64, grid: &Grid, analyser: Option<i64>) -> Result<()> {
        self.require_track(track_id)?;
        let (mode, bpm, origin, beats) = match grid {
            Grid::Fixed { bpm, origin_frame } => ("fixed", Some(*bpm), Some(*origin_frame), None),
            Grid::Flexible { bpm, beats } => {
                if beats.is_empty() {
                    return Err(Error::EmptyGrid);
                }
                (
                    "flexible",
                    *bpm,
                    beats.first().copied(),
                    Some(beats.as_slice()),
                )
            }
        };
        let tx = self.conn.unchecked_transaction()?;
        tx.execute("DELETE FROM beats WHERE track_id = ?1", [track_id])?;
        tx.execute("DELETE FROM grids WHERE track_id = ?1", [track_id])?;
        tx.execute(
            "INSERT INTO grids (track_id, mode, bpm, origin_frame, analyser)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![track_id, mode, bpm, origin, analyser],
        )?;
        if let Some(beats) = beats {
            for (index, frame) in beats.iter().enumerate() {
                tx.execute(
                    "INSERT INTO beats (track_id, beat_index, frame) VALUES (?1, ?2, ?3)",
                    params![track_id, index as i64, frame],
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn grid(&self, track_id: i64) -> Result<Option<Grid>> {
        let row = self
            .conn
            .query_row(
                "SELECT mode, bpm, origin_frame FROM grids WHERE track_id = ?1",
                [track_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, Option<f64>>(1)?,
                        row.get::<_, Option<f64>>(2)?,
                    ))
                },
            )
            .optional()?;
        let Some((mode, bpm, origin)) = row else {
            return Ok(None);
        };
        if mode == "fixed" {
            return Ok(Some(Grid::Fixed {
                bpm: bpm.unwrap_or(0.0),
                origin_frame: origin.unwrap_or(0.0),
            }));
        }
        let mut statement = self
            .conn
            .prepare("SELECT frame FROM beats WHERE track_id = ?1 ORDER BY beat_index")?;
        let beats = statement
            .query_map([track_id], |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<f64>>>()?;
        Ok(Some(Grid::Flexible { bpm, beats }))
    }

    /// Store a cue. Main replaces the previous main cue. A hot cue replaces
    /// that pad. A memory cue is added beside the ones already stored.
    pub fn set_cue(&mut self, track_id: i64, kind: CueKind, position_frame: f64) -> Result<i64> {
        self.require_track(track_id)?;
        let (kind_name, slot) = cue_columns(kind)?;
        let tx = self.conn.unchecked_transaction()?;
        if kind_name != "memory" {
            tx.execute(
                "DELETE FROM cues WHERE track_id = ?1 AND kind = ?2 AND slot IS ?3",
                params![track_id, kind_name, slot],
            )?;
        }
        let id = tx.query_row(
            "INSERT INTO cues (track_id, kind, slot, position_frame) VALUES (?1, ?2, ?3, ?4)
             RETURNING id",
            params![track_id, kind_name, slot, position_frame],
            |row| row.get(0),
        )?;
        tx.commit()?;
        Ok(id)
    }

    pub fn clear_cue(&mut self, track_id: i64, cue_id: i64) -> Result<()> {
        self.conn.execute(
            "DELETE FROM cues WHERE track_id = ?1 AND id = ?2",
            params![track_id, cue_id],
        )?;
        Ok(())
    }

    pub fn cues(&self, track_id: i64) -> Result<Vec<Cue>> {
        let mut statement = self.conn.prepare(
            "SELECT id, kind, slot, position_frame FROM cues
             WHERE track_id = ?1
             ORDER BY CASE kind WHEN 'main' THEN 0 WHEN 'hot' THEN 1 ELSE 2 END, slot, id",
        )?;
        let cues = statement
            .query_map([track_id], |row| {
                let kind = row.get::<_, String>(1)?;
                let slot: Option<i64> = row.get(2)?;
                let kind = match kind.as_str() {
                    "hot" => CueKind::Hot(slot.unwrap_or(0) as u8),
                    "memory" => CueKind::Memory,
                    _ => CueKind::Main,
                };
                Ok(Cue {
                    id: row.get(0)?,
                    kind,
                    position_frame: row.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(cues)
    }

    pub fn save_loop(&mut self, track_id: i64, start_frame: f64, end_frame: f64) -> Result<i64> {
        self.require_track(track_id)?;
        if end_frame <= start_frame {
            return Err(Error::LoopOrder);
        }
        let id = self.conn.query_row(
            "INSERT INTO loops (track_id, start_frame, end_frame) VALUES (?1, ?2, ?3) RETURNING id",
            params![track_id, start_frame, end_frame],
            |row| row.get(0),
        )?;
        Ok(id)
    }

    /// Replace the start and end of one saved loop. The id stays.
    ///
    /// A range that does not run forward is refused, and so is a loop id
    /// that is not on this track. Other loops on the track stay as they are.
    pub fn update_loop(
        &mut self,
        track_id: i64,
        loop_id: i64,
        start_frame: f64,
        end_frame: f64,
    ) -> Result<()> {
        self.require_track(track_id)?;
        if !start_frame.is_finite() || !end_frame.is_finite() || end_frame <= start_frame {
            return Err(Error::LoopOrder);
        }
        let updated = self.conn.execute(
            "UPDATE loops SET start_frame = ?1, end_frame = ?2 WHERE track_id = ?3 AND id = ?4",
            params![start_frame, end_frame, track_id, loop_id],
        )?;
        if updated == 0 {
            return Err(Error::UnknownLoop(loop_id));
        }
        Ok(())
    }

    pub fn loops(&self, track_id: i64) -> Result<Vec<SavedLoop>> {
        let mut statement = self.conn.prepare(
            "SELECT id, start_frame, end_frame FROM loops WHERE track_id = ?1 ORDER BY id",
        )?;
        let loops = statement
            .query_map([track_id], |row| {
                Ok(SavedLoop {
                    id: row.get(0)?,
                    start_frame: row.get(1)?,
                    end_frame: row.get(2)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(loops)
    }

    pub fn remove_track(&mut self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM tracks WHERE id = ?1", [id])?;
        Ok(())
    }

    /// Every track that matches. No text and no limits returns the catalogue,
    /// ordered by artist and title.
    pub fn search(&self, query: &Query) -> Result<Vec<Track>> {
        let pattern = query_pattern(query);
        let key = query_key(query);
        let sql = format!(
            "SELECT tracks.* FROM tracks
             LEFT JOIN grids ON grids.track_id = tracks.id
             WHERE {MATCH}
             ORDER BY artist, title, tracks.id"
        );
        let mut statement = self.conn.prepare(&sql)?;
        let tracks = statement
            .query_map(
                params![pattern, key, query.min_bpm, query.max_bpm,],
                read_track,
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(tracks)
    }

    /// The same filter as [`Library::search`], without the waveform blob.
    pub fn browse(&self, query: &Query) -> Result<Vec<BrowseHit>> {
        let pattern = query_pattern(query);
        let key = query_key(query);
        let sql = format!(
            "SELECT tracks.id, tracks.title, tracks.artist, tracks.album,
                    tracks.musical_key, tracks.duration_frames, tracks.sample_rate,
                    grids.bpm
             FROM tracks
             LEFT JOIN grids ON grids.track_id = tracks.id
             WHERE {MATCH}
             ORDER BY artist, title, tracks.id"
        );
        let mut statement = self.conn.prepare(&sql)?;
        let rows = statement
            .query_map(
                params![pattern, key, query.min_bpm, query.max_bpm,],
                read_hit,
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Store a playlist. The name is trimmed. A blank name is refused, and so
    /// is a name already in the catalogue.
    pub fn create_playlist(&mut self, name: &str) -> Result<i64> {
        let name = name.trim();
        if name.is_empty() {
            return Err(Error::EmptyPlaylist);
        }
        match self.conn.query_row(
            "INSERT INTO playlists (name) VALUES (?1) RETURNING id",
            [name],
            |row| row.get(0),
        ) {
            Ok(id) => Ok(id),
            Err(rusqlite::Error::SqliteFailure(error, _))
                if error.code == rusqlite::ErrorCode::ConstraintViolation =>
            {
                Err(Error::DuplicatePlaylist)
            }
            Err(err) => Err(err.into()),
        }
    }

    /// Every playlist, by name.
    pub fn playlists(&self) -> Result<Vec<Playlist>> {
        let mut statement = self
            .conn
            .prepare("SELECT id, name FROM playlists ORDER BY name, id")?;
        let rows = statement
            .query_map([], |row| {
                Ok(Playlist {
                    id: row.get(0)?,
                    name: row.get(1)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Append a track. A track that is already in the playlist stays where it is.
    pub fn add_to_playlist(&mut self, playlist_id: i64, track_id: i64) -> Result<()> {
        self.require_track(track_id)?;
        self.require_playlist(playlist_id)?;
        let present: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM playlist_tracks WHERE playlist_id = ?1 AND track_id = ?2)",
            params![playlist_id, track_id],
            |row| row.get(0),
        )?;
        if present {
            return Ok(());
        }
        let position: i64 = self.conn.query_row(
            "SELECT COALESCE(MAX(position), -1) + 1 FROM playlist_tracks WHERE playlist_id = ?1",
            [playlist_id],
            |row| row.get(0),
        )?;
        self.conn.execute(
            "INSERT INTO playlist_tracks (playlist_id, position, track_id) VALUES (?1, ?2, ?3)",
            params![playlist_id, position, track_id],
        )?;
        Ok(())
    }

    /// Take a track off a playlist. The track and its cues stay in the catalogue.
    pub fn remove_from_playlist(&mut self, playlist_id: i64, track_id: i64) -> Result<()> {
        self.require_track(track_id)?;
        self.require_playlist(playlist_id)?;
        self.conn.execute(
            "DELETE FROM playlist_tracks WHERE playlist_id = ?1 AND track_id = ?2",
            params![playlist_id, track_id],
        )?;
        Ok(())
    }

    /// Delete the playlist and its membership. Tracks and cues stay.
    pub fn delete_playlist(&mut self, id: i64) -> Result<()> {
        self.require_playlist(id)?;
        self.conn
            .execute("DELETE FROM playlists WHERE id = ?1", [id])?;
        Ok(())
    }

    /// The playlist in the order tracks were added.
    pub fn playlist(&self, playlist_id: i64) -> Result<Vec<Track>> {
        self.require_playlist(playlist_id)?;
        let mut statement = self.conn.prepare(
            "SELECT tracks.* FROM playlist_tracks
             JOIN tracks ON tracks.id = playlist_tracks.track_id
             WHERE playlist_id = ?1
             ORDER BY position",
        )?;
        let tracks = statement
            .query_map([playlist_id], read_track)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(tracks)
    }

    /// The same rows as [`Library::playlist`], without the waveform blob, in
    /// the order tracks were added. `query` is the catalogue filter, so an
    /// empty query is the whole playlist.
    pub fn browse_playlist(&self, playlist_id: i64, query: &Query) -> Result<Vec<BrowseHit>> {
        self.require_playlist(playlist_id)?;
        let pattern = query_pattern(query);
        let key = query_key(query);
        let sql = format!(
            "SELECT tracks.id, tracks.title, tracks.artist, tracks.album,
                    tracks.musical_key, tracks.duration_frames, tracks.sample_rate,
                    grids.bpm
             FROM playlist_tracks
             JOIN tracks ON tracks.id = playlist_tracks.track_id
             LEFT JOIN grids ON grids.track_id = tracks.id
             WHERE playlist_tracks.playlist_id = ?5
               AND {MATCH}
             ORDER BY playlist_tracks.position, tracks.id"
        );
        let mut statement = self.conn.prepare(&sql)?;
        let rows = statement
            .query_map(
                params![pattern, key, query.min_bpm, query.max_bpm, playlist_id],
                read_hit,
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    fn require_track(&self, id: i64) -> Result<()> {
        let found: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM tracks WHERE id = ?1)",
            [id],
            |row| row.get(0),
        )?;
        if found {
            Ok(())
        } else {
            Err(Error::UnknownTrack(id))
        }
    }

    fn require_playlist(&self, id: i64) -> Result<()> {
        let found: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM playlists WHERE id = ?1)",
            [id],
            |row| row.get(0),
        )?;
        if found {
            Ok(())
        } else {
            Err(Error::UnknownPlaylist(id))
        }
    }
}

fn cue_columns(kind: CueKind) -> Result<(&'static str, Option<i64>)> {
    match kind {
        CueKind::Main => Ok(("main", None)),
        CueKind::Hot(slot) if slot < 8 => Ok(("hot", Some(i64::from(slot)))),
        CueKind::Hot(slot) => Err(Error::HotCueSlot(slot)),
        CueKind::Memory => Ok(("memory", None)),
    }
}

const MATCH: &str = "
(?1 IS NULL OR title LIKE ?1 ESCAPE '\\'
    OR artist LIKE ?1 ESCAPE '\\'
    OR album LIKE ?1 ESCAPE '\\'
    OR EXISTS (
        SELECT 1 FROM locations
        WHERE locations.track_id = tracks.id
          AND locations.relative_path LIKE ?1 ESCAPE '\\'
    ))
  AND (?2 IS NULL OR musical_key = ?2)
  AND (?3 IS NULL OR grids.bpm >= ?3)
  AND (?4 IS NULL OR grids.bpm <= ?4)";

fn query_pattern(query: &Query) -> Option<String> {
    query
        .text
        .as_deref()
        .filter(|text| !text.is_empty())
        .map(like_pattern)
}

/// A blank key is no constraint. Anything else is the stored key, exactly.
fn query_key(query: &Query) -> Option<&str> {
    query
        .musical_key
        .as_deref()
        .map(str::trim)
        .filter(|key| !key.is_empty())
}

fn like_pattern(text: &str) -> String {
    let mut escaped = String::new();
    for ch in text.chars() {
        if ch == '%' || ch == '_' || ch == '\\' {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    format!("%{escaped}%")
}

fn write_stamp(
    tx: &rusqlite::Transaction<'_>,
    root_id: i64,
    relative_path: &str,
    size_bytes: i64,
    modified_ms: i64,
) -> Result<()> {
    tx.execute(
        "UPDATE locations SET size_bytes = ?3, modified_ms = ?4
         WHERE root_id = ?1 AND relative_path = ?2",
        params![root_id, relative_path, size_bytes, modified_ms],
    )?;
    Ok(())
}

fn file_stamp(path: &Path) -> Result<(i64, i64)> {
    let meta = std::fs::metadata(path)?;
    let size_bytes = i64::try_from(meta.len()).unwrap_or(i64::MAX);
    let modified_ms = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok())
        .unwrap_or(0);
    Ok((size_bytes, modified_ms))
}

fn write_tags(tx: &rusqlite::Transaction<'_>, id: i64, draft: TrackDraft<'_>) -> Result<()> {
    tx.execute(
        "UPDATE tracks
         SET title = ?2, artist = ?3, album = ?4, duration_frames = ?5, sample_rate = ?6
         WHERE id = ?1",
        params![
            id,
            draft.title,
            draft.artist,
            draft.album,
            draft.duration_frames,
            draft.sample_rate.map(i64::from),
        ],
    )?;
    Ok(())
}

fn read_hit(row: &rusqlite::Row<'_>) -> rusqlite::Result<BrowseHit> {
    Ok(BrowseHit {
        id: row.get(0)?,
        title: row.get(1)?,
        artist: row.get(2)?,
        album: row.get(3)?,
        musical_key: row.get(4)?,
        duration_frames: row.get(5)?,
        sample_rate: row.get(6)?,
        bpm: row.get(7)?,
    })
}

fn read_track(row: &rusqlite::Row<'_>) -> rusqlite::Result<Track> {
    let hash_bytes: Vec<u8> = row.get(1)?;
    let audio_hash = <[u8; 32]>::try_from(hash_bytes).map_err(|bytes| {
        rusqlite::Error::FromSqlConversionFailure(
            1,
            rusqlite::types::Type::Blob,
            Box::new(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("audio hash is {} bytes", bytes.len()),
            )),
        )
    })?;
    let sample_rate: Option<i64> = row.get(6)?;
    Ok(Track {
        id: row.get(0)?,
        audio_hash,
        title: row.get(2)?,
        artist: row.get(3)?,
        album: row.get(4)?,
        duration_frames: row.get(5)?,
        sample_rate: sample_rate.and_then(|rate| u32::try_from(rate).ok()),
        musical_key: row.get(7)?,
        loudness_lufs: row.get(8)?,
        waveform: row.get::<_, Option<Vec<u8>>>(9)?.unwrap_or_default(),
        peak: row.get(10)?,
    })
}

fn plain_path(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    let plain = if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        text.into_owned()
    };
    PathBuf::from(plain)
}

fn normalize_root(path: &Path) -> Result<String> {
    let canon = std::fs::canonicalize(path)?;
    if !canon.is_dir() {
        return Err(Error::BadRoot);
    }
    Ok(trim_trailing_sep(&plain_path(&canon).to_string_lossy()))
}

fn trim_trailing_sep(path: &str) -> String {
    if path.len() <= 3 && path.ends_with(['\\', '/']) {
        path.to_string()
    } else {
        path.trim_end_matches(['\\', '/']).to_string()
    }
}

/// Store `/` separators and refuse anything that would leave the root.
fn normalize_relative(path: &str) -> Result<String> {
    let replaced = path.replace('\\', "/");
    if replaced.is_empty() || replaced.ends_with('/') {
        return Err(Error::BadPath);
    }
    let bytes = replaced.as_bytes();
    if replaced.starts_with('/')
        || (bytes.len() >= 2 && bytes[1] == b':')
        || replaced.contains('\0')
    {
        return Err(Error::BadPath);
    }
    for part in replaced.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            return Err(Error::BadPath);
        }
    }
    Ok(replaced)
}

fn joined(root: &str, relative: &str) -> PathBuf {
    Path::new(root).join(relative)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;
    use crate::hash::pcm_wav;

    struct Music {
        dir: PathBuf,
    }

    impl Music {
        fn new() -> Self {
            static N: AtomicU64 = AtomicU64::new(0);
            let dir = std::env::temp_dir().join(format!(
                "dj-library-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&dir).unwrap();
            Self { dir }
        }

        fn write(&self, relative: &str, samples: &[i16], comment: &str) {
            let path = self.dir.join(relative);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(path, pcm_wav(samples, comment)).unwrap();
        }
    }

    impl Drop for Music {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn draft<'a>(title: &'a str, artist: &'a str) -> TrackDraft<'a> {
        TrackDraft {
            title,
            artist,
            album: "",
            duration_frames: Some(48_000 * 60),
            sample_rate: Some(48_000),
        }
    }

    fn imported(
        library: &mut Library,
        music: &Music,
        relative: &str,
        title: &str,
        artist: &str,
    ) -> i64 {
        let root = library.add_root(&music.dir).unwrap();
        library
            .import(root, relative, draft(title, artist))
            .unwrap()
    }

    /// A version 1 catalogue opens, gains the peak column, and keeps its rows.
    #[test]
    fn a_version_1_catalogue_gains_the_peak() {
        let conn = Connection::open_in_memory().unwrap();
        let v1 = schema::CREATE
            .replace("waveform BLOB,\n    peak REAL", "waveform BLOB")
            .replace(
                "origin_frame REAL,\n    analyser INTEGER",
                "origin_frame REAL",
            );
        assert!(!v1.contains("peak") && !v1.contains("analyser"));
        conn.execute_batch(&v1).unwrap();
        conn.execute("INSERT INTO schema_version (version) VALUES (1)", [])
            .unwrap();
        conn.execute(
            "INSERT INTO tracks (audio_hash, title, loudness_lufs) VALUES (zeroblob(32), 'Old', -9.5)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO grids (track_id, mode, bpm, origin_frame) VALUES (1, 'fixed', 127.66, 0)",
            [],
        )
        .unwrap();
        let mut library = Library::from_connection(conn).unwrap();
        let version: i64 = library
            .conn
            .query_row("SELECT version FROM schema_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        let id = library.track_ids().unwrap()[0];
        let track = library.track(id).unwrap().unwrap();
        assert_eq!(track.title, "Old");
        assert_eq!(track.loudness_lufs, Some(-9.5));
        assert_eq!(track.peak, None);
        assert_eq!(
            library.loudness(id).unwrap(),
            None,
            "half a measurement is none"
        );
        library.set_loudness(id, Some(-9.5), Some(1.0)).unwrap();
        assert_eq!(library.loudness(id).unwrap(), Some((-9.5, 1.0)));
        assert_eq!(
            library.grid_analyser(id).unwrap(),
            Some(1),
            "the old estimator"
        );
        let grid = Grid::Fixed {
            bpm: 128.0,
            origin_frame: 10.0,
        };
        library.set_analysed_grid(id, &grid, 2).unwrap();
        assert_eq!(library.grid_analyser(id).unwrap(), Some(2));
        assert_eq!(library.grid(id).unwrap(), Some(grid.clone()));
        library.set_grid(id, &grid).unwrap();
        assert_eq!(
            library.grid_analyser(id).unwrap(),
            None,
            "an edit is not the analyser's"
        );
    }

    #[test]
    fn a_second_import_keeps_the_id_and_the_analysis() {
        let music = Music::new();
        music.write("one.wav", &[1, 2, 3, 4], "original");
        let mut library = Library::memory().unwrap();
        let root = library.add_root(&music.dir).unwrap();
        let id = library
            .import(root, "one.wav", draft("One", "Ada"))
            .unwrap();
        library.set_key(id, Some("Am")).unwrap();
        library.set_loudness(id, Some(-8.5), Some(0.98)).unwrap();
        library.set_waveform(id, &[0, 255, 10]).unwrap();
        let again = library
            .import(root, "one.wav", draft("One (edit)", "Ada"))
            .unwrap();
        assert_eq!(again, id);
        let track = library.track(id).unwrap().unwrap();
        assert_eq!(track.title, "One (edit)");
        assert_eq!(track.musical_key.as_deref(), Some("Am"));
        assert_eq!(library.musical_key(id).unwrap().as_deref(), Some("Am"));
        assert_eq!(track.loudness_lufs, Some(-8.5));
        assert_eq!(track.peak, Some(0.98));
        assert_eq!(library.loudness(id).unwrap(), Some((-8.5, 0.98)));
        assert_eq!(track.waveform, vec![0, 255, 10]);
        assert_eq!(library.add_root(&music.dir).unwrap(), root);
        assert_eq!(
            library.track_for_file(&music.dir.join("one.wav")).unwrap(),
            Some(id)
        );
        let outside = music.dir.join("..").join("not-in-the-library.wav");
        std::fs::write(&outside, b"x").unwrap();
        assert_eq!(library.track_for_file(&outside).unwrap(), None);
        let _ = std::fs::remove_file(&outside);
    }

    #[test]
    fn a_copied_file_shares_the_cues_and_a_retag_does_not_split_it() {
        let music = Music::new();
        music.write("ada/one.wav", &[1, 2, 3, 4], "Ada");
        music.write("copies/one.wav", &[1, 2, 3, 4], "Bea");
        let mut library = Library::memory().unwrap();
        let root = library.add_root(&music.dir).unwrap();
        let id = library
            .import(root, "ada/one.wav", draft("One", "Ada"))
            .unwrap();
        library.set_cue(id, CueKind::Main, 12.25).unwrap();
        let copy = library
            .import(root, "copies/one.wav", draft("Someone else", "Bea"))
            .unwrap();
        assert_eq!(copy, id);
        assert_eq!(library.track(id).unwrap().unwrap().title, "One");
        assert_eq!(library.cues(id).unwrap()[0].position_frame, 12.25);
        assert_eq!(library.placements(id).unwrap().len(), 2);
        std::fs::remove_file(music.dir.join("ada").join("one.wav")).unwrap();
        let found = library.existing_path(id).unwrap().unwrap();
        assert!(found.ends_with(Path::new("copies").join("one.wav")));
    }

    #[test]
    fn moving_the_root_keeps_the_relative_path() {
        let music = Music::new();
        music.write("ada/one.wav", &[1, 2, 3, 4], "");
        let moved = Music::new();
        let mut library = Library::memory().unwrap();
        let root = library.add_root(&music.dir).unwrap();
        let id = library
            .import(root, r"ada\one.wav", draft("One", "Ada"))
            .unwrap();
        library.set_root_path(root, &moved.dir).unwrap();
        let placement = library.placements(id).unwrap();
        assert_eq!(placement.len(), 1);
        assert_eq!(placement[0].relative_path, "ada/one.wav");
        let stored = library.roots().unwrap()[0].path.clone();
        assert_eq!(stored, PathBuf::from(normalize_root(&moved.dir).unwrap()));
        assert_eq!(placement[0].path, stored.join("ada/one.wav"));
        assert!(library.existing_path(id).unwrap().is_none());
    }

    #[test]
    fn a_replaced_file_keeps_the_old_cues_on_the_old_track() {
        let music = Music::new();
        music.write("one.wav", &[1, 2, 3, 4], "");
        let mut library = Library::memory().unwrap();
        let root = library.add_root(&music.dir).unwrap();
        let id = library
            .import(root, "one.wav", draft("One", "Ada"))
            .unwrap();
        library.set_cue(id, CueKind::Main, 40.0).unwrap();
        music.write("one.wav", &[9, 9, 9, 9], "");
        let replacement = library
            .import(root, "one.wav", draft("Two", "Bea"))
            .unwrap();
        assert_ne!(replacement, id);
        assert_eq!(library.cues(id).unwrap()[0].position_frame, 40.0);
        assert!(library.placements(id).unwrap().is_empty());
        assert_eq!(
            library.track_at(root, "one.wav").unwrap(),
            Some(replacement)
        );
        assert_eq!(library.track(replacement).unwrap().unwrap().title, "Two");
    }

    #[test]
    fn a_path_that_leaves_the_root_is_refused() {
        let music = Music::new();
        let mut library = Library::memory().unwrap();
        let root = library.add_root(&music.dir).unwrap();
        assert!(library
            .import(root, "../secret.wav", draft("X", "Y"))
            .is_err());
        assert!(library.import(root, "C:/abs.wav", draft("X", "Y")).is_err());
        assert!(library
            .import(root, "nested/../../no.wav", draft("X", "Y"))
            .is_err());
    }

    #[test]
    fn a_fixed_grid_and_a_flexible_grid_round_trip() {
        let music = Music::new();
        music.write("one.wav", &[1, 2, 3, 4], "");
        let mut library = Library::memory().unwrap();
        let id = imported(&mut library, &music, "one.wav", "One", "Ada");
        library
            .set_grid(
                id,
                &Grid::Fixed {
                    bpm: 140.0,
                    origin_frame: 100.5,
                },
            )
            .unwrap();
        assert_eq!(
            library.grid(id).unwrap(),
            Some(Grid::Fixed {
                bpm: 140.0,
                origin_frame: 100.5,
            })
        );
        library
            .set_grid(
                id,
                &Grid::Flexible {
                    bpm: Some(93.0),
                    beats: vec![10.0, 20.5, 31.0],
                },
            )
            .unwrap();
        assert_eq!(
            library.grid(id).unwrap(),
            Some(Grid::Flexible {
                bpm: Some(93.0),
                beats: vec![10.0, 20.5, 31.0],
            })
        );
    }

    #[test]
    fn cues_and_loops_keep_the_exact_frame() {
        let music = Music::new();
        music.write("one.wav", &[1, 2, 3, 4], "");
        let mut library = Library::memory().unwrap();
        let id = imported(&mut library, &music, "one.wav", "One", "Ada");
        library.set_cue(id, CueKind::Main, 12.25).unwrap();
        let replaced = library.set_cue(id, CueKind::Main, 40.0).unwrap();
        library.set_cue(id, CueKind::Hot(0), 100.0).unwrap();
        library.set_cue(id, CueKind::Hot(7), 200.0).unwrap();
        let memory = library.set_cue(id, CueKind::Memory, 300.5).unwrap();
        let cues = library.cues(id).unwrap();
        assert_eq!(
            cues.iter()
                .map(|cue| cue.position_frame)
                .collect::<Vec<_>>(),
            vec![40.0, 100.0, 200.0, 300.5]
        );
        assert_eq!(cues[0].id, replaced);
        assert!(library.set_cue(id, CueKind::Hot(8), 1.0).is_err());
        library.clear_cue(id, memory).unwrap();
        assert_eq!(library.cues(id).unwrap().len(), 3);
        library.save_loop(id, 1000.0, 2000.0).unwrap();
        assert!(library.save_loop(id, 5.0, 5.0).is_err());
        assert_eq!(
            library.loops(id).unwrap(),
            vec![SavedLoop {
                id: 1,
                start_frame: 1000.0,
                end_frame: 2000.0,
            }]
        );
    }

    #[test]
    fn updating_a_saved_loop_keeps_its_id() {
        let music = Music::new();
        music.write("one.wav", &[1, 2, 3, 4], "");
        let mut library = Library::memory().unwrap();
        let id = imported(&mut library, &music, "one.wav", "One", "Ada");
        let first = library.save_loop(id, 10.0, 20.0).unwrap();
        let second = library.save_loop(id, 30.0, 40.0).unwrap();
        library.update_loop(id, first, 12.0, 22.0).unwrap();
        assert!(library.update_loop(id, first, 5.0, 5.0).is_err());
        assert!(library.update_loop(id, first, f64::NAN, 9.0).is_err());
        assert!(library.update_loop(id, first, 1.0, f64::INFINITY).is_err());
        assert!(matches!(
            library.update_loop(id, second + 10, 1.0, 2.0),
            Err(Error::UnknownLoop(_))
        ));
        assert_eq!(
            library.loops(id).unwrap(),
            vec![
                SavedLoop {
                    id: first,
                    start_frame: 12.0,
                    end_frame: 22.0,
                },
                SavedLoop {
                    id: second,
                    start_frame: 30.0,
                    end_frame: 40.0,
                },
            ]
        );
    }

    #[test]
    fn search_filters_by_words_key_and_tempo() {
        let music = Music::new();
        music.write("warm/slow.wav", &[1, 1, 1, 1], "");
        music.write("cold/fast.wav", &[2, 2, 2, 2], "");
        let mut library = Library::memory().unwrap();
        let slow = imported(&mut library, &music, "warm/slow.wav", "Warm", "Ada");
        let fast = imported(&mut library, &music, "cold/fast.wav", "Cold", "Bea");
        library.set_key(slow, Some("Am")).unwrap();
        library.set_key(fast, Some("F#m")).unwrap();
        library
            .set_grid(
                slow,
                &Grid::Fixed {
                    bpm: 96.0,
                    origin_frame: 0.0,
                },
            )
            .unwrap();
        library
            .set_grid(
                fast,
                &Grid::Fixed {
                    bpm: 140.0,
                    origin_frame: 0.0,
                },
            )
            .unwrap();
        let house = library
            .search(&Query {
                min_bpm: Some(120.0),
                ..Query::default()
            })
            .unwrap();
        assert_eq!(house.len(), 1);
        assert_eq!(house[0].id, fast);
        let ada = library
            .search(&Query {
                text: Some("ada".into()),
                musical_key: Some("Am".into()),
                ..Query::default()
            })
            .unwrap();
        assert_eq!(ada.len(), 1);
        assert_eq!(ada[0].id, slow);
        let by_folder = library
            .search(&Query {
                text: Some("warm/".into()),
                ..Query::default()
            })
            .unwrap();
        assert_eq!(by_folder.len(), 1);
        assert_eq!(by_folder[0].id, slow);
        let listed = library
            .browse(&Query {
                min_bpm: Some(120.0),
                ..Query::default()
            })
            .unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, fast);
        assert_eq!(listed[0].bpm, Some(140.0));
        let literal = library
            .search(&Query {
                text: Some("100%".into()),
                ..Query::default()
            })
            .unwrap();
        assert!(literal.is_empty());
    }

    #[test]
    fn a_playlist_keeps_the_order_tracks_were_added() {
        let music = Music::new();
        music.write("a.wav", &[1, 0, 0, 0], "");
        music.write("b.wav", &[0, 1, 0, 0], "");
        let mut library = Library::memory().unwrap();
        let first = imported(&mut library, &music, "a.wav", "One", "Ada");
        let second = imported(&mut library, &music, "b.wav", "Two", "Bea");
        let playlist = library.create_playlist("open").unwrap();
        library.add_to_playlist(playlist, second).unwrap();
        library.add_to_playlist(playlist, first).unwrap();
        let tracks = library.playlist(playlist).unwrap();
        assert_eq!(
            tracks.iter().map(|track| track.id).collect::<Vec<_>>(),
            vec![second, first]
        );
        assert!(matches!(
            library.create_playlist("open"),
            Err(Error::DuplicatePlaylist)
        ));
    }

    #[test]
    fn a_playlist_is_listed_and_removed_without_the_track() {
        let music = Music::new();
        music.write("a.wav", &[1, 0, 0, 0], "");
        music.write("b.wav", &[0, 1, 0, 0], "");
        let mut library = Library::memory().unwrap();
        let first = imported(&mut library, &music, "a.wav", "One", "Ada");
        let second = imported(&mut library, &music, "b.wav", "Two", "Bea");
        library.set_cue(first, CueKind::Main, 12.25).unwrap();
        library.set_cue(first, CueKind::Memory, 40.0).unwrap();
        library.set_cue(second, CueKind::Hot(0), 8.0).unwrap();
        library
            .set_grid(
                first,
                &Grid::Fixed {
                    bpm: 128.0,
                    origin_frame: 0.0,
                },
            )
            .unwrap();

        assert!(matches!(
            library.create_playlist("   "),
            Err(Error::EmptyPlaylist)
        ));
        let friday = library.create_playlist("  Friday night  ").unwrap();
        let warmup = library.create_playlist("Warmup").unwrap();
        assert!(matches!(
            library.create_playlist("Friday night"),
            Err(Error::DuplicatePlaylist)
        ));
        assert_eq!(
            library.playlists().unwrap(),
            vec![
                Playlist {
                    id: friday,
                    name: "Friday night".into(),
                },
                Playlist {
                    id: warmup,
                    name: "Warmup".into(),
                },
            ]
        );

        library.add_to_playlist(friday, second).unwrap();
        library.add_to_playlist(friday, first).unwrap();
        library.add_to_playlist(friday, second).unwrap();
        let listed = library.browse_playlist(friday, &Query::default()).unwrap();
        assert_eq!(
            listed.iter().map(|hit| hit.id).collect::<Vec<_>>(),
            vec![second, first]
        );
        assert_eq!(listed[1].title, "One");
        assert_eq!(listed[1].bpm, Some(128.0));
        assert_eq!(
            library
                .playlist(friday)
                .unwrap()
                .iter()
                .map(|track| track.id)
                .collect::<Vec<_>>(),
            vec![second, first]
        );

        library.remove_from_playlist(friday, second).unwrap();
        assert_eq!(
            library
                .browse_playlist(friday, &Query::default())
                .unwrap()
                .iter()
                .map(|hit| hit.id)
                .collect::<Vec<_>>(),
            vec![first]
        );
        assert_eq!(library.track(second).unwrap().unwrap().title, "Two");
        assert_eq!(
            library
                .cues(second)
                .unwrap()
                .iter()
                .find(|cue| cue.kind == CueKind::Hot(0))
                .map(|cue| cue.position_frame),
            Some(8.0)
        );

        library.delete_playlist(friday).unwrap();
        assert_eq!(library.playlists().unwrap().len(), 1);
        assert!(library
            .playlists()
            .unwrap()
            .iter()
            .all(|row| row.id != friday));
        assert!(matches!(
            library.playlist(friday),
            Err(Error::UnknownPlaylist(_))
        ));
        assert!(matches!(
            library.browse_playlist(friday, &Query::default()),
            Err(Error::UnknownPlaylist(_))
        ));
        assert!(matches!(
            library.delete_playlist(friday),
            Err(Error::UnknownPlaylist(_))
        ));
        assert_eq!(library.track(first).unwrap().unwrap().title, "One");
        assert_eq!(library.track(second).unwrap().unwrap().title, "Two");
        let cues = library.cues(first).unwrap();
        assert_eq!(
            cues.iter()
                .find(|cue| cue.kind == CueKind::Main)
                .map(|cue| cue.position_frame),
            Some(12.25)
        );
        assert_eq!(
            cues.iter()
                .find(|cue| cue.kind == CueKind::Memory)
                .map(|cue| cue.position_frame),
            Some(40.0)
        );
        let Grid::Fixed { bpm, .. } = library.grid(first).unwrap().unwrap() else {
            panic!("the grid stays with the track");
        };
        assert!((bpm - 128.0).abs() < 1e-9);
    }

    #[test]
    fn a_key_and_tempo_range_filters_the_list_and_a_playlist() {
        let music = Music::new();
        music.write("warm.wav", &[1, 0, 0, 0], "");
        music.write("edge.wav", &[0, 1, 0, 0], "");
        music.write("low.wav", &[0, 0, 1, 0], "");
        music.write("high.wav", &[0, 0, 0, 1], "");
        music.write("other.wav", &[1, 1, 0, 0], "");
        music.write("bare.wav", &[0, 1, 1, 0], "");
        let mut library = Library::memory().unwrap();
        let warm = imported(&mut library, &music, "warm.wav", "Warm night", "Ada");
        let edge = imported(&mut library, &music, "edge.wav", "Cold night", "Bea");
        let low = imported(&mut library, &music, "low.wav", "Low", "Cy");
        let high = imported(&mut library, &music, "high.wav", "High", "Dee");
        let other = imported(&mut library, &music, "other.wav", "Other", "Eve");
        let bare = imported(&mut library, &music, "bare.wav", "Bare", "Fay");
        library.set_key(warm, Some("Am")).unwrap();
        library.set_key(edge, Some("Am")).unwrap();
        library.set_key(low, Some("Am")).unwrap();
        library.set_key(high, Some("Am")).unwrap();
        library.set_key(other, Some("F#m")).unwrap();
        for (id, bpm) in [
            (warm, 96.0),
            (edge, 120.0),
            (low, 95.0),
            (high, 121.0),
            (other, 100.0),
        ] {
            library
                .set_grid(
                    id,
                    &Grid::Fixed {
                        bpm,
                        origin_frame: 0.0,
                    },
                )
                .unwrap();
        }

        let range = Query {
            musical_key: Some("Am".into()),
            min_bpm: Some(96.0),
            max_bpm: Some(120.0),
            ..Query::default()
        };
        let ids = |hits: &[BrowseHit]| hits.iter().map(|hit| hit.id).collect::<Vec<_>>();
        let matched = library.browse(&range).unwrap();
        assert_eq!(ids(&matched), vec![warm, edge]);
        assert_eq!(matched[0].musical_key.as_deref(), Some("Am"));
        assert_eq!(matched[0].bpm, Some(96.0));
        assert_eq!(matched[1].bpm, Some(120.0));
        assert_eq!(
            library
                .search(&range)
                .unwrap()
                .iter()
                .map(|track| track.id)
                .collect::<Vec<_>>(),
            vec![warm, edge]
        );
        let narrowed = library
            .browse(&Query {
                text: Some("night".into()),
                musical_key: Some("Am".into()),
                min_bpm: Some(96.0),
                max_bpm: Some(100.0),
            })
            .unwrap();
        assert_eq!(ids(&narrowed), vec![warm]);

        let playlist = library.create_playlist("Friday").unwrap();
        for id in [other, bare, edge, warm, high, low] {
            library.add_to_playlist(playlist, id).unwrap();
        }
        assert_eq!(
            ids(&library.browse_playlist(playlist, &range).unwrap()),
            vec![edge, warm]
        );
        assert_eq!(
            ids(&library
                .browse_playlist(
                    playlist,
                    &Query {
                        text: Some("night".into()),
                        musical_key: Some("Am".into()),
                        min_bpm: Some(96.0),
                        max_bpm: Some(100.0),
                    },
                )
                .unwrap()),
            vec![warm]
        );

        let open = Query {
            musical_key: Some(String::new()),
            ..Query::default()
        };
        assert_eq!(
            ids(&library.browse(&open).unwrap()),
            vec![warm, edge, low, high, other, bare]
        );
        assert_eq!(
            ids(&library.browse_playlist(playlist, &open).unwrap()),
            vec![other, bare, edge, warm, high, low]
        );
        let blank_key = Query {
            musical_key: Some("  ".into()),
            min_bpm: Some(96.0),
            max_bpm: Some(120.0),
            ..Query::default()
        };
        assert_eq!(
            ids(&library.browse(&blank_key).unwrap()),
            vec![warm, edge, other]
        );
        assert_eq!(
            ids(&library.browse_playlist(playlist, &blank_key).unwrap()),
            vec![other, edge, warm]
        );
    }

    #[test]
    fn deleting_a_track_removes_its_cues() {
        let music = Music::new();
        music.write("one.wav", &[1, 2, 3, 4], "");
        let mut library = Library::memory().unwrap();
        let id = imported(&mut library, &music, "one.wav", "One", "Ada");
        library.set_cue(id, CueKind::Main, 10.0).unwrap();
        library.remove_track(id).unwrap();
        assert!(library.track(id).unwrap().is_none());
        assert!(library.cues(id).unwrap().is_empty());
        assert!(library
            .set_grid(
                id,
                &Grid::Flexible {
                    bpm: None,
                    beats: vec![],
                },
            )
            .is_err());
    }

    #[test]
    fn opening_an_existing_file_does_not_reset_it() {
        let music = Music::new();
        music.write("one.wav", &[1, 2, 3, 4], "");
        let path = music.dir.join("library.sqlite");
        let id = {
            let mut library = Library::open(&path).unwrap();
            imported(&mut library, &music, "one.wav", "One", "Ada")
        };
        let library = Library::open(&path).unwrap();
        assert_eq!(library.track(id).unwrap().unwrap().title, "One");
        assert_eq!(library.placements(id).unwrap()[0].relative_path, "one.wav");
    }

    #[test]
    fn a_scan_reads_tags_and_skips_an_unchanged_file() {
        let music = Music::new();
        let path = music.dir.join("ada").join("one.wav");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, info_wav(&[1, 2, 3, 4], "Warm", "Ada", "Night")).unwrap();
        music.write("bare.wav", &[5, 6, 7, 8], "");
        std::fs::write(music.dir.join("notes.txt"), b"not audio").unwrap();

        let mut library = Library::memory().unwrap();
        let root = library.add_root(&music.dir).unwrap();
        let first = library.scan(root).unwrap();
        assert_eq!(first.added, 2);
        assert_eq!(first.unchanged, 0);
        assert_eq!(first.skipped, 1);

        let id = library.track_at(root, "ada/one.wav").unwrap().unwrap();
        let track = library.track(id).unwrap().unwrap();
        assert_eq!(track.title, "Warm");
        assert_eq!(track.artist, "Ada");
        assert_eq!(track.album, "Night");
        assert_eq!(track.sample_rate, Some(48_000));
        assert_eq!(track.duration_frames, Some(4));
        library.set_cue(id, CueKind::Main, 12.25).unwrap();

        let bare = library.track_at(root, "bare.wav").unwrap().unwrap();
        assert_eq!(library.track(bare).unwrap().unwrap().title, "bare");

        let second = library.scan(root).unwrap();
        assert_eq!(second.added, 0);
        assert_eq!(second.updated, 0);
        assert_eq!(second.unchanged, 2);
        assert_eq!(library.cues(id).unwrap()[0].position_frame, 12.25);

        std::fs::write(&path, info_wav(&[9, 9, 9, 9, 9], "Warm", "Ada", "Night")).unwrap();
        let third = library.scan(root).unwrap();
        assert_eq!(third.updated, 1);
        assert_eq!(third.unchanged, 1);
        let replacement = library.track_at(root, "ada/one.wav").unwrap().unwrap();
        assert_ne!(replacement, id);
        assert_eq!(library.cues(id).unwrap()[0].position_frame, 12.25);
        assert_eq!(third.removed, 0);
    }

    #[test]
    fn a_scan_drops_a_missing_location_and_keeps_the_cues() {
        let music = Music::new();
        music.write("ada/one.wav", &[1, 2, 3, 4], "Ada");
        music.write("copies/one.wav", &[1, 2, 3, 4], "Bea");
        music.write("solo.wav", &[5, 6, 7, 8], "");
        let mut library = Library::memory().unwrap();
        let root = library.add_root(&music.dir).unwrap();
        let first = library.scan(root).unwrap();
        assert_eq!(first.added, 3);
        assert_eq!(first.removed, 0);

        let shared = library.track_at(root, "ada/one.wav").unwrap().unwrap();
        assert_eq!(
            library.track_at(root, "copies/one.wav").unwrap(),
            Some(shared)
        );
        let solo = library.track_at(root, "solo.wav").unwrap().unwrap();
        assert_ne!(solo, shared);
        library.set_cue(shared, CueKind::Main, 12.25).unwrap();
        library.set_cue(solo, CueKind::Hot(3), 40.0).unwrap();
        library.save_loop(shared, 10.0, 20.0).unwrap();
        library.save_loop(solo, 1.0, 2.0).unwrap();
        library
            .set_grid(
                shared,
                &Grid::Fixed {
                    bpm: 128.0,
                    origin_frame: 4.0,
                },
            )
            .unwrap();
        library
            .set_grid(
                solo,
                &Grid::Fixed {
                    bpm: 140.0,
                    origin_frame: 8.0,
                },
            )
            .unwrap();

        std::fs::remove_file(music.dir.join("ada").join("one.wav")).unwrap();
        std::fs::remove_file(music.dir.join("solo.wav")).unwrap();
        let report = library.scan(root).unwrap();
        assert_eq!(report.removed, 2);
        assert_eq!(report.unchanged, 1);
        assert_eq!(report.added, 0);
        assert_eq!(report.updated, 0);

        assert!(library.track_at(root, "ada/one.wav").unwrap().is_none());
        let kept = library.placements(shared).unwrap();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].relative_path, "copies/one.wav");
        assert_eq!(library.cues(shared).unwrap()[0].position_frame, 12.25);
        assert_eq!(library.loops(shared).unwrap()[0].start_frame, 10.0);
        assert_eq!(
            library.grid(shared).unwrap(),
            Some(Grid::Fixed {
                bpm: 128.0,
                origin_frame: 4.0,
            })
        );

        assert!(library.track(solo).unwrap().is_some());
        assert!(library.placements(solo).unwrap().is_empty());
        assert_eq!(library.cues(solo).unwrap()[0].position_frame, 40.0);
        assert_eq!(library.cues(solo).unwrap()[0].kind, CueKind::Hot(3));
        assert_eq!(library.loops(solo).unwrap()[0].end_frame, 2.0);
        assert_eq!(
            library.grid(solo).unwrap(),
            Some(Grid::Fixed {
                bpm: 140.0,
                origin_frame: 8.0,
            })
        );

        music.write("renamed.wav", &[5, 6, 7, 8], "later");
        let again = library.scan(root).unwrap();
        assert_eq!(again.added, 1);
        assert_eq!(again.removed, 0);
        assert_eq!(library.track_at(root, "renamed.wav").unwrap(), Some(solo));
        assert_eq!(library.cues(solo).unwrap()[0].position_frame, 40.0);
        assert_eq!(library.placements(solo).unwrap().len(), 1);
        assert_eq!(library.placements(shared).unwrap().len(), 1);
    }

    fn info_wav(samples: &[i16], title: &str, artist: &str, album: &str) -> Vec<u8> {
        let mut data = Vec::new();
        for sample in samples {
            data.extend(sample.to_le_bytes());
        }
        let mut fmt = Vec::new();
        fmt.extend(1u16.to_le_bytes());
        fmt.extend(1u16.to_le_bytes());
        fmt.extend(48_000u32.to_le_bytes());
        fmt.extend((48_000u32 * 2).to_le_bytes());
        fmt.extend(2u16.to_le_bytes());
        fmt.extend(16u16.to_le_bytes());
        let mut list = Vec::new();
        list.extend(b"INFO");
        info_field(&mut list, b"INAM", title);
        info_field(&mut list, b"IART", artist);
        info_field(&mut list, b"IPRD", album);
        let mut body = Vec::new();
        push_chunk(&mut body, b"fmt ", &fmt);
        push_chunk(&mut body, b"LIST", &list);
        push_chunk(&mut body, b"data", &data);
        let mut file = Vec::new();
        file.extend(b"RIFF");
        file.extend((body.len() as u32).to_le_bytes());
        file.extend(b"WAVE");
        file.extend(body);
        file
    }

    fn info_field(out: &mut Vec<u8>, id: &[u8; 4], text: &str) {
        let mut payload = text.as_bytes().to_vec();
        payload.push(0);
        push_chunk(out, id, &payload);
    }

    fn push_chunk(out: &mut Vec<u8>, id: &[u8; 4], payload: &[u8]) {
        out.extend(id);
        out.extend((payload.len() as u32).to_le_bytes());
        out.extend(payload);
        if payload.len() % 2 == 1 {
            out.push(0);
        }
    }
}
