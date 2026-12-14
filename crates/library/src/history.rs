//! What was played, and when.
//!
//! A session is one run of the host. A play is a track that was heard on the
//! main output long enough to count, inside a session. Recording a play also
//! sets the track's played flag, which every playlist shows.
//!
//! The flag and the history are separate on purpose. Resetting the flag for a
//! new set keeps the history, and removing a play from the history (a track
//! that was only checked through the speakers) leaves the flag to the DJ.

use rusqlite::params;

use crate::{
    query_genre, query_key, query_pattern, read_hit_at, BrowseHit, Error, Library, Query, Result,
    HIT, MATCH,
};

/// A session with at least one play, for the tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionSummary {
    pub id: i64,
    pub started_ms: i64,
    pub ended_ms: Option<i64>,
    pub plays: i64,
}

/// One row of the history.
#[derive(Debug, Clone, PartialEq)]
pub struct PlayHit {
    pub play_id: i64,
    pub session_id: i64,
    pub played_ms: i64,
    pub deck: Option<u8>,
    pub hit: BrowseHit,
}

impl Library {
    pub fn start_session(&mut self, started_ms: i64) -> Result<i64> {
        Ok(self.conn.query_row(
            "INSERT INTO sessions (started_ms) VALUES (?1) RETURNING id",
            [started_ms],
            |row| row.get(0),
        )?)
    }

    pub fn end_session(&mut self, id: i64, ended_ms: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE sessions SET ended_ms = ?2 WHERE id = ?1",
            params![id, ended_ms],
        )?;
        Ok(())
    }

    /// Log a play in `session` and mark the track played. A session that was
    /// deleted from the history is refused, so the caller can start another.
    pub fn record_play(
        &mut self,
        session: i64,
        track_id: i64,
        deck: Option<u8>,
        played_ms: i64,
    ) -> Result<i64> {
        self.require_track(track_id)?;
        let tx = self.conn.transaction()?;
        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM sessions WHERE id = ?1)",
            [session],
            |row| row.get(0),
        )?;
        if !exists {
            return Err(Error::UnknownSession(session));
        }
        let id = tx.query_row(
            "INSERT INTO plays (session_id, track_id, deck, played_ms)
             VALUES (?1, ?2, ?3, ?4) RETURNING id",
            params![session, track_id, deck.map(i64::from), played_ms],
            |row| row.get(0),
        )?;
        tx.execute("UPDATE tracks SET played = 1 WHERE id = ?1", [track_id])?;
        tx.commit()?;
        Ok(id)
    }

    /// Sessions that still hold a play, newest first.
    pub fn sessions(&self) -> Result<Vec<SessionSummary>> {
        let mut statement = self.conn.prepare(
            "SELECT sessions.id, started_ms, ended_ms, COUNT(plays.id)
             FROM sessions
             JOIN plays ON plays.session_id = sessions.id
             GROUP BY sessions.id
             ORDER BY started_ms DESC, sessions.id DESC",
        )?;
        let rows = statement
            .query_map([], |row| {
                Ok(SessionSummary {
                    id: row.get(0)?,
                    started_ms: row.get(1)?,
                    ended_ms: row.get(2)?,
                    plays: row.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// The plays of one session in the order they happened, or every play,
    /// newest first. `query` narrows the rows.
    pub fn plays(&self, session: Option<i64>, query: &Query) -> Result<Vec<PlayHit>> {
        let pattern = query_pattern(query);
        let key = query_key(query);
        let genre = query_genre(query);
        let order = if session.is_some() { "ASC" } else { "DESC" };
        let sql = format!(
            "SELECT plays.id, plays.session_id, plays.played_ms, plays.deck, {HIT}
             FROM plays
             JOIN tracks ON tracks.id = plays.track_id
             LEFT JOIN grids ON grids.track_id = tracks.id
             WHERE (?7 IS NULL OR plays.session_id = ?7)
               AND {MATCH}
             ORDER BY plays.played_ms {order}, plays.id {order}"
        );
        let mut statement = self.conn.prepare(&sql)?;
        let rows = statement
            .query_map(
                params![pattern, key, query.min_bpm, query.max_bpm, genre, query.played, session],
                |row| {
                    let deck: Option<i64> = row.get(3)?;
                    Ok(PlayHit {
                        play_id: row.get(0)?,
                        session_id: row.get(1)?,
                        played_ms: row.get(2)?,
                        deck: deck.and_then(|deck| u8::try_from(deck).ok()),
                        hit: read_hit_at(row, 4)?,
                    })
                },
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Forget these plays. The played flags stay as they are.
    pub fn remove_plays(&mut self, play_ids: &[i64]) -> Result<()> {
        let tx = self.conn.transaction()?;
        for id in play_ids {
            tx.execute("DELETE FROM plays WHERE id = ?1", [id])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Forget a session and its plays.
    pub fn delete_session(&mut self, id: i64) -> Result<()> {
        let removed = self.conn.execute("DELETE FROM sessions WHERE id = ?1", [id])?;
        if removed == 0 {
            return Err(Error::UnknownSession(id));
        }
        Ok(())
    }

    /// Set or clear the played flag. History is not touched.
    pub fn set_played(&mut self, track_ids: &[i64], played: bool) -> Result<()> {
        let tx = self.conn.transaction()?;
        for id in track_ids {
            tx.execute(
                "UPDATE tracks SET played = ?2 WHERE id = ?1",
                params![id, played],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Whether the track carries the played flag.
    pub fn played(&self, track_id: i64) -> Result<bool> {
        self.require_track(track_id)?;
        Ok(self
            .conn
            .query_row("SELECT played FROM tracks WHERE id = ?1", [track_id], |row| {
                row.get(0)
            })?)
    }
}
