//! The OneLibrary: the same tracks and playlists for the newest players, which
//! do not read the Device Library any more.
//!
//! It is an encrypted SQLite database next to `export.pdb`. The grid, the cues,
//! and the waveforms are not in it: both libraries point at the same analysis
//! files. It is made from the Device Library, so the two say the same.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::{params, Connection, OptionalExtension};
use sha2::{Digest, Sha512};

use crate::cipher::{Cipher, PAGE, RESERVED};
use crate::write::{failed, today};
use crate::{Error, Node, Origin, ONE_LIBRARY};

const SCHEMA: &str = include_str!("one_library.sql");

/// A track of the Device Library, with the fields only its rows have.
pub(crate) struct Row {
    pub(crate) track: rekordcrate::Track,
    pub(crate) analysis: String,
    pub(crate) origin: Origin,
}

pub(crate) struct OneLibrary {
    cipher: Cipher,
    /// The database that was on the stick, in the clear.
    plain: Option<Vec<u8>>,
}

/// What goes on the stick.
pub(crate) struct Sealed {
    /// The library as it was, in one file.
    pub(crate) before: Option<Vec<u8>>,
    pub(crate) after: Vec<u8>,
}

pub(crate) fn log(root: &Path) -> PathBuf {
    root.join(format!("{ONE_LIBRARY}-wal"))
}

impl OneLibrary {
    /// Read the one on the stick, or start one.
    pub(crate) fn open(root: &Path) -> Result<Self, Error> {
        let path = root.join(ONE_LIBRARY);
        if !path.is_file() {
            let salt = Sha512::digest(format!("{} {:?}", today(), std::time::SystemTime::now()));
            let mut start = [0; 16];
            start.copy_from_slice(&salt[..16]);
            return Ok(Self { cipher: Cipher::new(start), plain: None });
        }
        let file = fs::read(&path).map_err(failed)?;
        let log = match fs::read(log(root)) {
            Ok(log) => log,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(err) => return Err(failed(err)),
        };
        let (cipher, plain) = Cipher::open(&file, &log)
            .ok_or_else(|| Error::Unreadable("its OneLibrary is damaged".into()))?;
        Ok(Self { cipher, plain: Some(plain) })
    }

    /// Bring it up to date. A new one gets everything `nodes` has. One that was
    /// there gets the playlist called `id`, and what else is in it stays.
    pub(crate) fn update(
        &self,
        stage: &Path,
        rows: &HashMap<u32, Row>,
        nodes: &[Node],
        id: u32,
    ) -> Result<Sealed, Error> {
        let work = stage.join("one-library.db");
        let new = self.plain.is_none();
        let start = self.plain.clone().map_or_else(|| blank(&work), Ok)?;
        fs::write(&work, journal(start, 1)).map_err(failed)?;
        let mut db = Connection::open(&work).map_err(failed)?;
        edit(&mut db, new, rows, nodes, id).map_err(failed)?;
        let sound: String = db
            .query_row("PRAGMA integrity_check", [], |row| row.get(0))
            .map_err(failed)?;
        if sound != "ok" {
            return Err(failed(format!("the new OneLibrary is not sound: {sound}")));
        }
        db.close().map_err(|(_, err)| failed(err))?;
        // rekordbox leaves it set to a write-ahead log.
        let after = journal(fs::read(&work).map_err(failed)?, 2);
        Ok(Sealed {
            before: self.plain.as_ref().map(|plain| self.cipher.seal(plain)),
            after: self.cipher.seal(&after),
        })
    }
}

/// The two bytes that say how changes are kept: 1 in the file, 2 in a log.
fn journal(mut database: Vec<u8>, kind: u8) -> Vec<u8> {
    if let Some(bytes) = database.get_mut(18..20) {
        bytes.fill(kind);
    }
    database
}

