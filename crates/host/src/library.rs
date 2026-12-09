//! Open the catalogue, scan a music folder, and print what is in it.
//! The default database is `dj-library.sqlite` in the working directory.
//!
//! Analysis stays here. The library stores the grid, and the analyser only
//! estimates it.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering};

use dj_analyser::{encode_waveform, estimate_grid, measure_waveform, WAVEFORM_MAGIC};
use dj_engine::{decode, BeatGrid, CueSlot, Deck};
use dj_library::{Cue, CueKind, Grid, Library, Query};

use crate::HostError;

pub fn scan(db: &Path, folder: &Path) -> Result<dj_library::Scan, HostError> {
    let mut library = Library::open(db).map_err(library_error)?;
    let root = library.add_root(folder).map_err(library_error)?;
    let report = library.scan(root).map_err(library_error)?;
    println!(
        "added {}, updated {}, unchanged {}, skipped {}",
        report.added, report.updated, report.unchanged, report.skipped
    );
    Ok(report)
}

pub fn list(db: &Path) -> Result<(), HostError> {
    let library = Library::open(db).map_err(library_error)?;
    let tracks = library.search(&Query::default()).map_err(library_error)?;
    for track in tracks {
        let name = if track.artist.is_empty() {
            track.title
        } else {
            format!("{} — {}", track.artist, track.title)
        };
        let bpm = library
            .grid(track.id)
            .map_err(library_error)?
            .and_then(|grid| match grid {
                Grid::Fixed { bpm, .. } => Some(bpm),
                Grid::Flexible { bpm, .. } => bpm,
            });
        let tempo = match bpm {
            Some(bpm) => format!("{bpm:.1}  "),
            None => String::new(),
        };
        let placements = library.placements(track.id).map_err(library_error)?;
        if placements.is_empty() {
            println!("{tempo}{name}");
            continue;
        }
        for placement in placements {
            println!("{tempo}{name}  {}", placement.relative_path);
        }
    }
    Ok(())
}

/// Decode every track that has no grid yet and store the fixed tempo.
/// A file that is too short or has no onsets is left without a grid.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Analysis {
    pub grids: u64,
    pub waves: u64,
    pub unchanged: u64,
    pub unmeasured: u64,
    pub missing: u64,
}

pub fn analyse(db: &Path) -> Result<Analysis, HostError> {
    let mut library = Library::open(db).map_err(library_error)?;
    let ids = library.track_ids().map_err(library_error)?;
    let mut report = Analysis::default();
    for id in ids {
        let has_grid = library.grid(id).map_err(library_error)?.is_some();
        let current_wave = library
            .waveform_starts_with(id, WAVEFORM_MAGIC)
            .map_err(library_error)?;
        if has_grid && current_wave {
            report.unchanged += 1;
            continue;
        }
        if has_grid {
            match refresh_waveform(&mut library, id)? {
                Refresh::Stored => report.waves += 1,
                Refresh::Missing => report.missing += 1,
                Refresh::Unmeasured => report.unmeasured += 1,
            }
            continue;
        }
        let placements = library.placements(id).map_err(library_error)?;
        let Some(place) = placements.into_iter().find(|place| place.path.is_file()) else {
            report.missing += 1;
            continue;
        };
        print!("{}  ", place.relative_path);
        let _ = io::stdout().flush();
        let bytes =
            std::fs::read(&place.path).map_err(|err| HostError::Io(place.path.clone(), err))?;
        let audio = match decode(&bytes) {
            Ok(audio) => audio,
            Err(err) => {
                println!("{err}");
                report.unmeasured += 1;
                continue;
            }
        };
        library
            .set_waveform(
                id,
                &encode_waveform(&measure_waveform(&audio.frames, audio.sample_rate)),
            )
            .map_err(library_error)?;
        let mono = downmix(&audio.frames);
        match estimate_grid(&mono, audio.sample_rate) {
            Some(grid) => {
                library
                    .set_grid(
                        id,
                        &Grid::Fixed {
                            bpm: grid.bpm,
                            origin_frame: grid.origin_frame,
                        },
                    )
                    .map_err(library_error)?;
                println!("{:.1}", grid.bpm);
                report.grids += 1;
            }
            None => {
                println!("no tempo");
                report.unmeasured += 1;
            }
        }
    }
    println!(
        "grids {}, waves {}, unchanged {}, unmeasured {}, missing {}",
        report.grids, report.waves, report.unchanged, report.unmeasured, report.missing
    );
    Ok(report)
}

