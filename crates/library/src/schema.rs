//! The catalogue schema. Version 1 is the whole library the screen will query.
//! A later change adds a migration here instead of editing a database by hand.
//! Version 2 adds the sample peak next to the loudness, for replay gain, and
//! the version of the analyser that measured a grid.
//!
//! Version 3 is the library pane. Playlists become a tree: a folder holds
//! folders and playlists, a playlist holds tracks, and a smart playlist holds
//! a saved search. A name only has to differ from its siblings. A playlist row
//! is an entry with its own id, so the same track can sit in one playlist
//! twice. A track gains the fields a DJ edits by hand, a played flag, and the
//! list of fields an edit wrote, so a rescan does not undo the edit. Sessions
//! and plays are the history.
//!
//! Version 4 lets a pad hold a loop. A hot cue with an end frame is a hot
//! loop: its position is the in point and the end is the out point.
//! Version 5 marks a hot loop that turns on when the playhead reaches it.
//! Version 6 pins playlists: a pinned one has a place in a flat list above
//! the tree, and the browse knob steps through that list.
//! Version 7 keeps each track's searchable words folded to plain ASCII in
//! `track_words`, so a search ignores accents and marks. Triggers keep it
//! in step with the track's fields and its file paths. They call `dj_fold`,
//! which [`crate::fold::register`] adds to every connection.
//! Version 8 moves the waveform picture out of `tracks` into `waveforms`,
//! with its first eight bytes beside it. A list of rows shows whether each
//! picture is in the current format, and reading even a few bytes of a blob
//! in SQL loads the whole picture, a few hundred kilobytes for every row.
//!
//! Version 9 keeps the phrases of a track: intro, chorus, outro, and so on.
//!
//! A track is an audio hash. A location is a root plus a relative path.

pub const VERSION: i64 = 9;

const CREATE: &str = "
CREATE TABLE schema_version (
    version INTEGER NOT NULL
);

CREATE TABLE roots (
    id INTEGER PRIMARY KEY,
    path TEXT NOT NULL UNIQUE
);

CREATE TABLE tracks (
    id INTEGER PRIMARY KEY,
    audio_hash BLOB NOT NULL UNIQUE,
    title TEXT NOT NULL DEFAULT '',
    artist TEXT NOT NULL DEFAULT '',
    album TEXT NOT NULL DEFAULT '',
    duration_frames INTEGER,
    sample_rate INTEGER,
    musical_key TEXT,
    loudness_lufs REAL,
    waveform BLOB,
    peak REAL,
    genre TEXT NOT NULL DEFAULT '',
    year INTEGER,
    label TEXT NOT NULL DEFAULT '',
    comment TEXT NOT NULL DEFAULT '',
    rating INTEGER NOT NULL DEFAULT 0,
    colour TEXT,
    played INTEGER NOT NULL DEFAULT 0,
    added_ms INTEGER,
    edited TEXT NOT NULL DEFAULT ''
);

CREATE TABLE locations (
    id INTEGER PRIMARY KEY,
    track_id INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
    root_id INTEGER NOT NULL REFERENCES roots(id) ON DELETE CASCADE,
    relative_path TEXT NOT NULL COLLATE NOCASE,
    size_bytes INTEGER NOT NULL,
    modified_ms INTEGER NOT NULL,
    UNIQUE (root_id, relative_path)
);

CREATE TABLE grids (
    track_id INTEGER PRIMARY KEY REFERENCES tracks(id) ON DELETE CASCADE,
    mode TEXT NOT NULL CHECK (mode IN ('fixed', 'flexible')),
    bpm REAL,
    origin_frame REAL,
    analyser INTEGER
);

CREATE TABLE beats (
    track_id INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
    beat_index INTEGER NOT NULL,
    frame REAL NOT NULL,
    PRIMARY KEY (track_id, beat_index)
);

CREATE TABLE cues (
    id INTEGER PRIMARY KEY,
    track_id INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('main', 'hot', 'memory')),
    slot INTEGER,
    position_frame REAL NOT NULL
);

CREATE UNIQUE INDEX cues_one_main ON cues(track_id) WHERE kind = 'main';
CREATE UNIQUE INDEX cues_one_hot_slot ON cues(track_id, slot) WHERE kind = 'hot';

