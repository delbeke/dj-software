//! One track onto one deck. The LOAD button, the screen, and autoplay all come
//! through here, so a cue is written back and an auto cue is found the same way
//! whoever asked.

use std::fs::File;
#[cfg(test)]
use std::path::Path;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use dj_engine::{Pad, TempoMap};
use dj_library::{CueKind, Error as LibraryError, Library};

use crate::analysis::Batch;
use crate::booth::{Auto, Go, Prepared, Stage};
use crate::desk::{Desk, LoadedFrom, OnDeck};
use crate::handover::LoadTicket;
use crate::library::{engine_grid, engine_tempos, memory_frames, pad_of};
use crate::screen::Reply;

/// How far into a track auto cue looks for the first sound. A quieter intro
/// than that waits at the start.
const AUTO_CUE_SECONDS: u64 = 60;

/// How autoplay loads. A load by hand waits at its main cue instead.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Autoplay {
    pub(crate) go: Go,
    /// Go back to the recorded speed.
    pub(crate) recorded: bool,
}

/// A track that is on its deck.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Landed {
    pub(crate) revision: u64,
    /// How many tracks this deck has been given. Another number later means
    /// another load, also when it is the same track.
    pub(crate) installs: u64,
    /// The first sound, where autoplay starts the track.
    pub(crate) start: f64,
    /// The loudness is known, so its gain is not a guess.
    pub(crate) measured: bool,
}

#[derive(Clone)]
pub(crate) struct Loader {
    pub(crate) library: Arc<Mutex<Library>>,
    pub(crate) stage: Arc<Stage>,
    pub(crate) desk: Arc<Desk>,
    pub(crate) batch: Batch,
    /// Linear level of the first sound, or `None` when auto cue is off.
    pub(crate) auto_cue: Option<f32>,
    /// `deck.cue_snap_ms` in seconds. A first sound this close to a beat is
    /// that beat: the onset and the beat the analyser placed are one hit.
    pub(crate) cue_snap: f64,
    /// The loudness auto gain aims for, in LUFS.
    pub(crate) loudness: f64,
    /// Loads by hand on their way to each deck. Autoplay leaves such a deck alone.
    pub(crate) hands: Arc<[AtomicUsize; 2]>,
}

impl Loader {
    pub(crate) fn by_hand(
        &self,
        deck: usize,
        track: i64,
        from: Option<LoadedFrom>,
    ) -> Result<Landed, Reply> {
        self.hands[deck].fetch_add(1, Ordering::AcqRel);
        let landed = self.put(deck, track, from, None);
        self.hands[deck].fetch_sub(1, Ordering::AcqRel);
        landed
    }

    pub(crate) fn hand_on(&self, deck: usize) -> bool {
        self.hands[deck].load(Ordering::Acquire) > 0
    }

