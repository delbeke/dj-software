//! The track catalogue. Playlists, search, and filters are queries against
//! SQLite. Analysis results live in the same file, so a backup of the database
//! keeps the grid, the cues, and the waveform summary.
//!
//! A track is an audio hash. Where the file sits is a library root plus a
//! relative path, so moving the music folder changes one row. The engine does
//! not open this. A caller hands it a location and, later, the frames the deck
//! should jump to.

mod edit;
mod fold;
mod hash;
mod history;
mod scan;
mod schema;
mod tags;
mod tree;

pub use edit::TrackEdit;
pub use fold::fold;
pub use history::{PlayHit, SessionSummary};
pub use scan::Scan;
pub use tags::{read_tags, ExtraTags, FileFacts};
pub use tree::{EntryHit, Node, NodeEdit, NodeKind};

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
    BeatOrder,
    LoopOrder,
    UnknownLoop(i64),
    Schema(i64),
    Io(std::io::Error),
    NotAudio,
    EmptyAudio,
    BadPath,
    BadRoot,
    UnknownRoot(i64),
    /// The node is a folder or a smart playlist, so it has no entries of its own.
    NotAPlaylist(i64),
    /// Only a folder holds other nodes.
    NotAFolder(i64),
    /// A folder cannot move into itself or into a folder inside it.
    Cycle,
    /// A locked playlist keeps its name and its entries.
    Locked(i64),
    /// An entry id that is not in this playlist, or an order that is not
    /// the playlist's own entries.
    BadEntries,
    /// An order for the pinned list that is not exactly the pinned playlists.
    BadPins,
    UnknownSession(i64),
    /// The file is not under any library root.
    OutsideRoots,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Sqlite(err) => write!(f, "{err}"),
            Error::UnknownTrack(id) => write!(f, "no track {id}"),
            Error::UnknownPlaylist(id) => write!(f, "no playlist {id}"),
            Error::EmptyPlaylist => write!(f, "a playlist needs a name"),
            Error::DuplicatePlaylist => write!(f, "that folder already has that name"),
            Error::HotCueSlot(slot) => write!(f, "hot cue slot {slot} is outside 0..8"),
            Error::EmptyGrid => write!(f, "a flexible grid needs at least one beat"),
            Error::BeatOrder => write!(f, "the beats of a flexible grid do not run forward"),
            Error::LoopOrder => write!(f, "a loop ends after it starts"),
            Error::UnknownLoop(id) => write!(f, "no loop {id}"),
            Error::Schema(version) => write!(f, "unsupported library schema {version}"),
            Error::Io(err) => write!(f, "{err}"),
            Error::NotAudio => write!(f, "unrecognised audio file"),
            Error::EmptyAudio => write!(f, "the audio payload is empty"),
            Error::BadPath => write!(f, "a location has to stay inside its library root"),
            Error::BadRoot => write!(f, "a library root has to be a folder"),
            Error::UnknownRoot(id) => write!(f, "no library root {id}"),
            Error::NotAPlaylist(id) => write!(f, "{id} is not a playlist"),
            Error::NotAFolder(id) => write!(f, "{id} is not a folder"),
            Error::Cycle => write!(f, "a folder cannot move inside itself"),
            Error::Locked(id) => write!(f, "playlist {id} is locked"),
            Error::BadEntries => write!(f, "those entries are not this playlist's"),
            Error::BadPins => write!(f, "those are not the pinned playlists"),
            Error::UnknownSession(id) => write!(f, "no session {id}"),
            Error::OutsideRoots => write!(f, "the file is not under a library root"),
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
    pub genre: String,
    pub year: Option<i64>,
    pub label: String,
    pub comment: String,
    /// `0` is unrated, `5` is the most.
    pub rating: u8,
    pub colour: Option<String>,
    /// Played somewhere, until someone resets it. History is separate.
    pub played: bool,
    pub play_count: i64,
    pub last_played_ms: Option<i64>,
    pub added_ms: Option<i64>,
    pub stored: StoredAnalysis,
    /// The first location, whether or not the file is still there.
    pub path: Option<PathBuf>,
}

/// What analysis has written for a row, so the host can tell whether the
/// track still waits for the analyser without a second query per row.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct StoredAnalysis {
    pub grid: bool,
    pub grid_analyser: Option<i64>,
    /// The first bytes of the waveform picture, where its format is marked.
    pub wave_head: Vec<u8>,
    pub key: bool,
    pub loudness: bool,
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
    Flexible { bpm: Option<f64>, beats: Vec<Beat> },
}

/// One beat of a flexible grid. A `number` that divides by 4 is the first beat
/// of a bar. The next beat is one higher, and more where a bar starts early.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Beat {
    pub number: i64,
    pub frame: f64,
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
    /// The out point of a hot loop. `position_frame` is its in point. Only a
    /// pad holds one.
    pub end_frame: Option<f64>,
    /// The hot loop turns on when the playhead reaches its in point.
    pub auto: bool,
}

/// A saved loop. Inclusive start, exclusive end, in source frames.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SavedLoop {
    pub id: i64,
    pub start_frame: f64,
    pub end_frame: f64,
}

/// A part of the arrangement, in source frames.
#[derive(Debug, Clone, PartialEq)]
pub struct Phrase {
    pub start_frame: f64,
    pub end_frame: f64,
    /// `intro`, `up`, `down`, `verse`, `bridge`, `chorus`, or `outro`, which
    /// are the names rekordbox has. The schema refuses another one.
    pub kind: String,
}

/// A browse. Empty fields do not narrow the list. A smart playlist stores one.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Query {
    pub text: Option<String>,
    pub musical_key: Option<String>,
    pub min_bpm: Option<f64>,
    pub max_bpm: Option<f64>,
    /// The whole genre, ignoring case.
    pub genre: Option<String>,
    /// `Some(false)` keeps only tracks that have not been played.
    pub played: Option<bool>,
}

/// An open catalogue. Methods take `&mut self` because a write is a transaction.
pub struct Library {
    conn: Connection,
}