CREATE TABLE loops (
    id INTEGER PRIMARY KEY,
    track_id INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
    start_frame REAL NOT NULL,
    end_frame REAL NOT NULL
);
";

/// The tree, the entries, and the history. Shared by a new catalogue and the
/// step from version 2, which builds these tables beside the old ones first.
const PANE: &str = "
CREATE TABLE playlists (
    id INTEGER PRIMARY KEY,
    parent_id INTEGER REFERENCES playlists(id) ON DELETE CASCADE,
    kind TEXT NOT NULL DEFAULT 'playlist' CHECK (kind IN ('folder', 'playlist', 'smart')),
    name TEXT NOT NULL,
    position INTEGER NOT NULL DEFAULT 0,
    notes TEXT NOT NULL DEFAULT '',
    colour TEXT,
    locked INTEGER NOT NULL DEFAULT 0,
    query TEXT
);

CREATE TABLE playlist_tracks (
    id INTEGER PRIMARY KEY,
    playlist_id INTEGER NOT NULL REFERENCES playlists(id) ON DELETE CASCADE,
    position INTEGER NOT NULL,
    track_id INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE
);

CREATE TABLE sessions (
    id INTEGER PRIMARY KEY,
    started_ms INTEGER NOT NULL,
    ended_ms INTEGER
);

CREATE TABLE plays (
    id INTEGER PRIMARY KEY,
    session_id INTEGER NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    track_id INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
    deck INTEGER,
    played_ms INTEGER NOT NULL
);
";

const INDEXES: &str = "
CREATE INDEX tracks_by_key ON tracks(musical_key);
CREATE INDEX grids_by_bpm ON grids(bpm);
CREATE INDEX locations_by_track ON locations(track_id);
CREATE UNIQUE INDEX playlists_sibling_name
    ON playlists(COALESCE(parent_id, 0), name COLLATE NOCASE);
CREATE INDEX playlist_tracks_order ON playlist_tracks(playlist_id, position);
CREATE INDEX playlist_tracks_by_track ON playlist_tracks(track_id);
CREATE INDEX plays_by_session ON plays(session_id, played_ms);
CREATE INDEX plays_by_track ON plays(track_id, played_ms);
";

/// A new catalogue at [`VERSION`]. The steps to versions 4 to 7 and 9 only add a
/// column or a table and what keeps it, so a new catalogue takes the same steps and the
/// older shapes stay as they were.
pub fn create() -> String {
    // A new file has nothing to compact.
    format!("{CREATE}{PANE}{INDEXES}{TO_4}{TO_5}{TO_6}{}{TO_8}{TO_9}PRAGMA user_version = 0;", to_7())
}

/// From version 1. The columns are added last, which is where `CREATE` puts
/// them. Only the analyser wrote a version 1 grid, so each is marked as its
/// first estimator.
pub const TO_2: &str = "
ALTER TABLE tracks ADD COLUMN peak REAL;
ALTER TABLE grids ADD COLUMN analyser INTEGER;
UPDATE grids SET analyser = 1;
";

