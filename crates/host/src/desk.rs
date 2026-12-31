//! What the screen asks of the decks, and what of it the catalogue keeps.
//!
//! A message arrives on the live socket, becomes a command for the callback,
//! and, when it edits a track, is written to the catalogue once the edits
//! pause. A cue set on the controller is seen on the deck, and written the same
//! way. The callback never waits for either. A track that leaves a deck is
//! written back first, so its cues are not lost.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dj_library::{Grid, Library};
use serde::{Deserialize, Serialize};
use dj_protocol::{AutoplayAsk, Command, Control};

use crate::booth::Stage;
use crate::output::Directed;
use crate::snapshot::DeckCues;

/// A held key edits twenty times a second. The catalogue is written once the
/// edits have been quiet for this long.
const QUIET: Duration = Duration::from_millis(300);

/// The slowest and fastest grid a hand can set.
const BPM: std::ops::RangeInclusive<f64> = 20.0..=400.0;

/// The shortest and longest loop the screen can ask for.
const LOOP_BEATS: std::ops::RangeInclusive<f64> = 0.0625..=64.0;

/// The playlist a track was loaded from. A track can be in many, so the screen
/// says which one it was. The host only hands it back on the feed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LoadedFrom {
    pub(crate) playlist_id: i64,
    /// The place in it. A smart playlist has none.
    pub(crate) entry_id: Option<i64>,
}

/// The file on a deck, for the write-back.
pub(crate) struct OnDeck {
    pub(crate) track: i64,
    pub(crate) from: Option<LoadedFrom>,
    pub(crate) path: PathBuf,
    /// The main cue auto cue placed. A main cue still on that frame is not
    /// written back, so a later change of level still applies to the track.
    pub(crate) auto_cue: Option<f64>,
}

impl OnDeck {
    pub(crate) fn drop_auto_cue(&self, cues: &mut DeckCues) {
        if cues.main.is_some() && cues.main == self.auto_cue {
            cues.main = None;
        }
    }
}

/// An edit the catalogue does not have yet.
enum Waiting {
    Grid(i64, Option<Grid>),
    /// The cues of the track on this deck, read when they are written.
    Cues(i64, usize),
}

pub(crate) struct Desk {
    stage: Arc<Stage>,
    library: Arc<Mutex<Library>>,
    producer: Arc<Mutex<rtrb::Producer<Directed>>>,
    pub(crate) loaded: Mutex<[Option<OnDeck>; 2]>,
    waiting: Mutex<(Option<Instant>, Vec<Waiting>)>,
    /// The cues each deck held at the last look, without its loop.
    seen: Mutex<[Option<(i64, DeckCues)>; 2]>,
    /// Flexible grids that a hand edit replaced since the host started.
    tempos: Mutex<HashMap<i64, Grid>>,
    /// What the screen asked of autoplay, until its thread takes it.
    asks: Mutex<Vec<AutoplayAsk>>,
}

impl Desk {
    pub(crate) fn new(
        stage: Arc<Stage>,
        library: Arc<Mutex<Library>>,
        producer: Arc<Mutex<rtrb::Producer<Directed>>>,
    ) -> Self {
        Self {
            stage,
            library,
            producer,
            loaded: Mutex::new([None, None]),
            waiting: Mutex::new((None, Vec::new())),
            seen: Mutex::new([None, None]),
            tempos: Mutex::default(),
            asks: Mutex::new(Vec::new()),
        }
    }

    /// What the screen asked of autoplay since the last time.
    pub(crate) fn take_asks(&self) -> Vec<AutoplayAsk> {
        self.asks
            .lock()
            .map(|mut asks| std::mem::take(&mut *asks))
            .unwrap_or_default()
    }

    /// Where the track on each deck was loaded from.
    pub(crate) fn sources(&self) -> [Option<LoadedFrom>; 2] {
        let Ok(loaded) = self.loaded.lock() else {
            return [None, None];
        };
        [0, 1].map(|deck| {
            let on_deck = loaded[deck].as_ref()?;
            // For a moment a new track is on the deck and not in this list yet.
            (self.stage.track(deck) == on_deck.track).then_some(on_deck.from)?
        })
    }