/// An empty database that leaves the end of every page to the encryption.
/// SQLite can only be asked for that through its C interface, and there is one
/// page to change.
fn blank(work: &Path) -> Result<Vec<u8>, Error> {
    let db = Connection::open(work).map_err(failed)?;
    db.execute_batch(&format!(
        "PRAGMA page_size = {PAGE}; CREATE TABLE t(x); DROP TABLE t; VACUUM;"
    ))
    .map_err(failed)?;
    db.close().map_err(|(_, err)| failed(err))?;
    let mut page = fs::read(work).map_err(failed)?;
    if page.len() != PAGE {
        return Err(failed("an empty database has more than one page"));
    }
    page[20] = RESERVED as u8;
    // Where the contents of the first page start: at its end, as it has none.
    page[105..107].copy_from_slice(&((PAGE - RESERVED) as u16).to_be_bytes());
    fs::remove_file(work).map_err(failed)?;
    Ok(page)
}

fn edit(
    db: &mut Connection,
    new: bool,
    rows: &HashMap<u32, Row>,
    nodes: &[Node],
    id: u32,
) -> rusqlite::Result<()> {
    let edit = db.transaction()?;
    if new {
        edit.execute_batch(SCHEMA)?;
        edit.execute("INSERT INTO property VALUES ('', '1000', 0, ?1, 0, 0)", [today()])?;
    }
    let mut placed: HashMap<u32, i64> = HashMap::new();
    let mut wanted: Vec<u32> = if new {
        rows.keys().copied().collect()
    } else {
        let list = nodes.iter().find(|node| node.id == id);
        list.map(|list| list.tracks.clone()).unwrap_or_default()
    };
    wanted.sort_unstable();
    wanted.dedup();
    for track in wanted {
        if let Some(row) = rows.get(&track) {
            placed.insert(track, content(&edit, row)?);
        }
    }
    let mut lists: HashMap<u32, i64> = HashMap::new();
    for node in nodes.iter().filter(|node| new || node.id == id) {
        let parent = node.parent.and_then(|parent| lists.get(&parent)).copied().unwrap_or(0);
        let there: Option<i64> = if new {
            None
        } else {
            edit.query_row(
                "SELECT playlist_id FROM playlist WHERE attribute = 0 AND trim(name) = trim(?1)
                 ORDER BY playlist_id_parent <> 0, sequenceNo LIMIT 1",
                [&node.name],
                |row| row.get(0),
            )
            .optional()?
        };
        let list = match there {
            Some(list) => list,
            None => {
                edit.execute(
                    "INSERT INTO playlist
                     SELECT (SELECT ifnull(max(playlist_id), 0) + 1 FROM playlist),
                            (SELECT ifnull(max(sequenceNo), -1) + 1 FROM playlist
                             WHERE playlist_id_parent = ?3),
                            ?1, NULL, ?2, ?3",
                    params![node.name, node.folder, parent],
                )?;
                edit.last_insert_rowid()
            }
        };
        lists.insert(node.id, list);
        edit.execute("DELETE FROM playlist_content WHERE playlist_id = ?1", [list])?;
        let mut add = edit.prepare_cached("INSERT INTO playlist_content VALUES (?1, ?2, ?3)")?;
        for (index, track) in node.tracks.iter().enumerate() {
            if let Some(track) = placed.get(track) {
                add.execute(params![list, track, index as i64 + 1])?;
            }
        }
    }
    edit.execute(
        "UPDATE property SET numberOfContents = (SELECT count(*) FROM content)",
        [],
    )?;
    edit.commit()
}