/// From version 2. SQLite cannot drop a column constraint, so the playlist
/// tables are built under a new name, filled, and renamed over the old ones.
/// Renaming a table also rewrites the references to it. The old playlists sit
/// at the top of the tree in name order, and each entry keeps its position.
/// A name that differed only by case before stays apart by a suffix.
pub fn to_3() -> String {
    let pane = PANE
        .replace("CREATE TABLE playlists (", "CREATE TABLE playlists_v3 (")
        .replace("REFERENCES playlists(id)", "REFERENCES playlists_v3(id)")
        .replace("CREATE TABLE playlist_tracks (", "CREATE TABLE playlist_tracks_v3 (");
    format!(
        "
ALTER TABLE tracks ADD COLUMN genre TEXT NOT NULL DEFAULT '';
ALTER TABLE tracks ADD COLUMN year INTEGER;
ALTER TABLE tracks ADD COLUMN label TEXT NOT NULL DEFAULT '';
ALTER TABLE tracks ADD COLUMN comment TEXT NOT NULL DEFAULT '';
ALTER TABLE tracks ADD COLUMN rating INTEGER NOT NULL DEFAULT 0;
ALTER TABLE tracks ADD COLUMN colour TEXT;
ALTER TABLE tracks ADD COLUMN played INTEGER NOT NULL DEFAULT 0;
ALTER TABLE tracks ADD COLUMN added_ms INTEGER;
ALTER TABLE tracks ADD COLUMN edited TEXT NOT NULL DEFAULT '';
{pane}
INSERT INTO playlists_v3 (id, parent_id, kind, name, position)
SELECT id, NULL, 'playlist',
       CASE WHEN (SELECT COUNT(*) FROM playlists AS earlier
                  WHERE earlier.name = playlists.name COLLATE NOCASE
                    AND earlier.id < playlists.id) = 0
            THEN name ELSE name || ' (' || id || ')' END,
       (SELECT COUNT(*) FROM playlists AS before
        WHERE before.name < playlists.name
           OR (before.name = playlists.name AND before.id < playlists.id))
FROM playlists;
INSERT INTO playlist_tracks_v3 (playlist_id, position, track_id)
SELECT playlist_id, position, track_id FROM playlist_tracks ORDER BY playlist_id, position;
DROP TABLE playlist_tracks;
DROP TABLE playlists;
ALTER TABLE playlists_v3 RENAME TO playlists;
ALTER TABLE playlist_tracks_v3 RENAME TO playlist_tracks;
CREATE UNIQUE INDEX playlists_sibling_name
    ON playlists(COALESCE(parent_id, 0), name COLLATE NOCASE);
CREATE INDEX playlist_tracks_order ON playlist_tracks(playlist_id, position);
CREATE INDEX playlist_tracks_by_track ON playlist_tracks(track_id);
CREATE INDEX plays_by_session ON plays(session_id, played_ms);
CREATE INDEX plays_by_track ON plays(track_id, played_ms);
"
    )
}

/// From version 3. Every stored pad is a plain cue until a loop is set on one.
pub const TO_4: &str = "
ALTER TABLE cues ADD COLUMN end_frame REAL;
";

/// From version 4. No stored loop turns itself on until someone asks for it.
pub const TO_5: &str = "
ALTER TABLE cues ADD COLUMN auto INTEGER NOT NULL DEFAULT 0;
";

/// From version 5. `NULL` is not pinned. A number is the place in the pinned
/// list, lowest first. Nothing is pinned until the DJ pins it.
pub const TO_6: &str = "
ALTER TABLE playlists ADD COLUMN pinned INTEGER;
";

/// A track's folded words: its fields, then every path it is found at, with
/// the path separators turned into spaces. Read in a `SELECT … FROM tracks`.
const SEARCH: &str = "dj_fold(title || ' ' || artist || ' ' || album || ' ' || genre
    || ' ' || label || ' ' || comment || ' ' || COALESCE(
        (SELECT group_concat(replace(replace(relative_path, '/', ' '), '\\', ' '), ' ')
         FROM locations WHERE locations.track_id = tracks.id), ''))";

/// From version 6. The words sit in their own narrow table and not in
/// `tracks`, whose rows carry the waveform: a search that read a column stored
/// after that blob would walk every track's blob. The triggers fire on a new
/// track, on an edit of a field a search reads, and on every change to where a
/// track's files are. The last statement fills the table for the tracks
/// already there.
pub fn to_7() -> String {
    let write = format!("INSERT OR REPLACE INTO track_words (track_id, words) SELECT id, {SEARCH} FROM tracks");
    format!(
        "
CREATE TABLE track_words (
    track_id INTEGER PRIMARY KEY REFERENCES tracks(id) ON DELETE CASCADE,
    words TEXT NOT NULL
);
CREATE TRIGGER tracks_words_new AFTER INSERT ON tracks BEGIN
    {write} WHERE id = NEW.id;
END;
CREATE TRIGGER tracks_words_edit
AFTER UPDATE OF title, artist, album, genre, label, comment ON tracks BEGIN
    {write} WHERE id = NEW.id;
END;
CREATE TRIGGER locations_words_new AFTER INSERT ON locations BEGIN
    {write} WHERE id = NEW.track_id;
END;
CREATE TRIGGER locations_words_gone AFTER DELETE ON locations BEGIN
    {write} WHERE id = OLD.track_id;
END;
CREATE TRIGGER locations_words_moved
AFTER UPDATE OF track_id, relative_path ON locations BEGIN
    {write} WHERE id = OLD.track_id;
    {write} WHERE id = NEW.track_id;
END;
{write};
"
    )
}