    /// One text frame from the screen. Anything that is not a message, or
    /// that edits a track the deck no longer holds, is dropped.
    pub(crate) fn hear(&self, text: &str) {
        let message = match serde_json::from_str::<Control>(text) {
            Ok(message) => message,
            Err(err) => {
                eprintln!("screen: {err}");
                return;
            }
        };
        match message {
            Control::Quantize { snap } => self.send(0, Command::SetQuantize(snap)),
            Control::TempoRange { range } => {
                if (0.01..=1.0).contains(&range) {
                    self.stage.panel().set_tempo_range(range);
                }
            }
            Control::Crossfader { on } => self.send(0, Command::SetCrossfaderOn(on)),
            Control::AutoGain { on } => self.send(0, Command::SetAutoGainOn(on)),
            Control::Autoplay { ask } => {
                if let Ok(mut asks) = self.asks.lock() {
                    asks.push(ask);
                }
            }
            Control::LoadLock { on } => self.stage.set_load_lock(on),
            Control::Play { deck, track_id, on } => {
                let command = if on { Command::Play } else { Command::Pause };
                self.send_held(deck, track_id, command);
            }
            Control::ReturnToCue { deck, track_id } => {
                self.send_held(deck, track_id, Command::ReturnToCue);
            }
            Control::JumpCue {
                deck,
                track_id,
                mark,
            } => self.send_held(deck, track_id, Command::JumpCue(mark)),
            Control::BeatLoop {
                deck,
                track_id,
                beats,
            } => match beats {
                Some(beats) if LOOP_BEATS.contains(&beats) => {
                    self.send_held(deck, track_id, Command::BeatLoop(beats));
                }
                Some(_) => {}
                None => self.send_held(deck, track_id, Command::ClearLoop),
            },
            Control::Seek {
                deck,
                track_id,
                frame,
                chosen,
            } => {
                let silent = self.holds(deck, track_id)
                    && (self.stage.fader_down(deck) || (chosen && !self.stage.playing(deck)));
                if frame.is_finite() && silent {
                    self.send(deck, Command::SeekFrames(frame));
                }
            }
            Control::KeyLock { deck, on } => self.send(deck, Command::SetKeyLock(on)),
            Control::Master { deck } => {
                // A deck past the last one would clear the master.
                if deck < 2 {
                    self.send(deck, Command::SetMaster);
                }
            }
            Control::Glide { deck, tempo, beats } => {
                if (0.0..=2.0).contains(&tempo) {
                    self.send(deck, Command::GlideTempo { to: tempo, beats });
                }
            }
            Control::StopGlide { deck } => self.send(deck, Command::StopGlide),
            Control::Grid {
                deck,
                track_id,
                grid,
            } => {
                let usable = grid.is_none_or(|grid| BPM.contains(&grid.bpm));
                if !usable || !self.holds(deck, track_id) {
                    return;
                }
                self.keep_tempos(track_id);
                self.send(deck, Command::SetGrid(grid));
                let grid = grid.map(|grid| Grid::Fixed {
                    bpm: grid.bpm,
                    origin_frame: grid.origin,
                });
                self.later(Waiting::Grid(track_id, grid));
            }
            Control::FollowTempos { deck, track_id } => {
                let kept = self
                    .tempos
                    .lock()
                    .ok()
                    .and_then(|tempos| tempos.get(&track_id).cloned());
                if let (true, Some(grid)) = (self.holds(deck, track_id), kept) {
                    self.send(deck, Command::FollowTempos);
                    self.later(Waiting::Grid(track_id, Some(grid)));
                }
            }
            Control::Mark {
                deck,
                track_id,
                mark,
                frame,
                end_frame,
                auto,
            } => {
                if self.holds(deck, track_id) {
                    let command = Command::PlaceCue {
                        slot: mark,
                        start: frame,
                        end: end_frame,
                        auto,
                    };
                    self.send(deck, command);
                    self.later(Waiting::Cues(track_id, deck as usize));
                }
            }
            Control::ClearMark {
                deck,
                track_id,
                mark,
            } => {
                if self.holds(deck, track_id) {
                    self.send(deck, Command::ClearCue(mark));
                    self.later(Waiting::Cues(track_id, deck as usize));
                }
            }
        }
    }

    /// Notice a cue that changed on a deck, whoever changed it, so it is
    /// written once the edits pause. The loop is left out: while a deck plays
    /// it is not final.
    pub(crate) fn watch(&self) {
        let Ok(mut seen) = self.seen.lock() else {
            return;
        };
        for (deck, seen) in seen.iter_mut().enumerate() {
            let now = self.stage.held(deck).map(|(track, mut cues)| {
                cues.loop_region = None;
                (track, cues)
            });
            let before = std::mem::replace(seen, now);
            if let (Some((was, old)), Some((track, new))) = (before, now) {
                if was == track && old != new {
                    self.later(Waiting::Cues(track, deck));
                }
            }
        }
    }

    /// Write what is waiting, when the edits have paused or `now` is set.
    pub(crate) fn store(&self, now: bool) {
        let edits = {
            let Ok(mut waiting) = self.waiting.lock() else {
                return;
            };
            let due = waiting.0.is_some_and(|at| now || at.elapsed() >= QUIET);
            if !due {
                return;
            }
            waiting.0 = None;
            std::mem::take(&mut waiting.1)
        };
        for edit in edits {
            match edit {
                Waiting::Grid(track, grid) => self.store_grid(track, grid),
                Waiting::Cues(track, deck) if self.stage.track(deck) == track => {
                    self.write(deck, false);
                }
                // The load that replaced the track already wrote it.
                Waiting::Cues(..) => {}
            }
        }
        crate::pane::catalogue_changed();
    }

