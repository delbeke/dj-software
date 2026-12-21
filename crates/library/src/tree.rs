//! Folders, playlists, and smart playlists, and the entries of a playlist.
//!
//! A folder holds folders and playlists. A playlist holds entries, in the
//! order the DJ will play them. A smart playlist holds a saved search, so its
//! rows are whatever the catalogue matches now. Siblings keep an order of
//! their own, and a name only has to differ from its siblings.
//!
//! An entry is a row with its own id, so the same track can sit in a playlist
//! twice and one of the two can be moved or removed. Positions run from `0`
//! without gaps. Every change writes the whole order back, which is simple
//! and fast enough for a playlist a person built.
//!
//! A playlist or a smart playlist can be pinned. The pinned ones form a flat
//! list beside the tree, in the order they were pinned, so the browse knob
//! can step through a night's lists without opening folders. A folder is not
//! pinned: it has no rows to show.
//!
//! A locked playlist keeps its name, its entries, and its place in the
//! catalogue until it is unlocked. A pin is not part of that, so a locked
//! playlist can be pinned and unpinned. Played flags are the track's, so a lock
//! does not stop those.

use rusqlite::{params, OptionalExtension, Transaction};

use crate::{
    query_genre, query_key, query_pattern, read_hit_at, read_track, BrowseHit, Error, Library,
    Playlist, Query, Result, Track, HIT, MATCH, TRACK,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeKind {
    Folder,
    Playlist,
    Smart,
}

impl NodeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            NodeKind::Folder => "folder",
            NodeKind::Playlist => "playlist",
            NodeKind::Smart => "smart",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "folder" => Some(NodeKind::Folder),
            "playlist" => Some(NodeKind::Playlist),
            "smart" => Some(NodeKind::Smart),
            _ => None,
        }
    }
}

/// One row of the tree, with the totals the tree and the footer show.
#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub id: i64,
    pub parent_id: Option<i64>,
    pub kind: NodeKind,
    pub name: String,
    pub position: i64,
    pub notes: String,
    pub colour: Option<String>,
    pub locked: bool,
    /// The place in the pinned list, lowest first. `None` is not pinned.
    /// The numbers can have gaps.
    pub pinned: Option<i64>,
    /// Only a smart playlist has one.
    pub query: Option<Query>,
    /// Entries in a playlist, matches in a smart playlist. A folder counts `0`.
    pub tracks: i64,
    pub seconds: f64,
    pub played: i64,
}

/// A change to a node. `None` leaves that field alone.
#[derive(Debug, Clone, Default)]
pub struct NodeEdit {
    pub name: Option<String>,
    pub notes: Option<String>,
    pub colour: Option<Option<String>>,
    pub locked: Option<bool>,
    pub query: Option<Query>,
    /// Pin to the end of the pinned list, or take out of it.
    pub pinned: Option<bool>,
}

/// A playlist row. A smart playlist's rows have no entry id.
#[derive(Debug, Clone, PartialEq)]
pub struct EntryHit {
    pub entry_id: Option<i64>,
    pub position: i64,
    pub hit: BrowseHit,
}

struct NodeRow {
    kind: NodeKind,
    parent_id: Option<i64>,
    locked: bool,
    name: String,
}