enum Refresh {
    Stored,
    Missing,
    Unmeasured,
}

fn refresh_waveform(library: &mut dj_library::Library, id: i64) -> Result<Refresh, HostError> {
    let placements = library.placements(id).map_err(library_error)?;
    let Some(place) = placements.into_iter().find(|place| place.path.is_file()) else {
        return Ok(Refresh::Missing);
    };
    print!("{}  ", place.relative_path);
    let _ = io::stdout().flush();
    let bytes = std::fs::read(&place.path).map_err(|err| HostError::Io(place.path.clone(), err))?;
    let audio = match decode(&bytes) {
        Ok(audio) => audio,
        Err(err) => {
            println!("{err}");
            return Ok(Refresh::Unmeasured);
        }
    };
    library
        .set_waveform(
            id,
            &encode_waveform(&measure_waveform(&audio.frames, audio.sample_rate)),
        )
        .map_err(library_error)?;
    println!("wave");
    Ok(Refresh::Stored)
}

fn downmix(frames: &[[f32; 2]]) -> Vec<f32> {
    frames
        .iter()
        .map(|frame| (frame[0] + frame[1]) * 0.5)
        .collect()
}

/// Copy a catalogue grid and its cues onto a deck. A missing database, a
/// file that is not in the catalogue, or a busy database leaves the deck as it
/// was. Saved loops stay in the catalogue: enabling one would trap playback.
pub fn recall(deck: &mut Deck, db: &Path, file: &Path) -> bool {
    if !db.is_file() {
        return false;
    }
    let Ok(library) = Library::open(db) else {
        return false;
    };
    let Ok(Some(id)) = library.track_for_file(file) else {
        return false;
    };
    if let Ok(Some(grid)) = library.grid(id) {
        if let Some(grid) = engine_grid(&grid) {
            deck.set_grid(Some(grid));
        }
    }
    let Ok(cues) = library.cues(id) else {
        return true;
    };
    for cue in cues {
        match cue.kind {
            CueKind::Main => deck.restore_cue(CueSlot::Main, cue.position_frame),
            CueKind::Hot(slot) => deck.restore_cue(CueSlot::Hot(slot), cue.position_frame),
            CueKind::Memory => {}
        }
    }
    true
}

pub(crate) fn engine_grid(grid: &Grid) -> Option<BeatGrid> {
    match grid {
        Grid::Fixed { bpm, origin_frame } => Some(BeatGrid {
            bpm: *bpm,
            origin: *origin_frame,
        }),
        Grid::Flexible { bpm, beats } => bpm
            .zip(beats.first().copied())
            .map(|(bpm, origin)| BeatGrid { bpm, origin }),
    }
}

/// Main cue plus the eight hot cues, as the deck holds them.
///
/// The sound-card thread publishes this. The host thread writes it after the
/// stream has stopped. Memory cues are not on the deck.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DeckCues {
    pub main: Option<f64>,
    pub hot: [Option<f64>; 8],
}

impl DeckCues {
    pub fn from_deck(deck: &Deck) -> Self {
        let mut hot = [None; 8];
        for slot in 0..8u8 {
            hot[slot as usize] = kept_cue(deck.cue(CueSlot::Hot(slot)));
        }
        Self {
            main: kept_cue(deck.cue(CueSlot::Main)),
            hot,
        }
    }
}

/// Cue positions copied out of the audio callback with atomics.
///
/// `load` stays empty until `publish` has run once, so a stream that never
/// called back cannot wipe the catalogue.
pub struct CueMirror {
    bits: [AtomicU64; 9],
    present: AtomicU16,
    published: AtomicBool,
}