    /// Write back the cues and the loop of the track on `deck`, because
    /// another is about to take its place.
    pub(crate) fn keep(&self, deck: usize) {
        self.write(deck, true);
    }

    fn write(&self, deck: usize, with_loop: bool) {
        let Some((track, mut cues)) = self.stage.held(deck) else {
            return;
        };
        {
            let Ok(loaded) = self.loaded.lock() else {
                return;
            };
            let Some(on_deck) = loaded.get(deck).and_then(Option::as_ref) else {
                return;
            };
            // Between two loads the deck can hold a track this list does not.
            if track != on_deck.track {
                return;
            }
            on_deck.drop_auto_cue(&mut cues);
        }
        let Ok(mut library) = self.library.lock() else {
            return;
        };
        let kept = if with_loop {
            crate::library::keep(&mut library, track, &cues)
        } else {
            crate::library::keep_cues(&mut library, track, &cues)
        };
        if !kept {
            eprintln!("the cues of track {track} were not stored");
        }
    }

    fn store_grid(&self, track: i64, grid: Option<Grid>) {
        let Ok(mut library) = self.library.lock() else {
            return;
        };
        let stored = match grid {
            Some(grid) => library.set_grid(track, &grid),
            None => library.clear_grid(track),
        };
        if let Err(err) = stored {
            eprintln!("grid: {err}");
        }
    }

    /// An edit puts one tempo in the place of every beat marker. Remember
    /// them, so Undo can bring them back.
    fn keep_tempos(&self, track: i64) {
        let stored = match self.library.lock() {
            Ok(library) => library.grid(track),
            Err(_) => return,
        };
        if let (Ok(Some(grid @ Grid::Flexible { .. })), Ok(mut tempos)) = (stored, self.tempos.lock()) {
            tempos.insert(track, grid);
        }
    }

    fn holds(&self, deck: u8, track: i64) -> bool {
        self.stage.track(deck as usize) == track
    }

    /// Dropped when the deck has moved on to another track.
    fn send_held(&self, deck: u8, track: i64, command: Command) {
        if self.holds(deck, track) {
            self.send(deck, command);
        }
    }

    pub(crate) fn send(&self, deck: u8, command: Command) {
        if let Ok(mut producer) = self.producer.lock() {
            let _ = producer.push(Directed { deck, command });
        }
    }

    /// Only the last edit of one thing has to be written.
    fn later(&self, edit: Waiting) {
        let Ok(mut waiting) = self.waiting.lock() else {
            return;
        };
        waiting.0 = Some(Instant::now());
        waiting.1.retain(|older| match (older, &edit) {
            (Waiting::Grid(older, _), Waiting::Grid(newer, _)) => older != newer,
            (Waiting::Cues(_, older), Waiting::Cues(_, newer)) => older != newer,
            _ => true,
        });
        waiting.1.push(edit);
    }
}

#[cfg(test)]
mod tests {
    use dj_protocol::{CueSlot, Division, Quantize};

    use super::*;

    #[test]
    fn every_division_survives_the_trip_to_the_screen() {
        for division in Division::ALL {
            let quantize = Quantize {
                division,
                beat_jump: false,
                ..Default::default()
            };
            let text = serde_json::to_string(&quantize).unwrap();
            assert!(text.contains(r#""beatJump":false"#), "{text}");
            assert_eq!(serde_json::from_str::<Quantize>(&text).unwrap(), quantize);
        }
        let bar = serde_json::to_value(Division::Bar).unwrap();
        assert_eq!(bar, 4.0, "a width in beats");
        assert_eq!(serde_json::from_str::<Division>("3").unwrap(), Division::Off);
    }

    #[test]
    fn a_message_is_read_and_a_misspelt_one_is_refused() {
        let read = |text: &str| serde_json::from_str::<Control>(text);
        assert_eq!(
            read(r#"{"do":"clearMark","deck":1,"trackId":7,"mark":{"kind":"main"}}"#).unwrap(),
            Control::ClearMark {
                deck: 1,
                track_id: 7,
                mark: CueSlot::Main
            }
        );
        assert_eq!(
            read(r#"{"do":"jumpCue","deck":0,"trackId":7,"mark":{"kind":"hot","slot":3}}"#).unwrap(),
            Control::JumpCue {
                deck: 0,
                track_id: 7,
                mark: CueSlot::Hot(3)
            }
        );
        assert!(read(r#"{"do":"stopGlide","deck":1}"#).is_ok());
        assert!(read(r#"{"do":"stopGlide","dek":1}"#).is_err());
        assert!(read(r#"{"do":"play","deck":1}"#).is_err());
        assert!(read(r#"{"do":"play","deck":1,"trackId":7,"on":true}"#).is_ok());
        assert!(read(r#"{"do":"beatLoop","deck":1,"trackId":7,"beats":null}"#).is_ok());
        assert!(read(r#"{"do":"seek","deck":1,"trackId":7,"frame":3.5}"#).is_ok());
    }
}
