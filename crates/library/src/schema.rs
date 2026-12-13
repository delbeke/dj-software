//! The catalogue schema. Version 1 is the whole library the screen will query.
//! A later change adds a migration here instead of editing a database by hand.
//! Version 2 adds the sample peak next to the loudness, for replay gain, and
//! the version of the analyser that measured a grid.
//!
//! A track is an audio hash. A location is a root plus a relative path.

pub const VERSION: i64 = 2;

pub const CREATE: &str = "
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
    peak REAL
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
";

/// From version 1. The columns are added last, which is where `CREATE` puts
/// them. Only the analyser wrote a version 1 grid, so each is marked as its
/// first estimator.
pub const TO_2: &str = "
ALTER TABLE tracks ADD COLUMN peak REAL;
ALTER TABLE grids ADD COLUMN analyser INTEGER;
UPDATE grids SET analyser = 1;
";