/// From version 7. The pictures are copied first, then the column goes,
/// which rewrites `tracks` without them. That leaves the file about twice its
/// size with half of it free. A `VACUUM` gives that back, but it cannot run
/// inside the migration's transaction, so the step marks the file with
/// [`COMPACT_DUE`] and the open that follows compacts it.
pub const TO_8: &str = "
CREATE TABLE waveforms (
    track_id INTEGER PRIMARY KEY REFERENCES tracks(id) ON DELETE CASCADE,
    head BLOB NOT NULL,
    peaks BLOB NOT NULL
);
INSERT INTO waveforms (track_id, head, peaks)
SELECT id, substr(waveform, 1, 8), waveform FROM tracks WHERE waveform IS NOT NULL;
ALTER TABLE tracks DROP COLUMN waveform;
PRAGMA user_version = 1;
";

/// From version 8. Every stored phrase came from a rekordbox stick. They are in
/// source frames, so a grid that is moved here leaves them where they are.
pub const TO_9: &str = "
CREATE TABLE phrases (
    track_id INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
    start_frame REAL NOT NULL,
    end_frame REAL NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('intro', 'up', 'down', 'verse', 'bridge', 'chorus', 'outro')),
    PRIMARY KEY (track_id, start_frame)
);
";

/// The `user_version` of a file that still has to be compacted after
/// [`TO_8`]. Nothing else in the catalogue uses `user_version`.
pub const COMPACT_DUE: i64 = 1;

/// How many bytes of a picture `waveforms.head` keeps.
pub const HEAD_BYTES: usize = 8;

/// The version 8 catalogue, for the test that adds the phrases.
#[cfg(test)]
pub fn version_8() -> String {
    format!("{CREATE}{PANE}{INDEXES}{TO_4}{TO_5}{TO_6}{}{TO_8}PRAGMA user_version = 0;", to_7())
}

/// The version 7 catalogue, for the test that moves the pictures.
#[cfg(test)]
pub fn version_7() -> String {
    format!("{CREATE}{PANE}{INDEXES}{TO_4}{TO_5}{TO_6}{}", to_7())
}

/// The version 6 catalogue, for the test that fills the search words.
#[cfg(test)]
pub fn version_6() -> String {
    format!("{CREATE}{PANE}{INDEXES}{TO_4}{TO_5}{TO_6}")
}

/// The version 3 catalogue, for the test that opens an old file.
#[cfg(test)]
pub fn version_3() -> String {
    format!("{CREATE}{PANE}{INDEXES}")
}

/// The version 2 catalogue, for the tests that open an old file.
#[cfg(test)]
pub fn version_2() -> String {
    let tracks = CREATE.replace(
        "    peak REAL,
    genre TEXT NOT NULL DEFAULT '',
    year INTEGER,
    label TEXT NOT NULL DEFAULT '',
    comment TEXT NOT NULL DEFAULT '',
    rating INTEGER NOT NULL DEFAULT 0,
    colour TEXT,
    played INTEGER NOT NULL DEFAULT 0,
    added_ms INTEGER,
    edited TEXT NOT NULL DEFAULT ''
",
        "    peak REAL
",
    );
    format!(
        "{tracks}
CREATE TABLE playlists (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL UNIQUE
);

CREATE TABLE playlist_tracks (
    playlist_id INTEGER NOT NULL REFERENCES playlists(id) ON DELETE CASCADE,
    position INTEGER NOT NULL,
    track_id INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
    PRIMARY KEY (playlist_id, position)
);

CREATE INDEX tracks_by_key ON tracks(musical_key);
CREATE INDEX grids_by_bpm ON grids(bpm);
CREATE INDEX locations_by_track ON locations(track_id);
"
    )
}