impl CueMirror {
    pub fn new() -> Self {
        Self {
            bits: std::array::from_fn(|_| AtomicU64::new(0)),
            present: AtomicU16::new(0),
            published: AtomicBool::new(false),
        }
    }

    /// Copy the deck's cues. No allocation. Call this at the end of the buffer.
    pub fn publish(&self, deck: &Deck) {
        let cues = DeckCues::from_deck(deck);
        let mut present = 0u16;
        if let Some(position) = cues.main {
            self.bits[0].store(position.to_bits(), Ordering::Relaxed);
            present |= 1;
        }
        for (index, position) in cues.hot.into_iter().enumerate() {
            if let Some(position) = position {
                self.bits[index + 1].store(position.to_bits(), Ordering::Relaxed);
                present |= 1 << (index + 1);
            }
        }
        self.present.store(present, Ordering::Relaxed);
        self.published.store(true, Ordering::Release);
    }

    pub fn load(&self) -> Option<DeckCues> {
        if !self.published.load(Ordering::Acquire) {
            return None;
        }
        let present = self.present.load(Ordering::Relaxed);
        let main =
            ((present & 1) != 0).then(|| f64::from_bits(self.bits[0].load(Ordering::Relaxed)));
        let mut hot = [None; 8];
        for (index, slot) in hot.iter_mut().enumerate() {
            if present & (1 << (index + 1)) != 0 {
                *slot = Some(f64::from_bits(self.bits[index + 1].load(Ordering::Relaxed)));
            }
        }
        Some(DeckCues { main, hot })
    }
}

/// Write the deck's main and hot cues back. A missing database, a file that
/// is not in the catalogue, or a busy database leaves the catalogue as it was.
/// Memory cues stay. The grid stays too: the deck does not hold a flexible grid.
pub fn remember(cues: &DeckCues, db: &Path, file: &Path) -> bool {
    if !db.is_file() {
        return false;
    }
    let Ok(mut library) = Library::open(db) else {
        return false;
    };
    let Ok(Some(id)) = library.track_for_file(file) else {
        return false;
    };
    let Ok(stored) = library.cues(id) else {
        return false;
    };
    if sync_slot(&mut library, id, &stored, CueKind::Main, cues.main).is_err() {
        return false;
    }
    for slot in 0..8u8 {
        if sync_slot(
            &mut library,
            id,
            &stored,
            CueKind::Hot(slot),
            cues.hot[slot as usize],
        )
        .is_err()
        {
            return false;
        }
    }
    true
}

fn kept_cue(position: Option<f64>) -> Option<f64> {
    position.filter(|position| position.is_finite() && *position >= 0.0)
}

fn sync_slot(
    library: &mut Library,
    track_id: i64,
    stored: &[Cue],
    kind: CueKind,
    position: Option<f64>,
) -> Result<(), dj_library::Error> {
    let existing: Vec<&Cue> = stored.iter().filter(|cue| cue.kind == kind).collect();
    if let Some(position) = position {
        if existing.len() == 1 && existing[0].position_frame.to_bits() == position.to_bits() {
            return Ok(());
        }
        library.set_cue(track_id, kind, position)?;
    } else {
        for cue in existing {
            library.clear_cue(track_id, cue.id)?;
        }
    }
    Ok(())
}

pub fn database_path(flag: Option<PathBuf>) -> PathBuf {
    flag.unwrap_or_else(|| PathBuf::from("dj-library.sqlite"))
}