    /// Put `track` on `deck` and wait until it is there. The caller has asked
    /// whether that deck may be replaced.
    pub(crate) fn put(
        &self,
        deck: usize,
        track: i64,
        from: Option<LoadedFrom>,
        auto: Option<Autoplay>,
    ) -> Result<Landed, Reply> {
        // Before the lookup: the same track may be coming back.
        self.write_back(deck, track);
        let looked = lookup(&self.library, track)?;
        // Open before accept, so a missing file does not cancel another load
        // that is still on its way.
        let file = File::open(&looked.path)
            .map_err(|_| Reply::text(404, "Not Found", "the file is missing"))?;
        // Queue the load before the decoder publishes the first chunk. Analysis
        // runs on its own worker. This request does not wait for it.
        if looked.needs_analysis {
            self.batch.prioritize(track);
        }
        let ticket = self
            .stage
            .accept(deck)
            .ok_or_else(|| Reply::text(404, "Not Found", "unknown deck"))?;
        let audio = stream_opened(file, &ticket)?;
        if !ticket.current() {
            return Err(replaced());
        }
        // A stored main cue wins. Without one, the deck waits on the first sound.
        let sound = match self.auto_cue {
            Some(level) if looked.main.is_none() || auto.is_some() => {
                first_sound(&audio, &ticket, level)
            }
            _ => None,
        };
        let auto_cue = sound
            .filter(|_| looked.main.is_none())
            .map(|frame| {
                let tempos = looked.tempos.as_deref();
                onto_beat(frame, looked.grid, tempos, audio.sample_rate, self.cue_snap)
            });
        if !ticket.current() {
            return Err(replaced());
        }
        let start = sound.unwrap_or(0.0);
        let measured = looked.loudness.is_some();
        // Another load of the same track can be on the deck already.
        let before = self.stage.installs(deck);
        self.stage.offer(
            deck,
            &ticket,
            Prepared {
                track_id: track,
                audio: Some(audio),
                grid: looked.grid,
                tempos: looked.tempos,
                gain: crate::gain::auto_gain(looked.loudness, self.loudness),
                measured,
                main: looked.main.or(auto_cue),
                hot: looked.hot,
                memory: looked.memory,
                auto: auto.map(|auto| Auto {
                    start,
                    go: auto.go,
                    recorded: auto.recorded,
                }),
            },
        );
        let started = Instant::now();
        loop {
            if let Some((revision, installs)) = self.stage.landed(deck, track, before) {
                if let Ok(mut loaded) = self.desk.loaded.lock() {
                    loaded[deck] = Some(OnDeck {
                        track,
                        from,
                        path: looked.path,
                        auto_cue,
                    });
                }
                return Ok(Landed {
                    revision,
                    installs,
                    start,
                    measured,
                });
            }
            // Asked after the deck, because a load that was replaced can still
            // have made it onto the deck, and then its cues have to be written
            // back.
            if !ticket.current() {
                return Err(replaced());
            }
            if started.elapsed() > Duration::from_secs(2) {
                return Err(Reply::text(
                    503,
                    "Service Unavailable",
                    "the deck did not take the track",
                ));
            }
            thread::sleep(Duration::from_millis(1));
        }
    }

    /// Write back what is about to be replaced on `deck`, and what the other
    /// deck holds when it is the track being loaded.
    fn write_back(&self, deck: usize, track: i64) {
        self.desk.store(true);
        let other = 1 - deck;
        if self.stage.track(other) == track {
            self.desk.keep(other);
        }
        self.desk.keep(deck);
    }
}

/// The first frame at `level` in the first [`AUTO_CUE_SECONDS`] of `audio`.
///
/// The worker is still decoding, so this reads what is published and waits
/// a millisecond for more. A silent opening is a few chunks, read far faster
/// than it plays. A newer load, the end of the file, the end of the window,
/// or two seconds of waiting give up and leave the deck at the start.
pub(crate) fn first_sound(audio: &dj_engine::Audio, ticket: &LoadTicket, level: f32) -> Option<f64> {
    let limit = AUTO_CUE_SECONDS * u64::from(audio.sample_rate);
    let started = Instant::now();
    let mut from = 0;
    loop {
        let (found, reached) = audio.first_above(level, from, limit);
        if let Some(frame) = found {
            return Some(frame as f64);
        }
        from = reached;
        let length = audio.duration_frames();
        let read_all = length > 0.0 && from as f64 >= length;
        if from >= limit || read_all || !ticket.current() {
            return None;
        }
        if started.elapsed() > Duration::from_secs(2) {
            return None;
        }
        thread::sleep(Duration::from_millis(1));
    }
}

/// The grid beat nearest `frame`, when it is within `snap` seconds and not
/// before the start of the file. Otherwise `frame` itself. A track that is
/// not analysed yet has no grid and keeps its first sound.
pub(crate) fn onto_beat(
    frame: f64,
    grid: Option<dj_engine::BeatGrid>,
    tempos: Option<&TempoMap>,
    sample_rate: u32,
    snap: f64,
) -> f64 {
    let reach = snap * f64::from(sample_rate);
    match tempos {
        Some(tempos) => tempos.beat_within(frame, reach),
        None => grid.and_then(|grid| grid.beat_within(frame, sample_rate, reach)),
    }
    .unwrap_or(frame)
}