impl Library {
    /// Open or create the file and bring it up to [`SCHEMA_VERSION`].
    ///
    /// The file is in write-ahead mode, so one connection can read while
    /// another writes: a slow search on one does not hold up a deck load on
    /// the other. A connection that finds the file busy waits a few seconds
    /// before it gives up.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let conn = Connection::open(path)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        Self::from_connection(conn)
    }

    /// Write everything the log holds into the file and empty the log, so a
    /// copy of the file alone is the whole catalogue. The host calls it when
    /// it stops.
    pub fn checkpoint(&self) -> Result<()> {
        self.conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
        Ok(())
    }

    /// A private database for tests and for a host that has not chosen a file.
    pub fn memory() -> Result<Self> {
        Self::from_connection(Connection::open_in_memory()?)
    }

    fn from_connection(conn: Connection) -> Result<Self> {
        conn.execute_batch("PRAGMA foreign_keys = ON;")?;
        fold::register(&conn)?;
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
        let Some(mut version) = version else {
            let tx = self.conn.unchecked_transaction()?;
            tx.execute_batch(&schema::create())?;
            tx.execute(
                "INSERT INTO schema_version (version) VALUES (?1)",
                [schema::VERSION],
            )?;
            tx.commit()?;
            return Ok(());
        };
        if !(1..=schema::VERSION).contains(&version) {
            return Err(Error::Schema(version));
        }
        while version < schema::VERSION {
            let tx = self.conn.unchecked_transaction()?;
            match version {
                1 => tx.execute_batch(schema::TO_2)?,
                2 => tx.execute_batch(&schema::to_3())?,
                3 => tx.execute_batch(schema::TO_4)?,
                4 => tx.execute_batch(schema::TO_5)?,
                5 => tx.execute_batch(schema::TO_6)?,
                6 => tx.execute_batch(&schema::to_7())?,
                7 => tx.execute_batch(schema::TO_8)?,
                8 => tx.execute_batch(schema::TO_9)?,
                other => return Err(Error::Schema(other)),
            }
            version += 1;
            tx.execute("UPDATE schema_version SET version = ?1", [version])?;
            tx.commit()?;
        }
        self.compact_if_due();
        Ok(())
    }

    /// Give back the space the pictures left behind in `tracks`, once.
    /// [`schema::TO_8`] marks the file with [`schema::COMPACT_DUE`], and the
    /// mark stays until a `VACUUM` succeeds, so a file that was busy or short
    /// of disk space is compacted on a later open instead. A failure does not
    /// stop the catalogue from opening. In write-ahead mode the copy goes
    /// through the log, so that is emptied too.
    fn compact_if_due(&self) {
        let due = self
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))
            .is_ok_and(|mark| mark == schema::COMPACT_DUE);
        if due && self.conn.execute_batch("VACUUM").is_ok() {
            let _ = self.conn.execute_batch(
                "PRAGMA user_version = 0; PRAGMA wal_checkpoint(TRUNCATE);",
            );
        }
    }

    /// Write a whole copy of the catalogue at `from` to `to`, which must not
    /// exist, with what is still in the log. The original is not changed, and
    /// others can go on writing to it.
    pub fn copy_file(from: impl AsRef<Path>, to: impl AsRef<Path>) -> Result<()> {
        let conn = Connection::open_with_flags(from, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.execute("VACUUM INTO ?1", [to.as_ref().to_string_lossy()])?;
        Ok(())
    }

    /// The schema version of the catalogue at `path`, read without changing
    /// it, or `None` when there is no catalogue there yet. A caller can say
    /// that an upgrade is coming before [`Library::open`] runs it.
    pub fn stored_version(path: impl AsRef<Path>) -> Result<Option<i64>> {
        let path = path.as_ref();
        if !path.exists() {
            return Ok(None);
        }
        let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        let exists: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'schema_version')",
            [],
            |row| row.get(0),
        )?;
        if !exists {
            return Ok(None);
        }
        Ok(conn
            .query_row("SELECT version FROM schema_version LIMIT 1", [], |row| row.get(0))
            .optional()?)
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
        self.import_with(root_id, relative_path, draft, None)
    }

    /// [`Self::import`], with the tags a scan reads beyond the title. `None`
    /// leaves those fields as they are. A field the screen has edited keeps
    /// the edit either way.
    pub fn import_with(
        &mut self,
        root_id: i64,
        relative_path: &str,
        draft: TrackDraft<'_>,
        extra: Option<&ExtraTags>,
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
                write_tags(&tx, track_id, draft, extra)?;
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
            None => {
                let id = tx.query_row(
                    "INSERT INTO tracks
                        (audio_hash, title, artist, album, duration_frames, sample_rate, added_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                     RETURNING id",
                    params![
                        hash.as_slice(),
                        draft.title,
                        draft.artist,
                        draft.album,
                        draft.duration_frames,
                        draft.sample_rate.map(i64::from),
                        now_ms(),
                    ],
                    |row| row.get(0),
                )?;
                if extra.is_some() {
                    write_tags(&tx, id, draft, extra)?;
                }
                id
            }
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

    /// The root a file sits under, and its path inside that root.
    /// A file outside every root is `None`.
    pub fn root_of(&self, path: &Path) -> Result<Option<(i64, String)>> {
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
            if let Ok(relative) = normalize_relative(&relative) {
                return Ok(Some((root.id, relative)));
            }
        }
        Ok(None)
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

    /// The track with this audio, wherever its files are.
    pub fn track_with_hash(&self, hash: &[u8; 32]) -> Result<Option<i64>> {
        self.conn
            .query_row(
                "SELECT id FROM tracks WHERE audio_hash = ?1",
                [hash.as_slice()],
                |row| row.get(0),
            )
            .optional()
            .map_err(Error::from)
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
            .query_row(
                &format!("SELECT {TRACK} FROM tracks WHERE id = ?1"),
                [id],
                read_track,
            )
            .optional()
            .map_err(Error::from)
    }

    /// The analyser's key. A key typed on the screen stays.
    pub fn set_key(&mut self, track_id: i64, musical_key: Option<&str>) -> Result<()> {
        self.require_track(track_id)?;
        self.conn.execute(
            "UPDATE tracks SET musical_key = ?2 WHERE id = ?1 AND instr(edited, ',key,') = 0",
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
            "INSERT OR REPLACE INTO waveforms (track_id, head, peaks) VALUES (?1, ?2, ?3)",
            params![track_id, &peaks[..peaks.len().min(schema::HEAD_BYTES)], peaks],
        )?;
        Ok(())
    }

    /// Whether the stored picture starts with `prefix`. The blob itself stays
    /// in the database, so a scan can skip a picture it already understands.
    /// A short prefix is read from the head, without loading the picture.
    pub fn waveform_starts_with(&self, track_id: i64, prefix: &[u8]) -> Result<bool> {
        let column = if prefix.len() <= schema::HEAD_BYTES { "head" } else { "peaks" };
        let stored: Option<Option<Vec<u8>>> = self
            .conn
            .query_row(
                &format!("SELECT substr({column}, 1, ?2) FROM waveforms WHERE track_id = ?1"),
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
                let forward = |pair: &[Beat]| pair[0].number < pair[1].number && pair[0].frame < pair[1].frame;
                if !beats.iter().all(|beat| beat.frame.is_finite()) || !beats.windows(2).all(forward) {
                    return Err(Error::BeatOrder);
                }
                (
                    "flexible",
                    *bpm,
                    beats.first().map(|beat| beat.frame),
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
            let mut insert = tx.prepare("INSERT INTO beats (track_id, beat_index, frame) VALUES (?1, ?2, ?3)")?;
            for beat in beats {
                insert.execute(params![track_id, beat.number, beat.frame])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Forget the grid, so the analyser measures the track again.
    pub fn clear_grid(&mut self, track_id: i64) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute("DELETE FROM beats WHERE track_id = ?1", [track_id])?;
        tx.execute("DELETE FROM grids WHERE track_id = ?1", [track_id])?;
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
            .prepare("SELECT beat_index, frame FROM beats WHERE track_id = ?1 ORDER BY beat_index")?;
        let beats = statement
            .query_map([track_id], |row| Ok(Beat { number: row.get(0)?, frame: row.get(1)? }))?
            .collect::<rusqlite::Result<Vec<Beat>>>()?;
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

    /// Store a loop on a pad, replacing whatever the pad held. Calling the
    /// pad turns the loop on, and with `auto` so does the playhead reaching
    /// its in point. A range that does not run forward is refused.
    pub fn set_hot_loop(
        &mut self,
        track_id: i64,
        slot: u8,
        start_frame: f64,
        end_frame: f64,
        auto: bool,
    ) -> Result<i64> {
        self.require_track(track_id)?;
        let (kind_name, slot) = cue_columns(CueKind::Hot(slot))?;
        if !(start_frame.is_finite() && end_frame.is_finite() && end_frame > start_frame) {
            return Err(Error::LoopOrder);
        }
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "DELETE FROM cues WHERE track_id = ?1 AND kind = ?2 AND slot IS ?3",
            params![track_id, kind_name, slot],
        )?;
        let id = tx.query_row(
            "INSERT INTO cues (track_id, kind, slot, position_frame, end_frame, auto)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6) RETURNING id",
            params![track_id, kind_name, slot, start_frame, end_frame, auto],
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
            "SELECT id, kind, slot, position_frame, end_frame, auto FROM cues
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
                    end_frame: match kind {
                        CueKind::Hot(_) => row.get(4)?,
                        _ => None,
                    },
                    auto: row.get(5)?,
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

    /// Put these phrases in the place of the ones the track has.
    pub fn set_phrases(&mut self, track_id: i64, phrases: &[Phrase]) -> Result<()> {
        self.require_track(track_id)?;
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM phrases WHERE track_id = ?1", [track_id])?;
        for phrase in phrases {
            tx.execute(
                "INSERT INTO phrases (track_id, start_frame, end_frame, kind) VALUES (?1, ?2, ?3, ?4)",
                params![track_id, phrase.start_frame, phrase.end_frame, phrase.kind],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// The phrases of a track in the order they are played.
    pub fn phrases(&self, track_id: i64) -> Result<Vec<Phrase>> {
        let mut statement = self.conn.prepare(
            "SELECT start_frame, end_frame, kind FROM phrases WHERE track_id = ?1 ORDER BY start_frame",
        )?;
        let phrases = statement
            .query_map([track_id], |row| {
                Ok(Phrase {
                    start_frame: row.get(0)?,
                    end_frame: row.get(1)?,
                    kind: row.get(2)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(phrases)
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
        let genre = query_genre(query);
        let sql = format!(
            "SELECT {TRACK} FROM tracks
             LEFT JOIN grids ON grids.track_id = tracks.id
             WHERE {MATCH}
             ORDER BY artist, title, tracks.id"
        );
        let mut statement = self.conn.prepare(&sql)?;
        let tracks = statement
            .query_map(
                params![pattern, key, query.min_bpm, query.max_bpm, genre, query.played],
                read_track,
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(tracks)
    }

    /// The same filter as [`Library::search`], without the waveform blob.
    pub fn browse(&self, query: &Query) -> Result<Vec<BrowseHit>> {
        self.browse_first(query, None)
    }

    /// [`Library::browse`], stopping after `limit` rows when there is one.
    pub fn browse_first(&self, query: &Query, limit: Option<usize>) -> Result<Vec<BrowseHit>> {
        let pattern = query_pattern(query);
        let key = query_key(query);
        let genre = query_genre(query);
        let limit = limit.map_or(-1, |limit| i64::try_from(limit).unwrap_or(i64::MAX));
        let sql = format!(
            "SELECT {HIT}
             FROM tracks
             LEFT JOIN grids ON grids.track_id = tracks.id
             WHERE {MATCH}
             ORDER BY artist, title, tracks.id
             LIMIT ?7"
        );
        let mut statement = self.conn.prepare(&sql)?;
        let rows = statement
            .query_map(
                params![pattern, key, query.min_bpm, query.max_bpm, genre, query.played, limit],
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

}

fn cue_columns(kind: CueKind) -> Result<(&'static str, Option<i64>)> {
    match kind {
        CueKind::Main => Ok(("main", None)),
        CueKind::Hot(slot) if slot < 8 => Ok(("hot", Some(i64::from(slot)))),
        CueKind::Hot(slot) => Err(Error::HotCueSlot(slot)),
        CueKind::Memory => Ok(("memory", None)),
    }
}

/// The columns [`read_track`] reads, in its order. The picture comes from
/// `waveforms`.
const TRACK: &str = "tracks.id, tracks.audio_hash, tracks.title, tracks.artist, tracks.album,
    tracks.duration_frames, tracks.sample_rate, tracks.musical_key, tracks.loudness_lufs,
    (SELECT peaks FROM waveforms WHERE waveforms.track_id = tracks.id), tracks.peak";

/// The columns [`read_hit`] reads, in its order. `grids` is joined.
const HIT: &str = "tracks.id, tracks.title, tracks.artist, tracks.album,
    tracks.musical_key, tracks.duration_frames, tracks.sample_rate, grids.bpm,
    tracks.genre, tracks.year, tracks.label, tracks.comment, tracks.rating,
    tracks.colour, tracks.played,
    (SELECT COUNT(*) FROM plays WHERE plays.track_id = tracks.id),
    (SELECT MAX(played_ms) FROM plays WHERE plays.track_id = tracks.id),
    tracks.added_ms, grids.track_id IS NOT NULL, grids.analyser,
    (SELECT head FROM waveforms WHERE waveforms.track_id = tracks.id),
    tracks.musical_key IS NOT NULL,
    tracks.loudness_lufs IS NOT NULL AND tracks.peak IS NOT NULL,
    (SELECT roots.path || char(0) || locations.relative_path
     FROM locations JOIN roots ON roots.id = locations.root_id
     WHERE locations.track_id = tracks.id ORDER BY locations.id LIMIT 1)";

/// `?1` the folded words as a JSON list, `?2` key, `?3` and `?4` the tempo
/// range, `?5` genre, `?6` played. Every word has to be somewhere in the
/// track's folded words, in any order.
const MATCH: &str = "
(?1 IS NULL OR tracks.id IN (
    SELECT track_id FROM track_words WHERE NOT EXISTS (
        SELECT 1 FROM json_each(?1) WHERE instr(track_words.words, json_each.value) = 0
    )
))
  AND (?2 IS NULL OR tracks.musical_key = ?2)
  AND (?3 IS NULL OR grids.bpm >= ?3)
  AND (?4 IS NULL OR grids.bpm <= ?4)
  AND (?5 IS NULL OR tracks.genre = ?5 COLLATE NOCASE)
  AND (?6 IS NULL OR tracks.played = ?6)";

/// The search's folded words as a JSON list for [`MATCH`], or `None` when it
/// has none. A folded word is only ASCII letters and digits, so it needs no
/// escaping.
fn query_pattern(query: &Query) -> Option<String> {
    let words = fold::words(query.text.as_deref().unwrap_or(""));
    if words.is_empty() {
        return None;
    }
    let quoted: Vec<String> = words.iter().map(|word| format!("\"{word}\"")).collect();
    Some(format!("[{}]", quoted.join(",")))
}

/// A blank key is no constraint. Anything else is the stored key, exactly.
fn query_key(query: &Query) -> Option<&str> {
    query
        .musical_key
        .as_deref()
        .map(str::trim)
        .filter(|key| !key.is_empty())
}

fn query_genre(query: &Query) -> Option<&str> {
    query
        .genre
        .as_deref()
        .map(str::trim)
        .filter(|genre| !genre.is_empty())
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

/// Tags from the file. A field named in `edited` was set on the screen, and
/// the file does not overwrite it.
fn write_tags(
    tx: &rusqlite::Transaction<'_>,
    id: i64,
    draft: TrackDraft<'_>,
    extra: Option<&ExtraTags>,
) -> Result<()> {
    tx.execute(
        "UPDATE tracks
         SET title = CASE WHEN instr(edited, ',title,') > 0 THEN title ELSE ?2 END,
             artist = CASE WHEN instr(edited, ',artist,') > 0 THEN artist ELSE ?3 END,
             album = CASE WHEN instr(edited, ',album,') > 0 THEN album ELSE ?4 END,
             duration_frames = ?5, sample_rate = ?6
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
    if let Some(extra) = extra {
        tx.execute(
            "UPDATE tracks
             SET genre = CASE WHEN instr(edited, ',genre,') > 0 THEN genre ELSE ?2 END,
                 year = CASE WHEN instr(edited, ',year,') > 0 THEN year ELSE ?3 END,
                 label = CASE WHEN instr(edited, ',label,') > 0 THEN label ELSE ?4 END,
                 comment = CASE WHEN instr(edited, ',comment,') > 0 THEN comment ELSE ?5 END
             WHERE id = ?1",
            params![id, extra.genre, extra.year, extra.label, extra.comment],
        )?;
    }
    Ok(())
}

/// Reads [`HIT`] starting at column `at`, so a query can put its own
/// columns in front.
fn read_hit_at(row: &rusqlite::Row<'_>, at: usize) -> rusqlite::Result<BrowseHit> {
    let rate: Option<i64> = row.get(at + 6)?;
    let rating: i64 = row.get(at + 12)?;
    Ok(BrowseHit {
        id: row.get(at)?,
        title: row.get(at + 1)?,
        artist: row.get(at + 2)?,
        album: row.get(at + 3)?,
        musical_key: row.get(at + 4)?,
        duration_frames: row.get(at + 5)?,
        sample_rate: rate.and_then(|rate| u32::try_from(rate).ok()),
        bpm: row.get(at + 7)?,
        genre: row.get(at + 8)?,
        year: row.get(at + 9)?,
        label: row.get(at + 10)?,
        comment: row.get(at + 11)?,
        rating: rating.clamp(0, 5) as u8,
        colour: row.get(at + 13)?,
        played: row.get(at + 14)?,
        play_count: row.get(at + 15)?,
        last_played_ms: row.get(at + 16)?,
        added_ms: row.get(at + 17)?,
        stored: StoredAnalysis {
            grid: row.get(at + 18)?,
            grid_analyser: row.get(at + 19)?,
            wave_head: row.get::<_, Option<Vec<u8>>>(at + 20)?.unwrap_or_default(),
            key: row.get(at + 21)?,
            loudness: row.get(at + 22)?,
        },
        path: row
            .get::<_, Option<String>>(at + 23)?
            .and_then(|text| {
                text.split_once('\0')
                    .map(|(root, relative)| joined(root, relative))
            }),
    })
}

fn read_hit(row: &rusqlite::Row<'_>) -> rusqlite::Result<BrowseHit> {
    read_hit_at(row, 0)
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok())
        .unwrap_or(0)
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
        let v1 = schema::version_2()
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
                    beats: beats(&[(0, 10.0), (1, 20.5), (4, 31.0)]),
                },
            )
            .unwrap();
        assert_eq!(
            library.grid(id).unwrap(),
            Some(Grid::Flexible {
                bpm: Some(93.0),
                beats: beats(&[(0, 10.0), (1, 20.5), (4, 31.0)]),
            })
        );
        for wrong in [[(0, 10.0), (1, 10.0)], [(1, 10.0), (1, 20.0)], [(0, 10.0), (1, f64::NAN)]] {
            let grid = Grid::Flexible { bpm: None, beats: beats(&wrong) };
            assert!(matches!(library.set_grid(id, &grid), Err(Error::BeatOrder)));
        }
        assert!(library.grid(id).unwrap().is_some(), "a refused grid leaves the old one");
        library.set_grid(id, &Grid::Fixed { bpm: 120.0, origin_frame: 0.0 }).unwrap();
        let left: i64 = library
            .conn
            .query_row("SELECT count(*) FROM beats", [], |row| row.get(0))
            .unwrap();
        assert_eq!(left, 0, "one tempo has no beats of its own");
    }

    fn beats(list: &[(i64, f64)]) -> Vec<Beat> {
        list.iter().map(|&(number, frame)| Beat { number, frame }).collect()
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
        assert!(library.cues(id).unwrap().iter().all(|cue| cue.end_frame.is_none()));
        library.set_hot_loop(id, 7, 250.0, 750.5, true).unwrap();
        assert!(library.set_hot_loop(id, 6, 10.0, 10.0, false).is_err());
        assert!(library.set_hot_loop(id, 8, 10.0, 20.0, false).is_err());
        let pad = library.cues(id).unwrap()[2];
        assert_eq!(pad.kind, CueKind::Hot(7));
        assert_eq!((pad.position_frame, pad.end_frame), (250.0, Some(750.5)));
        assert!(pad.auto);
        assert_eq!(library.cues(id).unwrap().len(), 3, "the loop replaced the pad");
        library.set_cue(id, CueKind::Hot(7), 200.0).unwrap();
        assert_eq!(library.cues(id).unwrap()[2].end_frame, None);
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

    fn found(library: &Library, text: &str) -> Vec<i64> {
        library
            .browse(&Query {
                text: Some(text.into()),
                ..Query::default()
            })
            .unwrap()
            .into_iter()
            .map(|hit| hit.id)
            .collect()
    }

    #[test]
    fn search_ignores_accents_marks_and_word_order() {
        let music = Music::new();
        music.write("a.wav", &[1, 1, 1, 1], "");
        music.write("b.wav", &[2, 2, 2, 2], "");
        music.write("c.wav", &[3, 3, 3, 3], "");
        music.write("d.wav", &[4, 4, 4, 4], "");
        let mut library = Library::memory().unwrap();
        let celine = imported(&mut library, &music, "a.wav", "Pour que tu m'aimes encore", "Céline Dion");
        let acdc = imported(&mut library, &music, "b.wav", "Thunderstruck", "AC/DC");
        let daft = imported(&mut library, &music, "c.wav", "Around the World", "Daft Punk");
        let bjork = imported(&mut library, &music, "d.wav", "Jóga", "Björk");
        assert_eq!(found(&library, "celine"), [celine]);
        assert_eq!(found(&library, "CÉLINE"), [celine]);
        assert_eq!(found(&library, "dion  celine"), [celine], "any order");
        assert_eq!(found(&library, "maimes"), [celine], "a mark joins its neighbours");
        assert_eq!(found(&library, "acdc"), [acdc]);
        assert_eq!(found(&library, "ac dc"), [acdc]);
        assert_eq!(found(&library, "AC/DC"), [acdc]);
        assert_eq!(found(&library, "around daft"), [daft], "words from two fields");
        assert_eq!(found(&library, "bjork joga"), [bjork]);
        assert!(found(&library, "daft celine").is_empty(), "every word has to match");
        assert_eq!(found(&library, "!!!").len(), 4, "nothing to match narrows nothing");
        let first = library.browse_first(&Query::default(), Some(2)).unwrap();
        assert_eq!(first.len(), 2);
        assert_eq!(first[0].id, acdc, "in artist order");
    }

    #[test]
    fn search_follows_edits_and_files() {
        let music = Music::new();
        music.write("crates/one.wav", &[1, 1, 1, 1], "");
        music.write("Été/again.wav", &[1, 1, 1, 1], "");
        let mut library = Library::memory().unwrap();
        let id = imported(&mut library, &music, "crates/one.wav", "Plain", "Nobody");
        assert_eq!(found(&library, "crates one"), [id], "folder and file stay two words");
        library
            .edit_tracks(
                &[id],
                &TrackEdit {
                    title: Some("Señorita".into()),
                    ..TrackEdit::default()
                },
            )
            .unwrap();
        assert_eq!(found(&library, "senorita"), [id]);
        assert!(found(&library, "plain").is_empty(), "the old title is gone");
        let again = imported(&mut library, &music, "Été/again.wav", "Señorita", "Nobody");
        assert_eq!(again, id, "the same audio is the same track");
        assert_eq!(found(&library, "ete"), [id], "a second file is searched too");
    }

    #[test]
    fn a_checkpoint_leaves_the_whole_catalogue_in_the_file() {
        let music = Music::new();
        let db = music.dir.join("catalogue.sqlite");
        let wal = music.dir.join("catalogue.sqlite-wal");
        let mut library = Library::open(&db).unwrap();
        music.write("a.wav", &[1, 1, 1, 1], "");
        imported(&mut library, &music, "a.wav", "Kept", "Ada");
        assert!(std::fs::metadata(&wal).unwrap().len() > 0, "the edit is in the log");
        library.checkpoint().unwrap();
        assert_eq!(std::fs::metadata(&wal).unwrap().len(), 0);
        let copy = music.dir.join("copy.sqlite");
        std::fs::copy(&db, &copy).unwrap();
        let backup = Library::open(&copy).unwrap();
        assert_eq!(found(&backup, "kept"), [1], "a copy of the file alone has it");
    }

    #[test]
    fn version_6_fills_the_search_words() {
        let conn = Connection::open_in_memory().unwrap();
        fold::register(&conn).unwrap();
        conn.execute_batch(&schema::version_6()).unwrap();
        conn.execute("INSERT INTO schema_version (version) VALUES (6)", []).unwrap();
        conn.execute_batch(
            "INSERT INTO roots (id, path) VALUES (1, 'C:/music');
             INSERT INTO tracks (id, audio_hash, title, artist) VALUES (1, zeroblob(32), 'Jóga', 'Björk');
             INSERT INTO locations (track_id, root_id, relative_path, size_bytes, modified_ms)
             VALUES (1, 1, 'Électro/joga.flac', 0, 0);",
        )
        .unwrap();
        let library = Library::from_connection(conn).unwrap();
        assert_eq!(found(&library, "bjork"), [1]);
        assert_eq!(found(&library, "electro"), [1]);
    }

    #[test]
    fn version_7_moves_the_pictures_out_of_the_tracks() {
        let conn = Connection::open_in_memory().unwrap();
        fold::register(&conn).unwrap();
        conn.execute_batch(&schema::version_7()).unwrap();
        conn.execute("INSERT INTO schema_version (version) VALUES (7)", []).unwrap();
        conn.execute_batch(
            "INSERT INTO tracks (id, audio_hash, title, waveform, peak)
             VALUES (1, zeroblob(32), 'Drawn', x'5746010203', 0.9);
             INSERT INTO tracks (id, audio_hash, title) VALUES (2, randomblob(32), 'Bare');",
        )
        .unwrap();
        let mut library = Library::from_connection(conn).unwrap();
        let drawn = library.track(1).unwrap().unwrap();
        assert_eq!(drawn.waveform, [0x57, 0x46, 1, 2, 3]);
        assert_eq!(drawn.peak, Some(0.9), "the columns after the picture still line up");
        assert!(library.track(2).unwrap().unwrap().waveform.is_empty());
        assert!(library.waveform_starts_with(1, b"WF").unwrap());
        let column: bool = library
            .conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info('tracks') WHERE name = 'waveform')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(!column, "the old column is gone");
        let hits = library.browse(&Query::default()).unwrap();
        let head = |id: i64| hits.iter().find(|hit| hit.id == id).unwrap().stored.wave_head.clone();
        assert_eq!(head(1), [0x57, 0x46, 1, 2, 3]);
        assert!(head(2).is_empty());
        library.set_waveform(2, &[7; 20]).unwrap();
        library.set_waveform(2, &[8; 12]).unwrap();
        assert_eq!(library.track(2).unwrap().unwrap().waveform, [8; 12], "a new picture replaces the old");
        assert!(library.waveform_starts_with(2, &[8; 8]).unwrap(), "from the head");
        assert!(library.waveform_starts_with(2, &[8; 12]).unwrap(), "longer than the head");
        assert!(!library.waveform_starts_with(2, &[8; 13]).unwrap());
        let hits = library.browse(&Query::default()).unwrap();
        let head2 = hits.iter().find(|hit| hit.id == 2).unwrap().stored.wave_head.clone();
        assert_eq!(head2, [8; 8], "a row reads the head only");
        library.remove_track(1).unwrap();
        let left: i64 = library
            .conn
            .query_row("SELECT COUNT(*) FROM waveforms", [], |row| row.get(0))
            .unwrap();
        assert_eq!(left, 1, "a removed track takes its picture along");
        assert_eq!(user_version(&library), 0, "the move was compacted");
    }

    #[test]
    fn version_8_gains_phrases_that_go_with_the_track() {
        let conn = Connection::open_in_memory().unwrap();
        fold::register(&conn).unwrap();
        conn.execute_batch(&schema::version_8()).unwrap();
        conn.execute_batch(
            "INSERT INTO schema_version (version) VALUES (8);
             INSERT INTO tracks (id, audio_hash) VALUES (1, zeroblob(32));",
        )
        .unwrap();
        let mut library = Library::from_connection(conn).unwrap();
        assert!(library.phrases(1).unwrap().is_empty());
        let phrase = |start_frame, end_frame, kind: &str| Phrase { start_frame, end_frame, kind: kind.into() };
        library.set_phrases(1, &[phrase(0.0, 10.0, "intro")]).unwrap();
        // Out of order, as nothing promises one.
        let next = [phrase(8.0, 20.0, "chorus"), phrase(0.5, 8.0, "verse")];
        library.set_phrases(1, &next).unwrap();
        assert_eq!(library.phrases(1).unwrap(), [next[1].clone(), next[0].clone()]);
        assert!(library.set_phrases(1, &[phrase(0.0, 1.0, "solo")]).is_err(), "no such name");
        assert_eq!(library.phrases(1).unwrap().len(), 2, "a refused list changes nothing");
        assert!(matches!(library.set_phrases(7, &[]), Err(Error::UnknownTrack(7))));
        library.remove_track(1).unwrap();
        assert!(library.phrases(1).unwrap().is_empty());
    }

    fn user_version(library: &Library) -> i64 {
        library
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap()
    }

    #[test]
    fn a_compaction_that_fails_waits_for_the_next_open() {
        let conn = Connection::open_in_memory().unwrap();
        fold::register(&conn).unwrap();
        conn.execute_batch(&schema::create()).unwrap();
        conn.execute("INSERT INTO schema_version (version) VALUES (?1)", [schema::VERSION])
            .unwrap();
        conn.execute_batch("PRAGMA user_version = 1; BEGIN;").unwrap();
        // VACUUM cannot run inside a transaction, so this open cannot compact.
        let library = Library::from_connection(conn).unwrap();
        assert_eq!(user_version(&library), schema::COMPACT_DUE, "still due");
        library.conn.execute_batch("COMMIT").unwrap();
        library.compact_if_due();
        assert_eq!(user_version(&library), 0);
    }

    #[test]
    fn a_new_catalogue_has_nothing_to_compact_and_a_version_to_report() {
        let music = Music::new();
        let db = music.dir.join("new.sqlite");
        assert_eq!(Library::stored_version(&db).unwrap(), None);
        let library = Library::open(&db).unwrap();
        assert_eq!(user_version(&library), 0);
        assert_eq!(Library::stored_version(&db).unwrap(), Some(SCHEMA_VERSION));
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
            vec![second, first, second],
            "the same track can sit in a playlist twice"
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
            vec![second, first, second]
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
                ..Query::default()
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
                        ..Query::default()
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

    fn entry_tracks(library: &Library, playlist: i64) -> Vec<i64> {
        library
            .entries(playlist, &Query::default())
            .unwrap()
            .iter()
            .map(|entry| entry.hit.id)
            .collect()
    }

    fn entry_ids(library: &Library, playlist: i64) -> Vec<i64> {
        library
            .entries(playlist, &Query::default())
            .unwrap()
            .iter()
            .map(|entry| entry.entry_id.unwrap())
            .collect()
    }

    fn three(library: &mut Library) -> (Music, [i64; 3]) {
        let music = Music::new();
        music.write("a.wav", &[1, 0, 0, 0], "");
        music.write("b.wav", &[0, 1, 0, 0], "");
        music.write("c.wav", &[0, 0, 1, 0], "");
        let a = imported(library, &music, "a.wav", "One", "Ada");
        let b = imported(library, &music, "b.wav", "Two", "Bea");
        let c = imported(library, &music, "c.wav", "Three", "Cy");
        (music, [a, b, c])
    }

    #[test]
    fn folders_hold_folders_and_playlists_and_names_are_per_folder() {
        let mut library = Library::memory().unwrap();
        let sets = library.create_node(None, NodeKind::Folder, "Sets").unwrap();
        let club = library.create_node(Some(sets), NodeKind::Folder, "Club").unwrap();
        let friday = library.create_node(Some(club), NodeKind::Playlist, "Friday").unwrap();
        let top = library.create_node(None, NodeKind::Playlist, "Friday").unwrap();
        assert!(matches!(
            library.create_node(Some(club), NodeKind::Playlist, "friday"),
            Err(Error::DuplicatePlaylist)
        ));
        assert!(matches!(
            library.create_node(Some(friday), NodeKind::Playlist, "Inside"),
            Err(Error::NotAFolder(_))
        ));
        let tree: Vec<(i64, Option<i64>)> = library
            .nodes()
            .unwrap()
            .iter()
            .map(|node| (node.id, node.parent_id))
            .collect();
        assert_eq!(
            tree,
            vec![(sets, None), (club, Some(sets)), (friday, Some(club)), (top, None)],
            "parents come before their children"
        );
        assert!(matches!(library.move_node(sets, Some(club), 0), Err(Error::Cycle)));
        assert!(matches!(
            library.move_node(top, Some(club), 0),
            Err(Error::DuplicatePlaylist)
        ));
        library.move_node(top, None, 0).unwrap();
        assert_eq!(library.nodes().unwrap()[0].id, top);
        library.delete_node(sets).unwrap();
        assert_eq!(library.nodes().unwrap().len(), 1, "the folder took its contents");
    }

    #[test]
    fn a_folder_copy_keeps_its_playlists_and_their_order() {
        let mut library = Library::memory().unwrap();
        let (_music, [a, b, c]) = three(&mut library);
        let sets = library.create_node(None, NodeKind::Folder, "Sets").unwrap();
        let friday = library.create_node(Some(sets), NodeKind::Playlist, "Friday").unwrap();
        library.insert_entries(friday, &[c, a, b], None).unwrap();
        library.edit_node(friday, &NodeEdit { locked: Some(true), ..NodeEdit::default() }).unwrap();
        let copy = library.duplicate_node(sets).unwrap();
        let nodes = library.nodes().unwrap();
        let copied = nodes.iter().find(|node| node.parent_id == Some(copy)).unwrap();
        assert_eq!(copied.name, "Friday");
        assert!(!copied.locked, "a copy is unlocked");
        assert_eq!(entry_tracks(&library, copied.id), vec![c, a, b]);
        assert_eq!(nodes.iter().find(|node| node.id == copy).unwrap().name, "Sets copy");
        assert!(matches!(library.delete_node(sets), Err(Error::Locked(_))));
    }

    #[test]
    fn entries_move_copy_and_reorder_by_entry() {
        let mut library = Library::memory().unwrap();
        let (_music, [a, b, c]) = three(&mut library);
        let one = library.create_playlist("One").unwrap();
        let two = library.create_playlist("Two").unwrap();
        library.insert_entries(one, &[a, b, c, a], None).unwrap();
        let ids = entry_ids(&library, one);

        // The second `a` moves to the front. The first stays where it was.
        library.move_entries(one, &[ids[3]], one, Some(0), false).unwrap();
        assert_eq!(entry_tracks(&library, one), vec![a, a, b, c]);
        assert_eq!(entry_ids(&library, one), vec![ids[3], ids[0], ids[1], ids[2]]);

        // Dragging two rows down keeps them together, below the row they were dropped on.
        library.move_entries(one, &[ids[3], ids[0]], one, Some(3), false).unwrap();
        assert_eq!(entry_tracks(&library, one), vec![b, a, a, c]);

        library.move_entries(one, &[ids[2]], two, None, true).unwrap();
        assert_eq!(entry_tracks(&library, one), vec![b, a, a, c], "a copy leaves the source");
        assert_eq!(entry_tracks(&library, two), vec![c]);
        library.move_entries(one, &[ids[1]], two, Some(0), false).unwrap();
        assert_eq!(entry_tracks(&library, one), vec![a, a, c]);
        assert_eq!(entry_tracks(&library, two), vec![b, c]);

        let mut order = entry_ids(&library, one);
        order.reverse();
        library.reorder_entries(one, &order).unwrap();
        assert_eq!(entry_tracks(&library, one), vec![c, a, a]);
        assert!(matches!(
            library.reorder_entries(one, &order[1..]),
            Err(Error::BadEntries)
        ));
        library.remove_entries(one, &[order[1]]).unwrap();
        assert_eq!(entry_tracks(&library, one), vec![c, a]);
        let positions: Vec<i64> = library
            .entries(one, &Query::default())
            .unwrap()
            .iter()
            .map(|entry| entry.position)
            .collect();
        assert_eq!(positions, vec![0, 1], "positions stay without gaps");

        library.edit_node(two, &NodeEdit { locked: Some(true), ..NodeEdit::default() }).unwrap();
        assert!(matches!(library.insert_entries(two, &[a], None), Err(Error::Locked(_))));
        assert!(matches!(
            library.edit_node(two, &NodeEdit { name: Some("Three".into()), ..NodeEdit::default() }),
            Err(Error::Locked(_))
        ));
        library
            .edit_node(
                two,
                &NodeEdit { locked: Some(false), name: Some("Three".into()), ..NodeEdit::default() },
            )
            .unwrap();
        assert_eq!(library.node(two).unwrap().name, "Three");
    }

    #[test]
    fn pinned_playlists_keep_the_order_they_were_pinned_in() {
        let mut library = Library::memory().unwrap();
        let folder = library.create_node(None, NodeKind::Folder, "Sets").unwrap();
        let one = library.create_node(Some(folder), NodeKind::Playlist, "One").unwrap();
        let two = library.create_playlist("Two").unwrap();
        let smart = library.create_node(None, NodeKind::Smart, "Fresh").unwrap();
        let pin = |library: &mut Library, id: i64, pinned: bool| {
            library.edit_node(id, &NodeEdit { pinned: Some(pinned), ..NodeEdit::default() })
        };
        let pinned = |library: &Library| {
            let mut nodes: Vec<(i64, i64)> = library
                .nodes()
                .unwrap()
                .into_iter()
                .filter_map(|node| node.pinned.map(|place| (place, node.id)))
                .collect();
            nodes.sort();
            nodes.into_iter().map(|(_, id)| id).collect::<Vec<_>>()
        };
        assert!(pinned(&library).is_empty(), "nothing is pinned at first");

        pin(&mut library, two, true).unwrap();
        pin(&mut library, smart, true).unwrap();
        pin(&mut library, one, true).unwrap();
        assert_eq!(pinned(&library), vec![two, smart, one]);
        pin(&mut library, two, true).unwrap();
        assert_eq!(pinned(&library), vec![two, smart, one], "pinning again keeps the place");

        pin(&mut library, smart, false).unwrap();
        pin(&mut library, smart, true).unwrap();
        assert_eq!(pinned(&library), vec![two, one, smart], "a pin goes to the end");

        assert!(matches!(pin(&mut library, folder, true), Err(Error::NotAPlaylist(_))));
        library.edit_node(one, &NodeEdit { locked: Some(true), ..NodeEdit::default() }).unwrap();
        pin(&mut library, one, false).unwrap();
        assert_eq!(pinned(&library), vec![two, smart], "a lock does not hold the pin");
        library.order_pins(&[smart, two]).unwrap();
        assert_eq!(pinned(&library), vec![smart, two]);
        assert!(matches!(library.order_pins(&[smart]), Err(Error::BadPins)));
        assert!(matches!(library.order_pins(&[smart, two, one]), Err(Error::BadPins)));
        assert!(matches!(library.order_pins(&[smart, smart]), Err(Error::BadPins)));
        assert_eq!(pinned(&library), vec![smart, two], "a refused order changes nothing");
        library.order_pins(&[two, smart]).unwrap();

        let copy = library.duplicate_node(two).unwrap();
        assert_eq!(library.node(copy).unwrap().pinned, None, "a copy is not pinned");
        library.delete_node(two).unwrap();
        assert_eq!(pinned(&library), vec![smart]);
    }

    #[test]
    fn a_play_marks_the_track_everywhere_and_a_reset_keeps_the_history() {
        let mut library = Library::memory().unwrap();
        let (_music, [a, b, _c]) = three(&mut library);
        let one = library.create_playlist("One").unwrap();
        let two = library.create_playlist("Two").unwrap();
        library.insert_entries(one, &[a, b], None).unwrap();
        library.insert_entries(two, &[a], None).unwrap();
        let session = library.start_session(1_000).unwrap();
        let play = library.record_play(session, a, Some(0), 2_000).unwrap();
        for playlist in [one, two] {
            let hit = library.entries(playlist, &Query::default()).unwrap()[0].hit.clone();
            assert!(hit.played);
            assert_eq!(hit.play_count, 1);
            assert_eq!(hit.last_played_ms, Some(2_000));
        }
        assert_eq!(library.node(one).unwrap().played, 1);

        let ids = library.node_track_ids(one).unwrap();
        library.set_played(&ids, false).unwrap();
        assert!(!library.played(a).unwrap());
        assert_eq!(library.plays(Some(session), &Query::default()).unwrap().len(), 1);
        assert_eq!(library.sessions().unwrap()[0].plays, 1);

        library.record_play(session, b, Some(1), 3_000).unwrap();
        let newest: Vec<i64> = library
            .plays(None, &Query::default())
            .unwrap()
            .iter()
            .map(|row| row.hit.id)
            .collect();
        assert_eq!(newest, vec![b, a]);
        library.remove_plays(&[play]).unwrap();
        assert_eq!(library.plays(None, &Query::default()).unwrap().len(), 1);
        assert!(library.played(b).unwrap(), "removing history does not touch the flag");
        library.delete_session(session).unwrap();
        assert!(library.sessions().unwrap().is_empty());
        assert!(matches!(
            library.record_play(session, a, None, 4_000),
            Err(Error::UnknownSession(_))
        ));
    }

    #[test]
    fn an_edit_survives_a_rescan_and_the_analyser() {
        let music = Music::new();
        music.write("a.wav", &[1, 0, 0, 0], "");
        let mut library = Library::memory().unwrap();
        let root = library.add_root(&music.dir).unwrap();
        let id = library.import(root, "a.wav", draft("From file", "Ada")).unwrap();
        library
            .edit_tracks(
                &[id],
                &TrackEdit {
                    title: Some("Typed".into()),
                    genre: Some("Techno".into()),
                    musical_key: Some(Some("8A".into())),
                    rating: Some(4),
                    colour: Some(Some("#e05a5a".into())),
                    ..TrackEdit::default()
                },
            )
            .unwrap();
        library
            .import_with(
                root,
                "a.wav",
                draft("From file again", "Bea"),
                Some(&ExtraTags { genre: "House".into(), year: Some(1999), ..ExtraTags::default() }),
            )
            .unwrap();
        library.set_key(id, Some("1B")).unwrap();
        let hit = library.browse(&Query::default()).unwrap().remove(0);
        assert_eq!(hit.title, "Typed");
        assert_eq!(hit.artist, "Bea", "a field nobody edited follows the file");
        assert_eq!(hit.genre, "Techno");
        assert_eq!(hit.year, Some(1999));
        assert_eq!(hit.musical_key.as_deref(), Some("8A"));
        assert_eq!(hit.rating, 4);
        assert!(hit.added_ms.is_some());
        assert_eq!(library.colour(id).unwrap().as_deref(), Some("#e05a5a"), "a rescan keeps the colour");

        library
            .edit_tracks(&[id], &TrackEdit { musical_key: Some(None), ..TrackEdit::default() })
            .unwrap();
        library.set_key(id, Some("1B")).unwrap();
        assert_eq!(library.musical_key(id).unwrap().as_deref(), Some("1B"), "a cleared key is the analyser's again");
        assert_eq!(library.edited_fields(id).unwrap(), vec!["title", "genre"]);
        let found = library
            .browse(&Query { genre: Some("techno".into()), ..Query::default() })
            .unwrap();
        assert_eq!(found.len(), 1);
    }

    #[test]
    fn a_smart_playlist_is_a_saved_search() {
        let mut library = Library::memory().unwrap();
        let (_music, [a, b, c]) = three(&mut library);
        library
            .edit_tracks(&[a, c], &TrackEdit { genre: Some("Disco & Funk".into()), ..TrackEdit::default() })
            .unwrap();
        let smart = library.create_node(None, NodeKind::Smart, "Disco").unwrap();
        let query = Query {
            genre: Some("Disco & Funk".into()),
            played: Some(false),
            ..Query::default()
        };
        assert_eq!(Query::from_text(&query.to_text()), query);
        library.edit_node(smart, &NodeEdit { query: Some(query), ..NodeEdit::default() }).unwrap();
        let mut found = entry_tracks(&library, smart);
        found.sort_unstable();
        assert_eq!(found, vec![a, c]);
        library.set_played(&[c], true).unwrap();
        assert_eq!(entry_tracks(&library, smart), vec![a]);
        assert_eq!(library.node(smart).unwrap().tracks, 1);
        assert!(matches!(library.insert_entries(smart, &[b], None), Err(Error::NotAPlaylist(_))));
    }

    /// A version 2 file keeps its playlists, their order, and their entries.
    #[test]
    fn a_version_3_catalogue_keeps_its_pads_as_plain_cues() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(&schema::version_3()).unwrap();
        conn.execute("INSERT INTO schema_version (version) VALUES (3)", []).unwrap();
        conn.execute_batch(
            "INSERT INTO tracks (id, audio_hash, title) VALUES (1, zeroblob(32), 'One');
             INSERT INTO cues (track_id, kind, slot, position_frame) VALUES (1, 'hot', 2, 480.5);",
        )
        .unwrap();
        let mut library = Library::from_connection(conn).unwrap();
        let cues = library.cues(1).unwrap();
        assert_eq!(cues.len(), 1);
        assert_eq!(cues[0].kind, CueKind::Hot(2));
        assert_eq!((cues[0].position_frame, cues[0].end_frame), (480.5, None));
        assert!(!cues[0].auto);
        library.set_hot_loop(1, 2, 480.5, 960.0, false).unwrap();
        assert_eq!(library.cues(1).unwrap()[0].end_frame, Some(960.0));
    }

    #[test]
    fn a_version_2_catalogue_becomes_a_tree() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(&schema::version_2()).unwrap();
        conn.execute("INSERT INTO schema_version (version) VALUES (2)", []).unwrap();
        conn.execute_batch(
            "INSERT INTO tracks (id, audio_hash, title) VALUES (1, zeroblob(32), 'One');
             INSERT INTO tracks (id, audio_hash, title) VALUES (2, randomblob(32), 'Two');
             INSERT INTO playlists (id, name) VALUES (7, 'warmup');
             INSERT INTO playlists (id, name) VALUES (3, 'Warmup');
             INSERT INTO playlists (id, name) VALUES (5, 'Peak');
             INSERT INTO playlist_tracks VALUES (3, 0, 2);
             INSERT INTO playlist_tracks VALUES (3, 1, 1);",
        )
        .unwrap();
        let library = Library::from_connection(conn).unwrap();
        let names: Vec<(i64, String)> = library
            .nodes()
            .unwrap()
            .into_iter()
            .map(|node| (node.id, node.name))
            .collect();
        assert_eq!(
            names,
            vec![(5, "Peak".into()), (3, "Warmup".into()), (7, "warmup (7)".into())]
        );
        assert_eq!(entry_tracks(&library, 3), vec![2, 1]);
        let hit = library.browse(&Query::default()).unwrap().remove(0);
        assert!(!hit.played);
        assert_eq!(hit.genre, "");
    }
}
