//! The library pane's half of the localhost API.
//!
//! The window does not open the database. It reads the tree, a playlist, the
//! history, and the catalogue here, and every edit it makes is a request
//! here. Each edit, each finished analysis, and each logged play bumps one
//! counter, which the live feed carries, so the window knows when to read
//! again without asking on a timer.
//!
//! Reads:
//!
//! | Path | Rows |
//! |---|---|
//! | `GET /api/tree` | Folders and playlists, and history sessions |
//! | `GET /api/tracks?…` | The whole catalogue, or its first `limit=` rows |
//! | `GET /api/playlists/{id}?…` | A playlist's entries, or a smart playlist's matches |
//! | `GET /api/history?session=…&…` | Plays, a session's in order, or all, newest first |
//! | `GET /api/tracks/{id}/details` | Files, edited fields, and the playlists that hold the track |
//!
//! Writes are `POST`, `PATCH`, and `DELETE` on `/api/nodes`, `/api/playlists`,
//! `/api/tracks`, `/api/history`, and `/api/import`. They are listed in
//! [`write`].

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use dj_analyser::{GRID_VERSION, WAVEFORM_MAGIC};
use dj_library::{
    BrowseHit, EntryHit, Error as LibraryError, Library, NodeEdit, NodeKind, PlayHit, Query,
    TrackEdit,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::analysis::{Batch, Failure};
use crate::screen::{json_body, Reply};

static CATALOGUE: AtomicU64 = AtomicU64::new(0);

/// Something the window shows has changed in the catalogue.
pub(crate) fn catalogue_changed() {
    CATALOGUE.fetch_add(1, Ordering::Release);
}

/// The counter the live feed carries.
pub(crate) fn catalogue_revision() -> u64 {
    CATALOGUE.load(Ordering::Acquire)
}

/// What the analyser is doing, for the status on each row.
#[derive(Debug, Clone, Default)]
pub(crate) struct AnalysisView {
    pub active: Option<i64>,
    pub queued: HashSet<i64>,
    /// Asked for again, so what is stored does not make them done.
    pub forced: HashSet<i64>,
    pub failed: HashMap<i64, Failure>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Row {
    id: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    entry_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    position: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    play_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    session_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    played_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    deck: Option<u8>,
    title: String,
    artist: String,
    album: String,
    genre: String,
    year: Option<i64>,
    label: String,
    comment: String,
    rating: u8,
    colour: Option<String>,
    musical_key: Option<String>,
    bpm: Option<f64>,
    duration_seconds: Option<f64>,
    played: bool,
    play_count: i64,
    last_played_ms: Option<i64>,
    added_ms: Option<i64>,
    /// `done`, `running`, `queued`, `failed`, or `needed`.
    analysis: &'static str,
    /// Why it failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    analysis_note: Option<String>,
    missing: bool,
}

impl Row {
    pub(crate) fn from_hit(hit: BrowseHit, analysis: &AnalysisView) -> Self {
        let done = analysed(&hit) && !analysis.forced.contains(&hit.id);
        // A beat or a key set by hand settles what the analyser did not find.
        let failure = analysis
            .failed
            .get(&hit.id)
            .filter(|failure| failure.unreadable || !done);
        let status = if done && failure.is_none() {
            "done"
        } else if analysis.active == Some(hit.id) {
            "running"
        } else if analysis.queued.contains(&hit.id) {
            "queued"
        } else if failure.is_some() {
            "failed"
        } else {
            "needed"
        };
        let missing = hit.path.as_deref().is_none_or(|path| !path.is_file());
        Self {
            id: hit.id,
            entry_id: None,
            position: None,
            play_id: None,
            session_id: None,
            played_ms: None,
            deck: None,
            duration_seconds: seconds(hit.duration_frames, hit.sample_rate),
            title: hit.title,
            artist: hit.artist,
            album: hit.album,
            genre: hit.genre,
            year: hit.year,
            label: hit.label,
            comment: hit.comment,
            rating: hit.rating,
            colour: hit.colour,
            musical_key: hit.musical_key,
            bpm: hit.bpm,
            played: hit.played,
            play_count: hit.play_count,
            last_played_ms: hit.last_played_ms,
            added_ms: hit.added_ms,
            analysis: status,
            analysis_note: failure
                .filter(|_| status == "failed")
                .map(|failure| failure.reason.clone()),
            missing,
        }
    }

    fn from_entry(entry: EntryHit, analysis: &AnalysisView) -> Self {
        let mut row = Self::from_hit(entry.hit, analysis);
        row.entry_id = entry.entry_id;
        row.position = Some(entry.position);
        row
    }

    fn from_play(play: PlayHit, analysis: &AnalysisView) -> Self {
        let mut row = Self::from_hit(play.hit, analysis);
        row.play_id = Some(play.play_id);
        row.session_id = Some(play.session_id);
        row.played_ms = Some(play.played_ms);
        row.deck = play.deck;
        row
    }
}

/// The same test the analyser makes before it skips a track.
fn analysed(hit: &BrowseHit) -> bool {
    let stored = &hit.stored;
    stored.grid
        && stored.grid_analyser.is_none_or(|version| version >= GRID_VERSION)
        && stored.wave_head.starts_with(WAVEFORM_MAGIC)
        && stored.key
        && stored.loudness
}

pub(crate) fn seconds(frames: Option<i64>, rate: Option<u32>) -> Option<f64> {
    let (frames, rate) = (frames?, rate?);
    (rate > 0).then(|| frames as f64 / f64::from(rate))
}

fn failure(err: LibraryError) -> Reply {
    match err {
        LibraryError::UnknownPlaylist(_)
        | LibraryError::UnknownTrack(_)
        | LibraryError::UnknownSession(_)
        | LibraryError::UnknownRoot(_) => Reply::text(404, "Not Found", &err.to_string()),
        LibraryError::EmptyPlaylist
        | LibraryError::NotAPlaylist(_)
        | LibraryError::NotAFolder(_)
        | LibraryError::Cycle
        | LibraryError::BadEntries
        | LibraryError::BadPins
        | LibraryError::BadPath
        | LibraryError::BadRoot
        | LibraryError::OutsideRoots => Reply::text(400, "Bad Request", &err.to_string()),
        LibraryError::DuplicatePlaylist | LibraryError::Locked(_) => {
            Reply::text(409, "Conflict", &err.to_string())
        }
        other => Reply::text(500, "Internal Server Error", &other.to_string()),
    }
}

fn rows_reply<T: Serialize>(rows: &T) -> Reply {
    match serde_json::to_vec(rows) {
        Ok(body) => Reply::json(200, "OK", body, None),
        Err(err) => Reply::text(500, "Internal Server Error", &err.to_string()),
    }
}

fn done(value: Value) -> Reply {
    catalogue_changed();
    json_body(200, "OK", &value)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct NodeView {
    id: i64,
    parent_id: Option<i64>,
    kind: &'static str,
    name: String,
    notes: String,
    colour: Option<String>,
    locked: bool,
    /// The place in the pinned list, lowest first. `null` is not pinned.
    pinned: Option<i64>,
    query: Option<QueryView>,
    tracks: i64,
    seconds: f64,
    played: i64,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct QueryView {
    text: String,
    key: String,
    min_bpm: Option<f64>,
    max_bpm: Option<f64>,
    genre: String,
    /// `null` is every track, `false` only unplayed, `true` only played.
    played: Option<bool>,
}

impl QueryView {
    fn from_query(query: &Query) -> Self {
        Self {
            text: query.text.clone().unwrap_or_default(),
            key: query.musical_key.clone().unwrap_or_default(),
            min_bpm: query.min_bpm,
            max_bpm: query.max_bpm,
            genre: query.genre.clone().unwrap_or_default(),
            played: query.played,
        }
    }

    fn to_query(&self) -> Query {
        let some = |text: &str| {
            let text = text.trim();
            (!text.is_empty()).then(|| text.to_string())
        };
        Query {
            text: some(&self.text),
            musical_key: some(&self.key),
            min_bpm: self.min_bpm.filter(|bpm| bpm.is_finite()),
            max_bpm: self.max_bpm.filter(|bpm| bpm.is_finite()),
            genre: some(&self.genre),
            played: self.played,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SessionView {
    id: i64,
    started_ms: i64,
    ended_ms: Option<i64>,
    plays: i64,
}

/// A read for the pane, or `None` when the path is someone else's.
pub(crate) fn read(
    library: &Library,
    analysis: &AnalysisView,
    path: &str,
    query: &Query,
    raw_query: &str,
) -> Option<Reply> {
    if path == "/api/tree" {
        return Some(tree(library));
    }
    if path == "/api/tracks" {
        // The search below a playlist asks for the first rows only.
        let limit = raw_query
            .split('&')
            .find_map(|pair| pair.strip_prefix("limit="))
            .and_then(|limit| limit.parse().ok());
        return Some(match library.browse_first(query, limit) {
            Ok(hits) => rows_reply(
                &hits
                    .into_iter()
                    .map(|hit| Row::from_hit(hit, analysis))
                    .collect::<Vec<_>>(),
            ),
            Err(err) => failure(err),
        });
    }
    if path == "/api/history" {
        let session = raw_query
            .split('&')
            .find_map(|pair| pair.strip_prefix("session="))
            .and_then(|id| id.parse().ok());
        return Some(match library.plays(session, query) {
            Ok(plays) => rows_reply(
                &plays
                    .into_iter()
                    .map(|play| Row::from_play(play, analysis))
                    .collect::<Vec<_>>(),
            ),
            Err(err) => failure(err),
        });
    }
    if let Some(rest) = path.strip_prefix("/api/playlists/") {
        if let Ok(id) = rest.parse::<i64>() {
            return Some(match library.entries(id, query) {
                Ok(entries) => rows_reply(
                    &entries
                        .into_iter()
                        .map(|entry| Row::from_entry(entry, analysis))
                        .collect::<Vec<_>>(),
                ),
                Err(err) => failure(err),
            });
        }
    }
    if let Some(id) = path
        .strip_prefix("/api/tracks/")
        .and_then(|rest| rest.strip_suffix("/details"))
        .and_then(|id| id.parse::<i64>().ok())
    {
        return Some(details(library, id));
    }
    if path == "/api/roots" {
        return Some(match library.roots() {
            Ok(roots) => rows_reply(
                &roots
                    .into_iter()
                    .map(|root| json!({ "id": root.id, "path": root.path }))
                    .collect::<Vec<_>>(),
            ),
            Err(err) => failure(err),
        });
    }
    None
}

fn tree(library: &Library) -> Reply {
    let nodes = match library.nodes() {
        Ok(nodes) => nodes,
        Err(err) => return failure(err),
    };
    let sessions = match library.sessions() {
        Ok(sessions) => sessions,
        Err(err) => return failure(err),
    };
    let nodes: Vec<NodeView> = nodes
        .into_iter()
        .map(|node| NodeView {
            id: node.id,
            parent_id: node.parent_id,
            kind: node.kind.as_str(),
            name: node.name,
            notes: node.notes,
            colour: node.colour,
            locked: node.locked,
            pinned: node.pinned,
            query: node.query.as_ref().map(QueryView::from_query),
            tracks: node.tracks,
            seconds: node.seconds,
            played: node.played,
        })
        .collect();
    let sessions: Vec<SessionView> = sessions
        .into_iter()
        .map(|session| SessionView {
            id: session.id,
            started_ms: session.started_ms,
            ended_ms: session.ended_ms,
            plays: session.plays,
        })
        .collect();
    rows_reply(&json!({ "nodes": nodes, "sessions": sessions }))
}

fn details(library: &Library, id: i64) -> Reply {
    let placements = match library.placements(id) {
        Ok(placements) => placements,
        Err(err) => return failure(err),
    };
    let edited = library.edited_fields(id).unwrap_or_default();
    let playlists = library.playlists_with(id).unwrap_or_default();
    rows_reply(&json!({
        "id": id,
        "files": placements
            .into_iter()
            .map(|place| json!({ "path": place.path, "present": place.path.is_file() }))
            .collect::<Vec<_>>(),
        "edited": edited,
        "playlists": playlists,
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateNode {
    parent_id: Option<i64>,
    kind: String,
    name: String,
}

/// A JSON field that can be missing (leave it), `null` (clear it), or a value.
#[derive(Deserialize)]
struct Pins {
    ids: Vec<i64>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct EditNode {
    name: Option<String>,
    notes: Option<String>,
    #[serde(deserialize_with = "present")]
    colour: Option<Option<String>>,
    locked: Option<bool>,
    query: Option<QueryView>,
    pinned: Option<bool>,
}

fn present<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MoveNode {
    parent_id: Option<i64>,
    index: usize,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InsertEntries {
    track_ids: Vec<i64>,
    at: Option<usize>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entries {
    entry_ids: Vec<i64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MoveEntries {
    entry_ids: Vec<i64>,
    to: i64,
    at: Option<usize>,
    #[serde(default)]
    copy: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Played {
    track_ids: Vec<i64>,
    played: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Analyse {
    #[serde(default)]
    track_ids: Vec<i64>,
    #[serde(default)]
    force: bool,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct EditFields {
    title: Option<String>,
    artist: Option<String>,
    album: Option<String>,
    genre: Option<String>,
    #[serde(deserialize_with = "present")]
    year: Option<Option<i64>>,
    label: Option<String>,
    comment: Option<String>,
    #[serde(deserialize_with = "present")]
    key: Option<Option<String>>,
    rating: Option<u8>,
    #[serde(deserialize_with = "present")]
    colour: Option<Option<String>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EditTracks {
    track_ids: Vec<i64>,
    edit: EditFields,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Plays {
    play_ids: Vec<i64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExportPath {
    path: PathBuf,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ImportPlan {
    paths: Vec<PathBuf>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ImportFiles {
    paths: Vec<PathBuf>,
    #[serde(default)]
    roots: Vec<PathBuf>,
    playlist_id: Option<i64>,
    at: Option<usize>,
}

fn parse<'a, T: Deserialize<'a>>(body: &'a [u8]) -> Result<T, Reply> {
    serde_json::from_slice(body).map_err(|err| Reply::text(400, "Bad Request", &err.to_string()))
}

macro_rules! body {
    ($body:expr) => {
        match parse($body) {
            Ok(value) => value,
            Err(reply) => return Some(reply),
        }
    };
}

macro_rules! lock {
    ($library:expr) => {
        match $library.lock() {
            Ok(library) => library,
            Err(_) => return Some(Reply::text(500, "Internal Server Error", "catalogue lock")),
        }
    };
}

/// An edit from the pane, or `None` when the path is not one of these.
///
/// | Request | Body | Effect |
/// |---|---|---|
/// | `POST /api/nodes` | `parentId, kind, name` | New folder, playlist, or smart playlist |
/// | `PATCH /api/nodes/{id}` | `name, notes, colour, locked, query, pinned` | Change what is sent |
/// | `POST /api/pins/order` | `ids` | Every pinned playlist, in its new order |
/// | `POST /api/nodes/{id}/move` | `parentId, index` | Into a folder, at a place |
/// | `POST /api/nodes/{id}/duplicate` | | A copy next to it |
/// | `DELETE /api/nodes/{id}` | | With everything inside |
/// | `POST /api/nodes/{id}/reset-played` | | Clear the flag on every track it holds |
/// | `POST /api/nodes/{id}/analyse` | `force` | Analyse every track it holds |
/// | `POST /api/nodes/{id}/export` | `path` | Write an M3U8 file |
/// | `POST /api/playlists/{id}/entries` | `trackIds, at` | Insert |
/// | `POST /api/playlists/{id}/remove` | `entryIds` | Remove entries |
/// | `POST /api/playlists/{id}/order` | `entryIds` | The same entries in a new order |
/// | `POST /api/playlists/{id}/move` | `entryIds, to, at, copy` | To another playlist, or within one |
/// | `POST /api/tracks/played` | `trackIds, played` | Set or clear the flag |
/// | `POST /api/tracks/edit` | `trackIds, edit` | Write the fields in `edit` |
/// | `POST /api/tracks/analyse` | `trackIds, force` | Analyse, or measure again |
/// | `POST /api/analysis/cancel` | | Drop the tracks that wait for the analyser |
/// | `POST /api/tracks/{id}/reveal` | | Show the file in the file manager |
/// | `POST /api/history/remove` | `playIds` | Forget these plays |
/// | `DELETE /api/history/{id}` | | Forget a session |
/// | `POST /api/import/plan` | `paths` | Which files need a new root, and a suggested folder |
/// | `POST /api/import` | `paths, roots, playlistId, at` | Add files, and the roots they need |
pub(crate) fn write(
    library: &Mutex<Library>,
    batch: Option<&Batch>,
    method: &str,
    path: &str,
    body: &[u8],
) -> Option<Reply> {
    let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    let id = |index: usize| parts.get(index).and_then(|text| text.parse::<i64>().ok());
    match (method, parts.as_slice()) {
        ("POST", ["api", "nodes"]) => {
            let asked: CreateNode = body!(body);
            let Some(kind) = NodeKind::parse(&asked.kind) else {
                return Some(Reply::text(400, "Bad Request", "kind is folder, playlist, or smart"));
            };
            let mut library = lock!(library);
            Some(match library.create_node(asked.parent_id, kind, &asked.name) {
                Ok(id) => done(json!({ "id": id })),
                Err(err) => failure(err),
            })
        }
        ("PATCH", ["api", "nodes", _]) => {
            let node = id(2)?;
            let asked: EditNode = body!(body);
            let edit = NodeEdit {
                name: asked.name,
                notes: asked.notes,
                colour: asked.colour,
                locked: asked.locked,
                query: asked.query.as_ref().map(QueryView::to_query),
                pinned: asked.pinned,
            };
            let mut library = lock!(library);
            Some(match library.edit_node(node, &edit) {
                Ok(()) => done(json!({ "id": node })),
                Err(err) => failure(err),
            })
        }
        ("POST", ["api", "nodes", _, "move"]) => {
            let node = id(2)?;
            let asked: MoveNode = body!(body);
            let mut library = lock!(library);
            Some(match library.move_node(node, asked.parent_id, asked.index) {
                Ok(()) => done(json!({ "id": node })),
                Err(err) => failure(err),
            })
        }
        ("POST", ["api", "nodes", _, "duplicate"]) => {
            let node = id(2)?;
            let mut library = lock!(library);
            Some(match library.duplicate_node(node) {
                Ok(copy) => done(json!({ "id": copy })),
                Err(err) => failure(err),
            })
        }
        ("DELETE", ["api", "nodes", _]) => {
            let node = id(2)?;
            let mut library = lock!(library);
            Some(match library.delete_node(node) {
                Ok(()) => done(json!({ "id": node })),
                Err(err) => failure(err),
            })
        }
        ("POST", ["api", "nodes", _, "reset-played"]) => {
            let node = id(2)?;
            let mut library = lock!(library);
            let tracks = match library.node_track_ids(node) {
                Ok(tracks) => tracks,
                Err(err) => return Some(failure(err)),
            };
            Some(match library.set_played(&tracks, false) {
                Ok(()) => done(json!({ "tracks": tracks.len() })),
                Err(err) => failure(err),
            })
        }
        ("POST", ["api", "nodes", _, "analyse"]) => {
            let node = id(2)?;
            let asked: Analyse = body!(body);
            let tracks = match lock!(library).node_track_ids(node) {
                Ok(tracks) => tracks,
                Err(err) => return Some(failure(err)),
            };
            Some(analyse(batch, &tracks, asked.force))
        }
        ("POST", ["api", "nodes", _, "export"]) => {
            let node = id(2)?;
            let asked: ExportPath = body!(body);
            let library = lock!(library);
            Some(export(&library, node, &asked.path))
        }
        ("POST", ["api", "playlists", _, "entries"]) => {
            let playlist = id(2)?;
            let asked: InsertEntries = body!(body);
            let mut library = lock!(library);
            Some(match library.insert_entries(playlist, &asked.track_ids, asked.at) {
                Ok(entries) => done(json!({ "entryIds": entries })),
                Err(err) => failure(err),
            })
        }
        ("POST", ["api", "playlists", _, "remove"]) => {
            let playlist = id(2)?;
            let asked: Entries = body!(body);
            let mut library = lock!(library);
            Some(match library.remove_entries(playlist, &asked.entry_ids) {
                Ok(()) => done(json!({ "removed": asked.entry_ids.len() })),
                Err(err) => failure(err),
            })
        }
        ("POST", ["api", "pins", "order"]) => {
            let asked: Pins = body!(body);
            let mut library = lock!(library);
            Some(match library.order_pins(&asked.ids) {
                Ok(()) => done(json!({ "ids": asked.ids })),
                Err(err) => failure(err),
            })
        }
        ("POST", ["api", "playlists", _, "order"]) => {
            let playlist = id(2)?;
            let asked: Entries = body!(body);
            let mut library = lock!(library);
            Some(match library.reorder_entries(playlist, &asked.entry_ids) {
                Ok(()) => done(json!({ "id": playlist })),
                Err(err) => failure(err),
            })
        }
        ("POST", ["api", "playlists", _, "move"]) => {
            let playlist = id(2)?;
            let asked: MoveEntries = body!(body);
            let mut library = lock!(library);
            Some(
                match library.move_entries(playlist, &asked.entry_ids, asked.to, asked.at, asked.copy)
                {
                    Ok(entries) => done(json!({ "entryIds": entries })),
                    Err(err) => failure(err),
                },
            )
        }
        ("POST", ["api", "tracks", "played"]) => {
            let asked: Played = body!(body);
            let mut library = lock!(library);
            Some(match library.set_played(&asked.track_ids, asked.played) {
                Ok(()) => done(json!({ "tracks": asked.track_ids.len() })),
                Err(err) => failure(err),
            })
        }
        ("POST", ["api", "tracks", "edit"]) => {
            let asked: EditTracks = body!(body);
            let fields = asked.edit;
            let edit = TrackEdit {
                title: fields.title,
                artist: fields.artist,
                album: fields.album,
                genre: fields.genre,
                year: fields.year,
                label: fields.label,
                comment: fields.comment,
                musical_key: fields.key,
                rating: fields.rating,
                colour: fields.colour,
            };
            let mut library = lock!(library);
            Some(match library.edit_tracks(&asked.track_ids, &edit) {
                Ok(()) => done(json!({ "tracks": asked.track_ids.len() })),
                Err(err) => failure(err),
            })
        }
        ("POST", ["api", "tracks", "analyse"]) => {
            let asked: Analyse = body!(body);
            Some(analyse(batch, &asked.track_ids, asked.force))
        }
        ("POST", ["api", "analysis", "cancel"]) => {
            let dropped = batch.map_or(0, Batch::cancel);
            Some(done(json!({ "dropped": dropped })))
        }
        ("POST", ["api", "tracks", _, "reveal"]) => {
            let track = id(2)?;
            let path = match lock!(library).existing_path(track) {
                Ok(Some(path)) => path,
                Ok(None) => return Some(Reply::text(404, "Not Found", "the file is missing")),
                Err(err) => return Some(failure(err)),
            };
            Some(match reveal(&path) {
                Ok(()) => json_body(200, "OK", &json!({ "path": path })),
                Err(err) => Reply::text(500, "Internal Server Error", &err.to_string()),
            })
        }
        ("POST", ["api", "history", "remove"]) => {
            let asked: Plays = body!(body);
            let mut library = lock!(library);
            Some(match library.remove_plays(&asked.play_ids) {
                Ok(()) => done(json!({ "removed": asked.play_ids.len() })),
                Err(err) => failure(err),
            })
        }
        ("DELETE", ["api", "history", _]) => {
            let session = id(2)?;
            let mut library = lock!(library);
            Some(match library.delete_session(session) {
                Ok(()) => done(json!({ "id": session })),
                Err(err) => failure(err),
            })
        }
        ("POST", ["api", "import", "plan"]) => {
            let asked: ImportPlan = body!(body);
            let library = lock!(library);
            Some(rows_reply(&plan(&library, &asked.paths)))
        }
        ("POST", ["api", "import"]) => {
            let asked: ImportFiles = body!(body);
            Some(import(library, batch, &asked))
        }
        _ => None,
    }
}

fn analyse(batch: Option<&Batch>, tracks: &[i64], force: bool) -> Reply {
    let Some(batch) = batch else {
        return Reply::text(503, "Service Unavailable", "the analyser is not running");
    };
    if force {
        batch.reanalyse(tracks);
    } else {
        batch.analyse(tracks);
    }
    done(json!({ "tracks": tracks.len(), "force": force }))
}

/// An extended M3U in UTF-8, one present file per entry. A track whose files
/// are all gone is left out and counted.
fn export(library: &Library, node: i64, path: &Path) -> Reply {
    let rows = match library.entries(node, &Query::default()) {
        Ok(rows) => rows,
        Err(err) => return failure(err),
    };
    let mut text = String::from("#EXTM3U\n");
    let mut skipped = 0;
    for row in &rows {
        let Ok(Some(file)) = library.existing_path(row.hit.id) else {
            skipped += 1;
            continue;
        };
        let length = seconds(row.hit.duration_frames, row.hit.sample_rate)
            .map_or(-1, |seconds| seconds.round() as i64);
        let name = if row.hit.artist.is_empty() {
            row.hit.title.clone()
        } else {
            format!("{} - {}", row.hit.artist, row.hit.title)
        };
        text.push_str(&format!("#EXTINF:{length},{name}\n{}\n", file.display()));
    }
    match std::fs::write(path, text) {
        Ok(()) => json_body(
            200,
            "OK",
            &json!({ "path": path, "written": rows.len() - skipped, "skipped": skipped }),
        ),
        Err(err) => Reply::text(500, "Internal Server Error", &err.to_string()),
    }
}

fn reveal(path: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        let mut argument = std::ffi::OsString::from("/select,");
        argument.push(path.as_os_str());
        std::process::Command::new("explorer").arg(argument).spawn()?;
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open").arg("-R").arg(path).spawn()?;
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let folder = path.parent().unwrap_or(path);
        std::process::Command::new("xdg-open").arg(folder).spawn()?;
    }
    Ok(())
}

#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Plan {
    /// Already under a root.
    pub known: Vec<PathBuf>,
    /// Outside every root. The suggested folder becomes a root, and the DJ
    /// can pick another folder that holds the same files.
    pub groups: Vec<PlanGroup>,
    pub refused: Vec<Refused>,
}

#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PlanGroup {
    pub folder: PathBuf,
    pub files: Vec<PathBuf>,
}

#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Refused {
    pub path: PathBuf,
    pub reason: String,
}

/// Sort the chosen files into those a root already covers and those that
/// need one. Files that need one are grouped by the deepest folder they
/// share. A drive is too wide to suggest, so files that only share a drive
/// are grouped by their own folder instead.
pub(crate) fn plan(library: &Library, paths: &[PathBuf]) -> Plan {
    let mut known = Vec::new();
    let mut outside = Vec::new();
    let mut refused = Vec::new();
    for path in paths {
        if !path.is_file() {
            refused.push(Refused {
                path: path.clone(),
                reason: "not a file".into(),
            });
            continue;
        }
        match library.root_of(path) {
            Ok(Some(_)) => known.push(path.clone()),
            Ok(None) => outside.push(plain(path)),
            Err(err) => refused.push(Refused {
                path: path.clone(),
                reason: err.to_string(),
            }),
        }
    }
    let mut groups: Vec<PlanGroup> = Vec::new();
    let mut by_drive: Vec<(PathBuf, Vec<PathBuf>)> = Vec::new();
    for file in outside {
        let drive: PathBuf = file.components().take(1).collect();
        match by_drive.iter_mut().find(|(seen, _)| *seen == drive) {
            Some((_, files)) => files.push(file),
            None => by_drive.push((drive, vec![file])),
        }
    }
    for (_, files) in by_drive {
        let shared = files
            .iter()
            .filter_map(|file| file.parent().map(Path::to_path_buf))
            .reduce(|a, b| common_folder(&a, &b))
            .unwrap_or_default();
        if shared.parent().is_some() && shared.components().count() > 1 {
            groups.push(PlanGroup {
                folder: shared,
                files,
            });
            continue;
        }
        for file in files {
            let folder = file.parent().map(Path::to_path_buf).unwrap_or_default();
            match groups.iter_mut().find(|group| group.folder == folder) {
                Some(group) => group.files.push(file),
                None => groups.push(PlanGroup {
                    folder,
                    files: vec![file],
                }),
            }
        }
    }
    Plan {
        known,
        groups,
        refused,
    }
}

fn common_folder(a: &Path, b: &Path) -> PathBuf {
    a.components()
        .zip(b.components())
        .take_while(|(left, right)| eq_component(left, right))
        .map(|(left, _)| left)
        .collect()
}

/// Windows paths do not care about case.
fn eq_component(a: &std::path::Component<'_>, b: &std::path::Component<'_>) -> bool {
    if cfg!(windows) {
        a.as_os_str()
            .to_string_lossy()
            .eq_ignore_ascii_case(&b.as_os_str().to_string_lossy())
    } else {
        a == b
    }
}

/// The canonical path without Windows' `\\?\` prefix, so it reads like the
/// path the DJ picked.
fn plain(path: &Path) -> PathBuf {
    let canon = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let text = canon.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC\\") => PathBuf::from(rest),
        _ => canon,
    }
}

#[cfg(test)]
fn under(file: &Path, folder: &Path) -> bool {
    let folder = plain(folder);
    let mut files = file.components();
    folder
        .components()
        .all(|part| files.next().is_some_and(|own| eq_component(&own, &part)))
}

/// Add the chosen roots, then the files. A file outside every root, the
/// chosen ones included, is refused. The import holds the catalogue lock for
/// one file at a time, so the window keeps reading while a long list goes in.
fn import(library: &Mutex<Library>, batch: Option<&Batch>, asked: &ImportFiles) -> Reply {
    let mut roots = Vec::new();
    for folder in &asked.roots {
        if !folder.is_dir() {
            return Reply::text(
                400,
                "Bad Request",
                &format!("{} is not a folder", folder.display()),
            );
        }
        let Ok(mut library) = library.lock() else {
            return Reply::text(500, "Internal Server Error", "catalogue lock");
        };
        match library.add_root(folder) {
            Ok(id) => roots.push(id),
            Err(err) => return failure(err),
        }
    }
    let mut tracks = Vec::new();
    let mut failed = Vec::new();
    for path in &asked.paths {
        let Ok(mut library) = library.lock() else {
            return Reply::text(500, "Internal Server Error", "catalogue lock");
        };
        let placed = match library.root_of(path) {
            Ok(Some(placed)) => placed,
            Ok(None) => {
                failed.push(Refused {
                    path: path.clone(),
                    reason: "not under a library folder".into(),
                });
                continue;
            }
            Err(err) => {
                failed.push(Refused {
                    path: path.clone(),
                    reason: err.to_string(),
                });
                continue;
            }
        };
        match library.import_file(placed.0, &placed.1) {
            Ok(id) => tracks.push(id),
            Err(err) => failed.push(Refused {
                path: path.clone(),
                reason: err.to_string(),
            }),
        }
    }
    let mut entries = Vec::new();
    if let Some(playlist) = asked.playlist_id {
        let Ok(mut library) = library.lock() else {
            return Reply::text(500, "Internal Server Error", "catalogue lock");
        };
        match library.insert_entries(playlist, &tracks, asked.at) {
            Ok(added) => entries = added,
            Err(err) => return failure(err),
        }
    }
    if let Some(batch) = batch {
        batch.enqueue(&tracks);
    }
    done(json!({
        "trackIds": tracks,
        "entryIds": entries,
        "roots": roots,
        "failed": failed,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wav(samples: &[i16]) -> Vec<u8> {
        let data: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        let mut out = Vec::new();
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&48_000u32.to_le_bytes());
        out.extend_from_slice(&96_000u32.to_le_bytes());
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&data);
        out
    }

    fn call(library: &Mutex<Library>, method: &str, path: &str, body: Value) -> Value {
        let reply = write(library, None, method, path, body.to_string().as_bytes())
            .unwrap_or_else(|| panic!("{method} {path} is not a pane route"));
        let value: Value = serde_json::from_slice(&reply.body).unwrap();
        assert!(reply.status < 300, "{method} {path}: {} {value}", reply.status);
        value
    }

    fn get(library: &Mutex<Library>, path: &str) -> Value {
        let library = library.lock().unwrap();
        let (path, raw) = path.split_once('?').unwrap_or((path, ""));
        let reply = read(&library, &AnalysisView::default(), path, &Query::default(), raw).unwrap();
        assert_eq!(reply.status, 200);
        serde_json::from_slice(&reply.body).unwrap()
    }

    /// Deleting a session, a playlist of either kind, or a folder leaves the
    /// rest of the tree as it was.
    #[test]
    fn the_pane_deletes_sessions_and_playlists() {
        let library = Mutex::new(Library::memory().unwrap());
        let make = |kind: &str, parent: Option<i64>| {
            call(&library, "POST", "/api/nodes", json!({ "kind": kind, "name": kind, "parentId": parent }))["id"]
                .as_i64()
                .unwrap()
        };
        let folder = make("folder", None);
        make("playlist", Some(folder));
        let playlist = make("playlist", None);
        let smart = make("smart", None);
        let (first, second) = {
            let mut open = library.lock().unwrap();
            (open.start_session(1).unwrap(), open.start_session(2).unwrap())
        };
        let ids = |list: &str| -> Vec<i64> {
            let tree = get(&library, "/api/tree");
            tree[list].as_array().unwrap().iter().map(|item| item["id"].as_i64().unwrap()).collect()
        };

        call(&library, "DELETE", &format!("/api/nodes/{playlist}"), json!({}));
        assert!(!ids("nodes").contains(&playlist));
        assert!(ids("nodes").contains(&smart));
        call(&library, "DELETE", &format!("/api/nodes/{smart}"), json!({}));
        assert_eq!(ids("nodes").len(), 2);
        call(&library, "DELETE", &format!("/api/nodes/{folder}"), json!({}));
        assert!(ids("nodes").is_empty());

        // The tree leaves out a session without plays, so ask the library.
        call(&library, "DELETE", &format!("/api/history/{first}"), json!({}));
        let gone = write(&library, None, "DELETE", &format!("/api/history/{first}"), b"").unwrap();
        assert_eq!(gone.status, 404);
        call(&library, "DELETE", &format!("/api/history/{second}"), json!({}));
    }

    #[test]
    fn a_row_says_where_its_track_stands_with_the_analyser() {
        let look = |complete: bool, analysis: &AnalysisView| {
            let hit = BrowseHit {
                id: 7,
                title: String::new(),
                artist: String::new(),
                album: String::new(),
                musical_key: None,
                duration_frames: None,
                sample_rate: None,
                bpm: None,
                genre: String::new(),
                year: None,
                label: String::new(),
                comment: String::new(),
                rating: 0,
                colour: None,
                played: false,
                play_count: 0,
                last_played_ms: None,
                added_ms: None,
                stored: dj_library::StoredAnalysis {
                    grid: complete,
                    grid_analyser: None,
                    wave_head: WAVEFORM_MAGIC.to_vec(),
                    key: true,
                    loudness: true,
                },
                path: None,
            };
            let row = Row::from_hit(hit, analysis);
            (row.analysis, row.analysis_note)
        };
        let mut now = AnalysisView::default();
        assert_eq!(look(true, &now), ("done", None));
        assert_eq!(look(false, &now), ("needed", None));

        // Measured again: what is stored does not hide that it waits or runs.
        now.queued.insert(7);
        assert_eq!(look(true, &now), ("done", None));
        now.forced.insert(7);
        assert_eq!(look(true, &now), ("queued", None));
        now.active = Some(7);
        assert_eq!(look(true, &now), ("running", None));

        let mut after = AnalysisView::default();
        let failure = |unreadable| Failure { reason: "why".into(), unreadable };
        after.failed.insert(7, failure(false));
        assert_eq!(look(false, &after), ("failed", Some("why".into())));
        assert_eq!(look(true, &after), ("done", None), "a grid set by hand settles it");
        after.failed.insert(7, failure(true));
        assert_eq!(look(true, &after), ("failed", Some("why".into())));
    }

    /// Files the window adds go under the folder the DJ confirmed, into the
    /// open playlist, and the list, the tree, and the history follow edits.
    #[test]
    fn the_pane_imports_orders_and_marks_tracks() {
        let base = std::env::temp_dir().join(format!("dj-pane-{}", std::process::id()));
        let folder = base.join("crate");
        std::fs::create_dir_all(&folder).unwrap();
        let first = folder.join("one.wav");
        let second = folder.join("two.wav");
        std::fs::write(&first, wav(&[1, 2, 3, 4])).unwrap();
        std::fs::write(&second, wav(&[4, 3, 2, 1])).unwrap();
        let library = Mutex::new(Library::memory().unwrap());

        let folder_node = call(&library, "POST", "/api/nodes", json!({ "kind": "folder", "name": "Sets", "parentId": null }));
        let sets = folder_node["id"].as_i64().unwrap();
        let playlist = call(&library, "POST", "/api/nodes", json!({ "kind": "playlist", "name": "Friday", "parentId": sets }))["id"]
            .as_i64()
            .unwrap();

        let planned = call(&library, "POST", "/api/import/plan", json!({ "paths": [first, second] }));
        assert_eq!(planned["groups"][0]["files"].as_array().unwrap().len(), 2);
        let root = planned["groups"][0]["folder"].clone();
        let imported = call(
            &library,
            "POST",
            "/api/import",
            json!({ "paths": [first, second, first], "roots": [root], "playlistId": playlist }),
        );
        let tracks: Vec<i64> = imported["trackIds"].as_array().unwrap().iter().map(|id| id.as_i64().unwrap()).collect();
        assert_eq!(tracks.len(), 3);
        assert_eq!(tracks[0], tracks[2], "the same file is one track");
        assert_eq!(get(&library, "/api/tracks").as_array().unwrap().len(), 2);
        assert_eq!(get(&library, "/api/tracks?limit=1").as_array().unwrap().len(), 1);

        let rows = get(&library, &format!("/api/playlists/{playlist}"));
        let entries: Vec<i64> = rows.as_array().unwrap().iter().map(|row| row["entryId"].as_i64().unwrap()).collect();
        assert_eq!(entries.len(), 3, "a playlist can hold a track twice");
        assert_eq!(rows[0]["analysis"], "needed");
        assert_eq!(rows[0]["missing"], false);

        call(&library, "POST", &format!("/api/playlists/{playlist}/order"), json!({ "entryIds": [entries[2], entries[1], entries[0]] }));
        call(&library, "POST", &format!("/api/playlists/{playlist}/remove"), json!({ "entryIds": [entries[0]] }));
        let rows = get(&library, &format!("/api/playlists/{playlist}"));
        assert_eq!(rows[0]["entryId"].as_i64(), Some(entries[2]));
        assert_eq!(rows.as_array().unwrap().len(), 2);

        call(&library, "POST", "/api/tracks/edit", json!({ "trackIds": [tracks[1]], "edit": { "genre": "Techno", "rating": 3, "key": null } }));
        call(&library, "POST", "/api/tracks/played", json!({ "trackIds": [tracks[0]], "played": true }));
        let tree = get(&library, "/api/tree");
        let friday = tree["nodes"].as_array().unwrap().iter().find(|node| node["id"].as_i64() == Some(playlist)).unwrap();
        assert_eq!(friday["tracks"], 2);
        assert_eq!(friday["played"], 1);
        call(&library, "POST", &format!("/api/nodes/{sets}/reset-played"), json!({}));
        let rows = get(&library, "/api/tracks");
        assert!(rows.as_array().unwrap().iter().all(|row| row["played"] == false));
        assert!(rows.as_array().unwrap().iter().any(|row| row["genre"] == "Techno" && row["rating"] == 3));

        {
            let mut open = library.lock().unwrap();
            let session = open.start_session(1).unwrap();
            open.record_play(session, tracks[1], Some(1), 2).unwrap();
        }
        let history = get(&library, "/api/history");
        assert_eq!(history[0]["deck"], 1);
        let play = history[0]["playId"].as_i64().unwrap();
        call(&library, "POST", "/api/history/remove", json!({ "playIds": [play] }));
        assert!(get(&library, "/api/history").as_array().unwrap().is_empty());

        call(&library, "PATCH", &format!("/api/nodes/{playlist}"), json!({ "locked": true, "colour": "#e0a040" }));
        let refused = write(&library, None, "POST", &format!("/api/playlists/{playlist}/remove"), json!({ "entryIds": [entries[1]] }).to_string().as_bytes()).unwrap();
        assert_eq!(refused.status, 409);

        call(&library, "PATCH", &format!("/api/nodes/{playlist}"), json!({ "pinned": true }));
        let pinned = |library: &Mutex<Library>| {
            get(library, "/api/tree")["nodes"]
                .as_array()
                .unwrap()
                .iter()
                .find(|node| node["id"].as_i64() == Some(playlist))
                .unwrap()["pinned"]
                .clone()
        };
        assert_eq!(pinned(&library), json!(0), "a locked playlist can be pinned");
        let folder_pin = write(&library, None, "PATCH", &format!("/api/nodes/{sets}"), json!({ "pinned": true }).to_string().as_bytes()).unwrap();
        assert_ne!(folder_pin.status, 200, "a folder is not pinned");
        call(&library, "POST", "/api/pins/order", json!({ "ids": [playlist] }));
        let wrong = write(&library, None, "POST", "/api/pins/order", json!({ "ids": [sets] }).to_string().as_bytes()).unwrap();
        assert_eq!(wrong.status, 400, "an order has to name the pinned playlists");
        call(&library, "PATCH", &format!("/api/nodes/{playlist}"), json!({ "pinned": false }));
        assert_eq!(pinned(&library), Value::Null);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn files_outside_the_roots_are_grouped_by_the_folder_they_share() {
        let base = std::env::temp_dir().join(format!("dj-plan-{}", std::process::id()));
        let inside = base.join("music");
        let crate_a = base.join("new").join("a");
        let crate_b = base.join("new").join("b");
        for folder in [&inside, &crate_a, &crate_b] {
            std::fs::create_dir_all(folder).unwrap();
        }
        let known = inside.join("one.wav");
        let first = crate_a.join("two.wav");
        let second = crate_b.join("three.wav");
        for file in [&known, &first, &second] {
            std::fs::write(file, b"x").unwrap();
        }
        let mut library = Library::memory().unwrap();
        library.add_root(&inside).unwrap();
        let missing = base.join("gone.wav");
        let planned = plan(&library, &[known.clone(), first.clone(), second.clone(), missing.clone()]);
        assert_eq!(planned.known, vec![known]);
        assert_eq!(planned.groups.len(), 1);
        assert_eq!(planned.groups[0].folder, plain(&base.join("new")));
        assert_eq!(planned.groups[0].files.len(), 2);
        assert_eq!(planned.refused[0].path, missing);
        assert!(under(&plain(&first), &base.join("new")));
        assert!(!under(&plain(&first), &crate_b));
        let _ = std::fs::remove_dir_all(&base);
    }
}