pub(crate) struct LookedUp {
    path: PathBuf,
    grid: Option<dj_engine::BeatGrid>,
    tempos: Option<Box<TempoMap>>,
    /// LUFS and sample peak, once the track is analysed.
    loudness: Option<(f64, f64)>,
    main: Option<f64>,
    hot: [Option<Pad>; 8],
    memory: [Option<f64>; dj_engine::MEMORY_CUES],
    needs_analysis: bool,
}

pub(crate) fn lookup(library: &Mutex<Library>, track_id: i64) -> Result<LookedUp, Reply> {
    let library = library
        .lock()
        .map_err(|_| Reply::text(500, "Internal Server Error", "catalogue lock"))?;
    let path = match library.existing_path(track_id) {
        Ok(Some(path)) => path,
        Ok(None) => {
            return Err(Reply::text(
                404,
                "Not Found",
                "the file is not in the library",
            ))
        }
        Err(LibraryError::UnknownTrack(_)) => {
            return Err(Reply::text(404, "Not Found", "unknown track"))
        }
        Err(err) => return Err(Reply::text(500, "Internal Server Error", &err.to_string())),
    };
    let grid = library
        .grid(track_id)
        .map_err(|err| Reply::text(500, "Internal Server Error", &err.to_string()))?;
    let loudness = library
        .loudness(track_id)
        .map_err(|err| Reply::text(500, "Internal Server Error", &err.to_string()))?;
    let cues = library
        .cues(track_id)
        .map_err(|err| Reply::text(500, "Internal Server Error", &err.to_string()))?;
    let mut main = None;
    let mut hot = [None; 8];
    for cue in &cues {
        match cue.kind {
            CueKind::Main => main = Some(cue.position_frame),
            CueKind::Hot(slot) => {
                if let Some(place) = hot.get_mut(slot as usize) {
                    *place = Some(pad_of(cue));
                }
            }
            // Packed below. This arm keeps a new kind from disappearing here.
            CueKind::Memory => {}
        }
    }
    let memory = memory_frames(&cues);
    let needs_analysis = crate::analysis::needs_work(&library, track_id)
        .map_err(|err| Reply::text(500, "Internal Server Error", &err.to_string()))?;
    Ok(LookedUp {
        path,
        grid: grid.as_ref().and_then(engine_grid),
        tempos: grid.as_ref().and_then(engine_tempos),
        loudness,
        main,
        hot,
        memory,
        needs_analysis,
    })
}

#[cfg(test)]
pub(crate) fn prepare(
    library: &Mutex<Library>,
    track_id: i64,
    ticket: LoadTicket,
) -> Result<(Prepared, PathBuf), Reply> {
    let looked = lookup(library, track_id)?;
    let audio = stream_file(&looked.path, ticket.clone())?;
    if !ticket.current() {
        return Err(replaced());
    }
    let path = looked.path.clone();
    Ok((
        Prepared {
            track_id,
            audio: Some(audio),
            grid: looked.grid,
            tempos: looked.tempos,
            gain: 1.0,
            measured: true,
            main: looked.main,
            hot: looked.hot,
            memory: looked.memory,
            auto: None,
        },
        path,
    ))
}

pub(crate) fn replaced() -> Reply {
    Reply::text(409, "Conflict", "a newer load replaced this one")
}

#[cfg(test)]
pub(crate) fn stream_file(path: &Path, ticket: LoadTicket) -> Result<dj_engine::Audio, Reply> {
    let file =
        File::open(path).map_err(|_| Reply::text(404, "Not Found", "the file is missing"))?;
    stream_opened(file, &ticket)
}

pub(crate) fn stream_opened(file: File, ticket: &LoadTicket) -> Result<dj_engine::Audio, Reply> {
    let asked = ticket.clone();
    match crate::stream(file, move || asked.current()) {
        _ if !ticket.current() => Err(replaced()),
        Ok(audio) => Ok(audio),
        Err(err) => Err(Reply::text(400, "Bad Request", &err.to_string())),
    }
}