impl Library {
    /// Every folder and playlist, parents before their children, siblings in
    /// their order.
    pub fn nodes(&self) -> Result<Vec<Node>> {
        let mut statement = self.conn.prepare(
            "SELECT playlists.id, playlists.parent_id, playlists.kind, playlists.name,
                    playlists.position, playlists.notes, playlists.colour,
                    playlists.locked, playlists.query, playlists.pinned,
                    COUNT(entries.id),
                    COALESCE(SUM(CASE WHEN tracks.sample_rate > 0
                        THEN tracks.duration_frames * 1.0 / tracks.sample_rate END), 0),
                    COALESCE(SUM(tracks.played), 0)
             FROM playlists
             LEFT JOIN playlist_tracks AS entries ON entries.playlist_id = playlists.id
             LEFT JOIN tracks ON tracks.id = entries.track_id
             GROUP BY playlists.id
             ORDER BY playlists.position, playlists.id",
        )?;
        let mut flat = statement
            .query_map([], |row| {
                let kind: String = row.get(2)?;
                let query: Option<String> = row.get(8)?;
                Ok(Node {
                    id: row.get(0)?,
                    parent_id: row.get(1)?,
                    kind: NodeKind::parse(&kind).unwrap_or(NodeKind::Playlist),
                    name: row.get(3)?,
                    position: row.get(4)?,
                    notes: row.get(5)?,
                    colour: row.get(6)?,
                    locked: row.get(7)?,
                    pinned: row.get(9)?,
                    query: query.as_deref().map(Query::from_text),
                    tracks: row.get(10)?,
                    seconds: row.get(11)?,
                    played: row.get(12)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for node in flat.iter_mut().filter(|node| node.kind == NodeKind::Smart) {
            let hits = self.browse(node.query.as_ref().unwrap_or(&Query::default()))?;
            node.tracks = hits.len() as i64;
            node.seconds = hits.iter().filter_map(seconds).sum();
            node.played = hits.iter().filter(|hit| hit.played).count() as i64;
        }
        Ok(depth_first(flat))
    }

    pub fn node(&self, id: i64) -> Result<Node> {
        self.nodes()?
            .into_iter()
            .find(|node| node.id == id)
            .ok_or(Error::UnknownPlaylist(id))
    }

    /// A new node, last among its siblings. A parent has to be a folder.
    pub fn create_node(&mut self, parent: Option<i64>, kind: NodeKind, name: &str) -> Result<i64> {
        let name = name.trim();
        if name.is_empty() {
            return Err(Error::EmptyPlaylist);
        }
        let tx = self.conn.transaction()?;
        if let Some(parent) = parent {
            require_folder(&tx, parent)?;
        }
        let position = sibling_ids(&tx, parent)?.len() as i64;
        let query = (kind == NodeKind::Smart).then(|| Query::default().to_text());
        let id = tx
            .query_row(
                "INSERT INTO playlists (parent_id, kind, name, position, query)
                 VALUES (?1, ?2, ?3, ?4, ?5) RETURNING id",
                params![parent, kind.as_str(), name, position, query],
                |row| row.get(0),
            )
            .map_err(duplicate_name)?;
        tx.commit()?;
        Ok(id)
    }

    /// A playlist at the top of the tree.
    pub fn create_playlist(&mut self, name: &str) -> Result<i64> {
        self.create_node(None, NodeKind::Playlist, name)
    }

    /// Every plain playlist, by name.
    pub fn playlists(&self) -> Result<Vec<Playlist>> {
        let mut statement = self.conn.prepare(
            "SELECT id, name FROM playlists WHERE kind = 'playlist' ORDER BY name, id",
        )?;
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

    /// Rename, describe, colour, lock, or change a smart playlist's search.
    /// A locked node takes only the unlock, and the other fields of the same
    /// edit once it is unlocked.
    pub fn edit_node(&mut self, id: i64, edit: &NodeEdit) -> Result<()> {
        let tx = self.conn.transaction()?;
        let row = node_row(&tx, id)?;
        let locked = edit.locked.unwrap_or(row.locked);
        let changes_more = edit.name.is_some()
            || edit.notes.is_some()
            || edit.colour.is_some()
            || edit.query.is_some();
        if locked && row.locked && changes_more {
            return Err(Error::Locked(id));
        }
        if let Some(name) = &edit.name {
            let name = name.trim();
            if name.is_empty() {
                return Err(Error::EmptyPlaylist);
            }
            if name != row.name {
                tx.execute("UPDATE playlists SET name = ?2 WHERE id = ?1", params![id, name])
                    .map_err(duplicate_name)?;
            }
        }
        if let Some(notes) = &edit.notes {
            tx.execute("UPDATE playlists SET notes = ?2 WHERE id = ?1", params![id, notes])?;
        }
        if let Some(colour) = &edit.colour {
            tx.execute("UPDATE playlists SET colour = ?2 WHERE id = ?1", params![id, colour])?;
        }
        if let Some(query) = &edit.query {
            if row.kind != NodeKind::Smart {
                return Err(Error::NotAPlaylist(id));
            }
            tx.execute(
                "UPDATE playlists SET query = ?2 WHERE id = ?1",
                params![id, query.to_text()],
            )?;
        }
        if let Some(locked) = edit.locked {
            tx.execute("UPDATE playlists SET locked = ?2 WHERE id = ?1", params![id, locked])?;
        }
        if let Some(pinned) = edit.pinned {
            if row.kind == NodeKind::Folder {
                return Err(Error::NotAPlaylist(id));
            }
            let place: Option<i64> = tx.query_row(
                "SELECT pinned FROM playlists WHERE id = ?1",
                [id],
                |row| row.get(0),
            )?;
            if pinned && place.is_none() {
                tx.execute(
                    "UPDATE playlists
                     SET pinned = (SELECT COALESCE(MAX(pinned) + 1, 0) FROM playlists)
                     WHERE id = ?1",
                    [id],
                )?;
            } else if !pinned {
                tx.execute("UPDATE playlists SET pinned = NULL WHERE id = ?1", [id])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// The pinned playlists in a new order. `ids` has to name every pinned
    /// playlist once, and nothing else.
    pub fn order_pins(&mut self, ids: &[i64]) -> Result<()> {
        let tx = self.conn.transaction()?;
        let mut pinned: Vec<i64> = tx
            .prepare("SELECT id FROM playlists WHERE pinned IS NOT NULL")?
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let mut asked = ids.to_vec();
        pinned.sort_unstable();
        asked.sort_unstable();
        if pinned != asked {
            return Err(Error::BadPins);
        }
        for (place, id) in ids.iter().enumerate() {
            tx.execute(
                "UPDATE playlists SET pinned = ?2 WHERE id = ?1",
                params![id, place as i64],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Put `id` under `parent` at `index` among its new siblings. A folder
    /// cannot go inside itself. The name has to be free in the new folder.
    pub fn move_node(&mut self, id: i64, parent: Option<i64>, index: usize) -> Result<()> {
        let tx = self.conn.transaction()?;
        let row = node_row(&tx, id)?;
        if let Some(parent) = parent {
            require_folder(&tx, parent)?;
            let mut cursor = Some(parent);
            while let Some(at) = cursor {
                if at == id {
                    return Err(Error::Cycle);
                }
                cursor = node_row(&tx, at)?.parent_id;
            }
        }
        let mut old = sibling_ids(&tx, row.parent_id)?;
        old.retain(|sibling| *sibling != id);
        if row.parent_id != parent {
            write_sibling_order(&tx, &old)?;
            tx.execute(
                "UPDATE playlists SET parent_id = ?2 WHERE id = ?1",
                params![id, parent],
            )
            .map_err(duplicate_name)?;
        }
        let mut new = sibling_ids(&tx, parent)?;
        new.retain(|sibling| *sibling != id);
        new.insert(index.min(new.len()), id);
        write_sibling_order(&tx, &new)?;
        tx.commit()?;
        Ok(())
    }

    /// A copy next to the original, named "… copy". A folder is copied with
    /// everything inside it. The copy is unlocked.
    pub fn duplicate_node(&mut self, id: i64) -> Result<i64> {
        let tx = self.conn.transaction()?;
        let row = node_row(&tx, id)?;
        let name = free_name(&tx, row.parent_id, &format!("{} copy", row.name))?;
        let copy = copy_node(&tx, id, row.parent_id, &name)?;
        let mut siblings = sibling_ids(&tx, row.parent_id)?;
        siblings.retain(|sibling| *sibling != copy);
        let at = siblings.iter().position(|sibling| *sibling == id).map_or(siblings.len(), |at| at + 1);
        siblings.insert(at, copy);
        write_sibling_order(&tx, &siblings)?;
        tx.commit()?;
        Ok(copy)
    }

    /// Delete a node and everything inside it. Tracks and cues stay. A locked
    /// playlist anywhere inside stops the delete.
    pub fn delete_node(&mut self, id: i64) -> Result<()> {
        let tx = self.conn.transaction()?;
        let row = node_row(&tx, id)?;
        for inside in descendants(&tx, id)? {
            if node_row(&tx, inside)?.locked {
                return Err(Error::Locked(inside));
            }
        }
        tx.execute("DELETE FROM playlists WHERE id = ?1", [id])?;
        let siblings = sibling_ids(&tx, row.parent_id)?;
        write_sibling_order(&tx, &siblings)?;
        tx.commit()?;
        Ok(())
    }

    pub fn delete_playlist(&mut self, id: i64) -> Result<()> {
        self.delete_node(id)
    }

    /// The rows of a playlist in its order, or a smart playlist's matches.
    /// `query` narrows either. A folder has no rows.
    pub fn entries(&self, id: i64, query: &Query) -> Result<Vec<EntryHit>> {
        let row = node_row(&self.conn, id)?;
        match row.kind {
            NodeKind::Folder => Err(Error::NotAPlaylist(id)),
            NodeKind::Smart => {
                let saved = self.smart_query(id)?;
                let hits = self.browse(&saved)?;
                let narrow: std::collections::HashSet<i64> = if query == &Query::default() {
                    hits.iter().map(|hit| hit.id).collect()
                } else {
                    self.browse(query)?.into_iter().map(|hit| hit.id).collect()
                };
                Ok(hits
                    .into_iter()
                    .filter(|hit| narrow.contains(&hit.id))
                    .enumerate()
                    .map(|(position, hit)| EntryHit {
                        entry_id: None,
                        position: position as i64,
                        hit,
                    })
                    .collect())
            }
            NodeKind::Playlist => {
                let pattern = query_pattern(query);
                let key = query_key(query);
                let genre = query_genre(query);
                let sql = format!(
                    "SELECT playlist_tracks.id, playlist_tracks.position, {HIT}
                     FROM playlist_tracks
                     JOIN tracks ON tracks.id = playlist_tracks.track_id
                     LEFT JOIN grids ON grids.track_id = tracks.id
                     WHERE playlist_tracks.playlist_id = ?7
                       AND {MATCH}
                     ORDER BY playlist_tracks.position, playlist_tracks.id"
                );
                let mut statement = self.conn.prepare(&sql)?;
                let rows = statement
                    .query_map(
                        params![pattern, key, query.min_bpm, query.max_bpm, genre, query.played, id],
                        |row| {
                            Ok(EntryHit {
                                entry_id: Some(row.get(0)?),
                                position: row.get(1)?,
                                hit: read_hit_at(row, 2)?,
                            })
                        },
                    )?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(rows)
            }
        }
    }

    /// The rows of [`Library::entries`] without their entry ids.
    pub fn browse_playlist(&self, playlist_id: i64, query: &Query) -> Result<Vec<BrowseHit>> {
        Ok(self
            .entries(playlist_id, query)?
            .into_iter()
            .map(|entry| entry.hit)
            .collect())
    }

    /// The playlist's tracks in its order, with the waveform.
    pub fn playlist(&self, playlist_id: i64) -> Result<Vec<Track>> {
        require_playlist(&self.conn, playlist_id)?;
        let mut statement = self.conn.prepare(&format!(
            "SELECT {TRACK} FROM playlist_tracks
             JOIN tracks ON tracks.id = playlist_tracks.track_id
             WHERE playlist_id = ?1
             ORDER BY position, playlist_tracks.id"
        ))?;
        let tracks = statement
            .query_map([playlist_id], read_track)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(tracks)
    }

    /// Put tracks into a playlist at `at`, or at the end. A track that is
    /// already there gets a second entry. Returns the new entry ids.
    pub fn insert_entries(
        &mut self,
        playlist_id: i64,
        track_ids: &[i64],
        at: Option<usize>,
    ) -> Result<Vec<i64>> {
        for track in track_ids {
            self.require_track(*track)?;
        }
        let tx = self.conn.transaction()?;
        require_open_playlist(&tx, playlist_id)?;
        let added = insert_into(&tx, playlist_id, track_ids, at)?;
        tx.commit()?;
        Ok(added)
    }

    /// Append a track.
    pub fn add_to_playlist(&mut self, playlist_id: i64, track_id: i64) -> Result<()> {
        self.insert_entries(playlist_id, &[track_id], None)?;
        Ok(())
    }

    /// Take these entries off the playlist. The tracks stay in the catalogue.
    pub fn remove_entries(&mut self, playlist_id: i64, entry_ids: &[i64]) -> Result<()> {
        let tx = self.conn.transaction()?;
        require_open_playlist(&tx, playlist_id)?;
        let mut order = entry_order(&tx, playlist_id)?;
        if entry_ids.iter().any(|entry| !order.contains(entry)) {
            return Err(Error::BadEntries);
        }
        for entry in entry_ids {
            tx.execute("DELETE FROM playlist_tracks WHERE id = ?1", [entry])?;
        }
        order.retain(|entry| !entry_ids.contains(entry));
        write_entry_order(&tx, &order)?;
        tx.commit()?;
        Ok(())
    }

    /// Take every entry of a track off a playlist.
    pub fn remove_from_playlist(&mut self, playlist_id: i64, track_id: i64) -> Result<()> {
        self.require_track(track_id)?;
        let entries: Vec<i64> = {
            let mut statement = self.conn.prepare(
                "SELECT id FROM playlist_tracks WHERE playlist_id = ?1 AND track_id = ?2",
            )?;
            let rows = statement
                .query_map(params![playlist_id, track_id], |row| row.get(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            rows
        };
        self.remove_entries(playlist_id, &entries)
    }

    /// The playlist's own entries in a new order. Anything else is refused.
    pub fn reorder_entries(&mut self, playlist_id: i64, entry_ids: &[i64]) -> Result<()> {
        let tx = self.conn.transaction()?;
        require_open_playlist(&tx, playlist_id)?;
        let mut current = entry_order(&tx, playlist_id)?;
        let mut asked = entry_ids.to_vec();
        current.sort_unstable();
        asked.sort_unstable();
        if current != asked {
            return Err(Error::BadEntries);
        }
        write_entry_order(&tx, entry_ids)?;
        tx.commit()?;
        Ok(())
    }

    /// Move or copy entries to `to`, at `at` among the target's rows as they
    /// were before the move, or at the end. A move inside one playlist keeps
    /// the entries. Returns the entry ids in the target, in their new order.
    pub fn move_entries(
        &mut self,
        from: i64,
        entry_ids: &[i64],
        to: i64,
        at: Option<usize>,
        copy: bool,
    ) -> Result<Vec<i64>> {
        let tx = self.conn.transaction()?;
        require_open_playlist(&tx, to)?;
        if !copy {
            require_open_playlist(&tx, from)?;
        } else {
            require_playlist(&tx, from)?;
        }
        let source = entry_order(&tx, from)?;
        if entry_ids.iter().any(|entry| !source.contains(entry)) {
            return Err(Error::BadEntries);
        }
        // The dragged rows keep the order they have in the source.
        let picked: Vec<i64> = source
            .iter()
            .copied()
            .filter(|entry| entry_ids.contains(entry))
            .collect();
        if from == to && !copy {
            let at = at.unwrap_or(source.len()).min(source.len());
            let before = source[..at].iter().filter(|entry| picked.contains(entry)).count();
            let mut rest: Vec<i64> = source
                .iter()
                .copied()
                .filter(|entry| !picked.contains(entry))
                .collect();
            let place = at - before;
            for (offset, entry) in picked.iter().enumerate() {
                rest.insert(place + offset, *entry);
            }
            write_entry_order(&tx, &rest)?;
            tx.commit()?;
            return Ok(picked);
        }
        let mut tracks = Vec::with_capacity(picked.len());
        for entry in &picked {
            let track: i64 = tx.query_row(
                "SELECT track_id FROM playlist_tracks WHERE id = ?1",
                [entry],
                |row| row.get(0),
            )?;
            tracks.push(track);
        }
        let added = insert_into(&tx, to, &tracks, at)?;
        if !copy {
            for entry in &picked {
                tx.execute("DELETE FROM playlist_tracks WHERE id = ?1", [entry])?;
            }
            let remaining: Vec<i64> = source
                .into_iter()
                .filter(|entry| !picked.contains(entry))
                .collect();
            write_entry_order(&tx, &remaining)?;
        }
        tx.commit()?;
        Ok(added)
    }

    /// Every track a node holds: a playlist's entries, a smart playlist's
    /// matches, and everything inside a folder. Each track once, first seen
    /// first.
    pub fn node_track_ids(&self, id: i64) -> Result<Vec<i64>> {
        let row = node_row(&self.conn, id)?;
        let mut ids = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut push = |track: i64| {
            if seen.insert(track) {
                ids.push(track);
            }
        };
        match row.kind {
            NodeKind::Playlist => {
                for track in playlist_track_ids(&self.conn, id)? {
                    push(track);
                }
            }
            NodeKind::Smart => {
                for hit in self.browse(&self.smart_query(id)?)? {
                    push(hit.id);
                }
            }
            NodeKind::Folder => {
                for inside in descendants(&self.conn, id)? {
                    if inside == id {
                        continue;
                    }
                    match node_row(&self.conn, inside)?.kind {
                        NodeKind::Playlist => {
                            for track in playlist_track_ids(&self.conn, inside)? {
                                push(track);
                            }
                        }
                        NodeKind::Smart => {
                            for hit in self.browse(&self.smart_query(inside)?)? {
                                push(hit.id);
                            }
                        }
                        NodeKind::Folder => {}
                    }
                }
            }
        }
        Ok(ids)
    }

    fn smart_query(&self, id: i64) -> Result<Query> {
        let text: Option<String> = self
            .conn
            .query_row("SELECT query FROM playlists WHERE id = ?1", [id], |row| row.get(0))
            .optional()?
            .ok_or(Error::UnknownPlaylist(id))?;
        Ok(text.as_deref().map(Query::from_text).unwrap_or_default())
    }

    /// Which plain playlists hold this track, by id.
    pub fn playlists_with(&self, track_id: i64) -> Result<Vec<i64>> {
        let mut statement = self.conn.prepare(
            "SELECT DISTINCT playlist_id FROM playlist_tracks WHERE track_id = ?1 ORDER BY playlist_id",
        )?;
        let ids = statement
            .query_map([track_id], |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(ids)
    }
}

impl Query {
    /// The saved form of a smart playlist's search: `name=value` pairs joined
    /// by `&`, with `%`, `&`, `=`, and `+` escaped.
    pub fn to_text(&self) -> String {
        let mut pairs = Vec::new();
        if let Some(text) = self.text.as_deref().filter(|text| !text.is_empty()) {
            pairs.push(format!("text={}", escape(text)));
        }
        if let Some(key) = self.musical_key.as_deref().filter(|key| !key.is_empty()) {
            pairs.push(format!("key={}", escape(key)));
        }
        if let Some(min) = self.min_bpm {
            pairs.push(format!("minBpm={min}"));
        }
        if let Some(max) = self.max_bpm {
            pairs.push(format!("maxBpm={max}"));
        }
        if let Some(genre) = self.genre.as_deref().filter(|genre| !genre.is_empty()) {
            pairs.push(format!("genre={}", escape(genre)));
        }
        if let Some(played) = self.played {
            pairs.push(format!("played={played}"));
        }
        pairs.join("&")
    }

    /// Reads [`Query::to_text`]. A pair it does not know is ignored.
    pub fn from_text(text: &str) -> Self {
        let mut query = Query::default();
        for pair in text.split('&').filter(|pair| !pair.is_empty()) {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            let value = unescape(value);
            match name {
                "text" => query.text = Some(value),
                "key" => query.musical_key = Some(value),
                "minBpm" => query.min_bpm = value.parse().ok(),
                "maxBpm" => query.max_bpm = value.parse().ok(),
                "genre" => query.genre = Some(value),
                "played" => query.played = value.parse().ok(),
                _ => {}
            }
        }
        query
    }
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '%' => out.push_str("%25"),
            '&' => out.push_str("%26"),
            '=' => out.push_str("%3D"),
            '+' => out.push_str("%2B"),
            other => out.push(other),
        }
    }
    out
}

fn unescape(text: &str) -> String {
    text.replace("%2B", "+")
        .replace("%3D", "=")
        .replace("%26", "&")
        .replace("%25", "%")
}

fn seconds(hit: &BrowseHit) -> Option<f64> {
    let rate = hit.sample_rate.filter(|rate| *rate > 0)?;
    Some(hit.duration_frames? as f64 / f64::from(rate))
}

/// Parents first, then each parent's children in order, recursively. A node
/// whose parent is gone sits at the top.
fn depth_first(flat: Vec<Node>) -> Vec<Node> {
    let ids: std::collections::HashSet<i64> = flat.iter().map(|node| node.id).collect();
    let mut out = Vec::with_capacity(flat.len());
    fn walk(parent: Option<i64>, flat: &[Node], ids: &std::collections::HashSet<i64>, out: &mut Vec<Node>) {
        for node in flat.iter().filter(|node| match (node.parent_id, parent) {
            (Some(own), Some(parent)) => own == parent,
            (Some(own), None) => !ids.contains(&own),
            (None, None) => true,
            (None, Some(_)) => false,
        }) {
            out.push(node.clone());
            walk(Some(node.id), flat, ids, out);
        }
    }
    walk(None, &flat, &ids, &mut out);
    out
}

fn node_row(conn: &rusqlite::Connection, id: i64) -> Result<NodeRow> {
    conn.query_row(
        "SELECT kind, parent_id, locked, name FROM playlists WHERE id = ?1",
        [id],
        |row| {
            let kind: String = row.get(0)?;
            Ok(NodeRow {
                kind: NodeKind::parse(&kind).unwrap_or(NodeKind::Playlist),
                parent_id: row.get(1)?,
                locked: row.get(2)?,
                name: row.get(3)?,
            })
        },
    )
    .optional()?
    .ok_or(Error::UnknownPlaylist(id))
}

fn require_folder(conn: &rusqlite::Connection, id: i64) -> Result<()> {
    match node_row(conn, id)?.kind {
        NodeKind::Folder => Ok(()),
        _ => Err(Error::NotAFolder(id)),
    }
}

fn require_playlist(conn: &rusqlite::Connection, id: i64) -> Result<()> {
    match node_row(conn, id)?.kind {
        NodeKind::Playlist => Ok(()),
        _ => Err(Error::NotAPlaylist(id)),
    }
}

/// A plain playlist that is not locked, so its entries can change.
fn require_open_playlist(conn: &rusqlite::Connection, id: i64) -> Result<()> {
    let row = node_row(conn, id)?;
    if row.kind != NodeKind::Playlist {
        return Err(Error::NotAPlaylist(id));
    }
    if row.locked {
        return Err(Error::Locked(id));
    }
    Ok(())
}

fn duplicate_name(err: rusqlite::Error) -> Error {
    match err {
        rusqlite::Error::SqliteFailure(error, _)
            if error.code == rusqlite::ErrorCode::ConstraintViolation =>
        {
            Error::DuplicatePlaylist
        }
        other => other.into(),
    }
}

fn sibling_ids(conn: &rusqlite::Connection, parent: Option<i64>) -> Result<Vec<i64>> {
    let mut statement = conn.prepare(
        "SELECT id FROM playlists WHERE parent_id IS ?1 ORDER BY position, id",
    )?;
    let ids = statement
        .query_map([parent], |row| row.get(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(ids)
}

fn write_sibling_order(tx: &Transaction<'_>, ids: &[i64]) -> Result<()> {
    for (position, id) in ids.iter().enumerate() {
        tx.execute(
            "UPDATE playlists SET position = ?2 WHERE id = ?1",
            params![id, position as i64],
        )?;
    }
    Ok(())
}

/// `id` and every node inside it.
fn descendants(conn: &rusqlite::Connection, id: i64) -> Result<Vec<i64>> {
    let mut statement = conn.prepare(
        "WITH RECURSIVE inside(id) AS (
             SELECT ?1
             UNION ALL
             SELECT playlists.id FROM playlists JOIN inside ON playlists.parent_id = inside.id
         )
         SELECT id FROM inside",
    )?;
    let ids = statement
        .query_map([id], |row| row.get(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(ids)
}

fn entry_order(conn: &rusqlite::Connection, playlist_id: i64) -> Result<Vec<i64>> {
    let mut statement = conn.prepare(
        "SELECT id FROM playlist_tracks WHERE playlist_id = ?1 ORDER BY position, id",
    )?;
    let ids = statement
        .query_map([playlist_id], |row| row.get(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(ids)
}

fn playlist_track_ids(conn: &rusqlite::Connection, playlist_id: i64) -> Result<Vec<i64>> {
    let mut statement = conn.prepare(
        "SELECT track_id FROM playlist_tracks WHERE playlist_id = ?1 ORDER BY position, id",
    )?;
    let ids = statement
        .query_map([playlist_id], |row| row.get(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(ids)
}

fn write_entry_order(tx: &Transaction<'_>, ids: &[i64]) -> Result<()> {
    for (position, id) in ids.iter().enumerate() {
        tx.execute(
            "UPDATE playlist_tracks SET position = ?2 WHERE id = ?1",
            params![id, position as i64],
        )?;
    }
    Ok(())
}

fn insert_into(
    tx: &Transaction<'_>,
    playlist_id: i64,
    track_ids: &[i64],
    at: Option<usize>,
) -> Result<Vec<i64>> {
    let mut order = entry_order(tx, playlist_id)?;
    let at = at.unwrap_or(order.len()).min(order.len());
    let mut added = Vec::with_capacity(track_ids.len());
    for track in track_ids {
        let id: i64 = tx.query_row(
            "INSERT INTO playlist_tracks (playlist_id, position, track_id)
             VALUES (?1, -1, ?2) RETURNING id",
            params![playlist_id, track],
            |row| row.get(0),
        )?;
        added.push(id);
    }
    for (offset, id) in added.iter().enumerate() {
        order.insert(at + offset, *id);
    }
    write_entry_order(tx, &order)?;
    Ok(added)
}

/// A name under `parent` that no sibling has, from `wanted`, `wanted 2`, …
fn free_name(conn: &rusqlite::Connection, parent: Option<i64>, wanted: &str) -> Result<String> {
    let taken = |name: &str| -> Result<bool> {
        Ok(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM playlists
                           WHERE parent_id IS ?1 AND name = ?2 COLLATE NOCASE)",
            params![parent, name],
            |row| row.get(0),
        )?)
    };
    if !taken(wanted)? {
        return Ok(wanted.to_string());
    }
    let mut n = 2;
    loop {
        let name = format!("{wanted} {n}");
        if !taken(&name)? {
            return Ok(name);
        }
        n += 1;
    }
}

fn copy_node(tx: &Transaction<'_>, id: i64, parent: Option<i64>, name: &str) -> Result<i64> {
    let position = sibling_ids(tx, parent)?.len() as i64;
    let copy: i64 = tx.query_row(
        "INSERT INTO playlists (parent_id, kind, name, position, notes, colour, locked, query)
         SELECT ?2, kind, ?3, ?4, notes, colour, 0, query FROM playlists WHERE id = ?1
         RETURNING id",
        params![id, parent, name, position],
        |row| row.get(0),
    )?;
    tx.execute(
        "INSERT INTO playlist_tracks (playlist_id, position, track_id)
         SELECT ?2, position, track_id FROM playlist_tracks WHERE playlist_id = ?1
         ORDER BY position, id",
        params![id, copy],
    )?;
    for child in sibling_ids(tx, Some(id))? {
        let child_name: String =
            tx.query_row("SELECT name FROM playlists WHERE id = ?1", [child], |row| row.get(0))?;
        copy_node(tx, child, Some(copy), &child_name)?;
    }
    Ok(copy)
}