fn library_error(err: dj_library::Error) -> HostError {
    HostError::Library(err.to_string())
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use dj_engine::{Audio, Command, CueSlot};
    use dj_library::{CueKind, Grid, Library, TrackDraft};

    use super::*;

    #[test]
    fn a_click_track_keeps_its_tempo_in_the_catalogue() {
        static N: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "dj-analyse-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("clicks.wav"), click_wav(8, 120.0)).unwrap();
        let db = dir.join("library.sqlite");
        let id = {
            let mut library = Library::open(&db).unwrap();
            let root = library.add_root(&dir).unwrap();
            library
                .import(
                    root,
                    "clicks.wav",
                    TrackDraft {
                        title: "Clicks",
                        artist: "",
                        album: "",
                        duration_frames: None,
                        sample_rate: Some(48_000),
                    },
                )
                .unwrap()
        };
        let report = analyse(&db).unwrap();
        assert_eq!(report.grids, 1);
        let library = Library::open(&db).unwrap();
        let Grid::Fixed { bpm, origin_frame } = library.grid(id).unwrap().unwrap() else {
            panic!("expected a fixed grid");
        };
        assert!((bpm - 120.0).abs() < 0.5, "bpm {bpm}");
        assert!(origin_frame.abs() < 500.0, "origin {origin_frame}");
        let waveform = library.track(id).unwrap().unwrap().waveform;
        let picture = dj_analyser::decode_waveform(&waveform).expect("waveform");
        assert!(picture.peak.len() > 100, "slices {}", picture.peak.len());
        assert!(picture.peak[0] > 200, "click peak {}", picture.peak[0]);
        assert!(
            picture.body.iter().filter(|level| **level < 20).count() > picture.body.len() / 2,
            "silence between clicks should stay low"
        );
        drop(library);
        {
            let mut library = Library::open(&db).unwrap();
            library.set_waveform(id, &[9; 400]).unwrap();
        }
        let replaced = analyse(&db).unwrap();
        assert_eq!(replaced.waves, 1);
        assert_eq!(replaced.grids, 0);
        let library = Library::open(&db).unwrap();
        let Grid::Fixed { bpm, .. } = library.grid(id).unwrap().unwrap() else {
            panic!("expected a fixed grid");
        };
        assert!((bpm - 120.0).abs() < 0.5, "bpm {bpm}");
        assert!(
            dj_analyser::decode_waveform(&library.track(id).unwrap().unwrap().waveform).is_some()
        );
        let again = analyse(&db).unwrap();
        assert_eq!(again.unchanged, 1);
        assert_eq!(again.grids, 0);
        assert_eq!(again.waves, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recall_puts_the_catalogue_on_the_deck() {
        static N: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "dj-recall-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("one.wav");
        std::fs::write(&file, click_wav(1, 120.0)).unwrap();
        let db = dir.join("library.sqlite");
        let id = {
            let mut library = Library::open(&db).unwrap();
            let root = library.add_root(&dir).unwrap();
            library
                .import(
                    root,
                    "one.wav",
                    TrackDraft {
                        title: "One",
                        artist: "Ada",
                        album: "",
                        duration_frames: None,
                        sample_rate: Some(48_000),
                    },
                )
                .unwrap()
        };
        {
            let mut library = Library::open(&db).unwrap();
            library
                .set_grid(
                    id,
                    &Grid::Fixed {
                        bpm: 140.0,
                        origin_frame: 10.0,
                    },
                )
                .unwrap();
            library.set_cue(id, CueKind::Main, 12.25).unwrap();
            library.set_cue(id, CueKind::Hot(1), 80.0).unwrap();
        }
        let mut deck = Deck::new();
        deck.load(Audio {
            sample_rate: 48_000,
            frames: vec![[0.0, 0.0]; 200],
        });
        assert!(recall(&mut deck, &db, &file));
        let grid = deck.grid().unwrap();
        assert!((grid.bpm - 140.0).abs() < 1e-9);
        assert!((grid.origin - 10.0).abs() < 1e-9);
        assert_eq!(deck.cue(CueSlot::Main), Some(12.25));
        assert_eq!(deck.cue(CueSlot::Hot(1)), Some(80.0));
        assert_eq!(deck.position_frames(), 0.0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_cue_edit_is_written_back_and_a_memory_cue_stays() {
        static N: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "dj-remember-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("one.wav");
        std::fs::write(&file, click_wav(1, 120.0)).unwrap();
        let db = dir.join("library.sqlite");
        let (id, memory) = {
            let mut library = Library::open(&db).unwrap();
            let root = library.add_root(&dir).unwrap();
            let id = library
                .import(
                    root,
                    "one.wav",
                    TrackDraft {
                        title: "One",
                        artist: "Ada",
                        album: "",
                        duration_frames: None,
                        sample_rate: Some(48_000),
                    },
                )
                .unwrap();
            library.set_cue(id, CueKind::Main, 12.25).unwrap();
            library.set_cue(id, CueKind::Hot(1), 80.0).unwrap();
            let memory = library.set_cue(id, CueKind::Memory, 30.0).unwrap();
            (id, memory)
        };
        let mut deck = Deck::new();
        deck.load(Audio {
            sample_rate: 48_000,
            frames: vec![[0.0, 0.0]; 200],
        });
        assert!(recall(&mut deck, &db, &file));
        deck.restore_cue(CueSlot::Main, 50.0);
        deck.apply(Command::ClearCue(CueSlot::Hot(1)));
        deck.restore_cue(CueSlot::Hot(2), 70.0);
        let mirror = CueMirror::new();
        assert!(mirror.load().is_none());
        mirror.publish(&deck);
        let cues = mirror.load().unwrap();
        assert_eq!(cues.main, Some(50.0));
        assert_eq!(cues.hot[1], None);
        assert_eq!(cues.hot[2], Some(70.0));
        assert!(remember(&cues, &db, &file));
        assert!(remember(&cues, &db, &file));
        let library = Library::open(&db).unwrap();
        let stored = library.cues(id).unwrap();
        assert_eq!(
            stored
                .iter()
                .find(|cue| cue.kind == CueKind::Main)
                .map(|cue| cue.position_frame),
            Some(50.0)
        );
        assert!(stored.iter().all(|cue| cue.kind != CueKind::Hot(1)));
        assert_eq!(
            stored
                .iter()
                .find(|cue| cue.kind == CueKind::Hot(2))
                .map(|cue| cue.position_frame),
            Some(70.0)
        );
        assert!(stored
            .iter()
            .any(|cue| cue.id == memory && cue.position_frame == 30.0));
        let outside = dir.join("..").join("not-in-the-library.wav");
        std::fs::write(&outside, b"x").unwrap();
        assert!(!remember(&cues, &db, &outside));
        let missing = dir.join("missing.sqlite");
        assert!(!remember(&cues, &missing, &file));
        assert!(!missing.exists());
        let _ = std::fs::remove_file(&outside);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn click_wav(seconds: u32, bpm: f64) -> Vec<u8> {
        let rate = 48_000u32;
        let frames = (rate * seconds) as usize;
        let period = (rate as f64 * 60.0 / bpm).round() as usize;
        let mut samples = vec![0i16; frames];
        let mut frame = 0;
        while frame < frames {
            samples[frame] = i16::MAX;
            frame += period;
        }
        let mut data = Vec::with_capacity(samples.len() * 2);
        for sample in samples {
            data.extend(sample.to_le_bytes());
        }
        let mut fmt = Vec::new();
        fmt.extend(1u16.to_le_bytes());
        fmt.extend(1u16.to_le_bytes());
        fmt.extend(rate.to_le_bytes());
        fmt.extend((rate * 2).to_le_bytes());
        fmt.extend(2u16.to_le_bytes());
        fmt.extend(16u16.to_le_bytes());
        let mut body = Vec::new();
        push_chunk(&mut body, b"fmt ", &fmt);
        push_chunk(&mut body, b"data", &data);
        let mut file = Vec::new();
        file.extend(b"RIFF");
        file.extend((body.len() as u32).to_le_bytes());
        file.extend(b"WAVE");
        file.extend(body);
        file
    }

    fn push_chunk(out: &mut Vec<u8>, id: &[u8; 4], payload: &[u8]) {
        out.extend(id);
        out.extend((payload.len() as u32).to_le_bytes());
        out.extend(payload);
        if payload.len() % 2 == 1 {
            out.push(0);
        }
    }
}