/// The row of a track, by the path of its audio. The tempo of one that is
/// there follows its grid.
fn content(db: &Connection, row: &Row) -> rusqlite::Result<i64> {
    let track = &row.track;
    let tempo = (track.tempo * 100.0).round() as i64;
    let there: Option<i64> = db
        .query_row(
            "SELECT content_id FROM content WHERE path = ?1",
            [&track.file_path],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(id) = there {
        db.execute("UPDATE content SET bpmx100 = ?2 WHERE content_id = ?1", [id, tempo])?;
        // An export from before tracks had an origin.
        db.execute(
            "UPDATE content SET masterDbId = ?2, masterContentId = ?3
             WHERE content_id = ?1 AND ifnull(masterContentId, 0) = 0",
            params![id, row.origin.collection, row.origin.number],
        )?;
        return Ok(id);
    }
    let named = |table: &str, name: &str| -> rusqlite::Result<Option<i64>> {
        if name.is_empty() {
            return Ok(None);
        }
        let column = if table == "image" { "path" } else { "name" };
        let there = db
            .query_row(
                &format!("SELECT {table}_id FROM {table} WHERE {column} = ?1"),
                [name],
                |row| row.get(0),
            )
            .optional()?;
        if there.is_some() {
            return Ok(there);
        }
        db.execute(&format!("INSERT INTO {table} ({column}) VALUES (?1)"), [name])?;
        Ok(Some(db.last_insert_rowid()))
    };
    let artist = named("artist", &track.artist)?;
    let album = if track.album.is_empty() {
        None
    } else {
        let there: Option<i64> = db
            .query_row(
                "SELECT album_id FROM album WHERE name = ?1
                 AND (artist_id IS NULL OR artist_id IS ?2) ORDER BY artist_id IS NULL LIMIT 1",
                params![track.album, artist],
                |row| row.get(0),
            )
            .optional()?;
        match there {
            Some(there) => Some(there),
            None => {
                db.execute(
                    "INSERT INTO album (name, artist_id, isComplation) VALUES (?1, ?2, 0)",
                    params![track.album, artist],
                )?;
                Some(db.last_insert_rowid())
            }
        }
    };
    let kind = match track.file_type {
        rekordcrate::util::FileType::Unknown => 0,
        rekordcrate::util::FileType::Mp3 => 1,
        rekordcrate::util::FileType::M4a => 4,
        rekordcrate::util::FileType::Flac => 5,
        rekordcrate::util::FileType::Wav => 11,
        rekordcrate::util::FileType::Aiff => 12,
        rekordcrate::util::FileType::Other(kind) => kind,
    };
    let lyricist = named("artist", &track.lyricist)?.unwrap_or(0);
    db.execute(
        "INSERT INTO content (
            title, subtitle, bpmx100, length, trackNo, discNo,
            artist_id_artist, artist_id_remixer, artist_id_originalArtist,
            artist_id_composer, artist_id_lyricist,
            album_id, genre_id, label_id, key_id, color_id, image_id,
            djComment, rating, releaseYear, releaseDate, dateCreated, dateAdded,
            path, fileName, fileSize, fileType, bitrate, bitDepth, samplingRate,
            isrc, djPlayCount, isHotCueAutoLoadOn, isKuvoDeliverStatusOn,
            kuvoDeliveryComment, masterDbId, masterContentId, analysisDataFilePath,
            analysedBits, contentLink, hasModified)
         VALUES (
            ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17,
            ?18, ?19, ?20, ?21, ?22, ?22, ?23, ?24, ?25, ?26, ?27, ?28, ?29, ?30, ?31,
            ?32, 1, '', ?33, ?34, ?35, 41, 788224, 0)",
        params![
            track.title,
            track.mix_name,
            tempo,
            track.duration_secs,
            track.track_number,
            track.disc_number,
            artist,
            named("artist", &track.remixer)?,
            named("artist", &track.orig_artist)?,
            named("artist", &track.composer)?,
            lyricist,
            album,
            named("genre", &track.genre)?,
            named("label", &track.label)?,
            named("key", &track.key)?,
            colour(&track.color),
            named("image", &track.artwork_path)?,
            // The Device Library fills short rows up with spaces.
            track.comment.trim_end(),
            track.rating.to_byte(),
            track.year,
            track.release_date,
            track.date_added,
            track.file_path,
            track.filename,
            track.file_size,
            kind,
            track.bitrate,
            track.sample_depth,
            track.sample_rate,
            track.isrc,
            track.play_count,
            track.autoload_hotcues,
            row.origin.collection,
            row.origin.number,
            row.analysis,
        ],
    )?;
    Ok(db.last_insert_rowid())
}

/// The row of the colour in the table both libraries have.
fn colour(index: &rekordcrate::util::ColorIndex) -> i64 {
    use rekordcrate::util::ColorIndex::{
        Aqua, Blue, Green, None, Orange, Pink, Purple, Red, Yellow,
    };
    match index {
        None => 0,
        Pink => 1,
        Red => 2,
        Orange => 3,
        Yellow => 4,
        Green => 5,
        Aqua => 6,
        Blue => 7,
        Purple => 8,
    }
}
