//! Track data typed on the screen.
//!
//! An edit is stored in the catalogue only. The file is not rewritten. Each
//! field the edit writes is remembered on the track, so a later scan that
//! reads the file's tags, or an analysis that measures the key, leaves that
//! field as the DJ typed it. Rating and colour never come from the file.

use rusqlite::params;

use crate::{Library, Result};

/// `None` leaves a field alone. `Some(None)` clears a field that can be empty.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TrackEdit {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub genre: Option<String>,
    pub year: Option<Option<i64>>,
    pub label: Option<String>,
    pub comment: Option<String>,
    pub musical_key: Option<Option<String>>,
    pub rating: Option<u8>,
    pub colour: Option<Option<String>>,
}

impl Library {
    /// Write the same edit to every track in `track_ids`, in one transaction.
    pub fn edit_tracks(&mut self, track_ids: &[i64], edit: &TrackEdit) -> Result<()> {
        for id in track_ids {
            self.require_track(*id)?;
        }
        let tx = self.conn.transaction()?;
        for id in track_ids {
            let text = |column: &str, value: &Option<String>| -> Result<()> {
                if let Some(value) = value {
                    tx.execute(
                        &format!("UPDATE tracks SET {column} = ?2 WHERE id = ?1"),
                        params![id, value.trim()],
                    )?;
                    mark(&tx, *id, column)?;
                }
                Ok(())
            };
            text("title", &edit.title)?;
            text("artist", &edit.artist)?;
            text("album", &edit.album)?;
            text("genre", &edit.genre)?;
            text("label", &edit.label)?;
            text("comment", &edit.comment)?;
            if let Some(year) = edit.year {
                tx.execute("UPDATE tracks SET year = ?2 WHERE id = ?1", params![id, year])?;
                mark(&tx, *id, "year")?;
            }
            if let Some(key) = &edit.musical_key {
                let key = key.as_deref().map(str::trim).filter(|key| !key.is_empty());
                tx.execute(
                    "UPDATE tracks SET musical_key = ?2 WHERE id = ?1",
                    params![id, key],
                )?;
                // A cleared key goes back to the analyser.
                if key.is_some() {
                    mark(&tx, *id, "key")?;
                } else {
                    unmark(&tx, *id, "key")?;
                }
            }
            if let Some(rating) = edit.rating {
                tx.execute(
                    "UPDATE tracks SET rating = ?2 WHERE id = ?1",
                    params![id, i64::from(rating.min(5))],
                )?;
            }
            if let Some(colour) = &edit.colour {
                tx.execute("UPDATE tracks SET colour = ?2 WHERE id = ?1", params![id, colour])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// The fields the screen has written on this track.
    /// The colour the DJ gave the track, as `#rrggbb`.
    pub fn colour(&self, track_id: i64) -> Result<Option<String>> {
        self.require_track(track_id)?;
        let colour = self.conn.query_row(
            "SELECT colour FROM tracks WHERE id = ?1",
            [track_id],
            |row| row.get(0),
        )?;
        Ok(colour)
    }

    pub fn edited_fields(&self, track_id: i64) -> Result<Vec<String>> {
        self.require_track(track_id)?;
        let text: String =
            self.conn
                .query_row("SELECT edited FROM tracks WHERE id = ?1", [track_id], |row| {
                    row.get(0)
                })?;
        Ok(text
            .split(',')
            .filter(|field| !field.is_empty())
            .map(str::to_string)
            .collect())
    }
}

/// `edited` is `,title,genre,` so a field is found with `instr(edited, ',title,')`.
fn mark(tx: &rusqlite::Transaction<'_>, id: i64, field: &str) -> Result<()> {
    tx.execute(
        "UPDATE tracks
         SET edited = CASE
             WHEN instr(edited, ',' || ?2 || ',') > 0 THEN edited
             WHEN edited = '' THEN ',' || ?2 || ','
             ELSE edited || ?2 || ','
         END
         WHERE id = ?1",
        params![id, field],
    )?;
    Ok(())
}

fn unmark(tx: &rusqlite::Transaction<'_>, id: i64, field: &str) -> Result<()> {
    tx.execute(
        "UPDATE tracks
         SET edited = CASE WHEN replace(edited, ',' || ?2 || ',', ',') = ','
                           THEN '' ELSE replace(edited, ',' || ?2 || ',', ',') END
         WHERE id = ?1",
        params![id, field],
    )?;
    Ok(())
}
