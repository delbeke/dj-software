//! Open the catalogue, scan a music folder, and print what is in it.
//! The default database is `dj-library.sqlite` in the working directory.
//!
//! The grid and the cues are copied here. Measuring a file is the analysis
//! queue: this module does not decode.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU32, AtomicU64, Ordering};

use dj_engine::{BeatGrid, Command, CueSlot, Deck, MEMORY_CUES};
use dj_library::{Cue, CueKind, Grid, Library, Query};

pub use crate::analysis::analyse;

use crate::HostError;

/// Open the catalogue, and say so first when opening it will upgrade an
/// older file. Moving the waveform pictures to their own table rewrites most
/// of the file, so on a large library that step takes minutes and needs free
/// space beside the file.
pub fn open_catalogue(db: &Path) -> Result<Library, HostError> {
    if let Ok(Some(version)) = Library::stored_version(db) {
        if version < dj_library::SCHEMA_VERSION {
            println!(
                "Upgrading the catalogue from version {version} to {}.",
                dj_library::SCHEMA_VERSION
            );
            if version < 8 {
                let size = std::fs::metadata(db).map(|meta| meta.len()).unwrap_or(0);
                println!(
                    "The waveform pictures move to their own table. On a large library this \
                     takes a few minutes and needs about {} MB of free disk space.",
                    size.saturating_mul(2) / 1_000_000
                );
            }
        }
    }
    Library::open(db).map_err(library_error)
}

pub fn scan(db: &Path, folder: &Path) -> Result<dj_library::Scan, HostError> {
    let mut library = open_catalogue(db)?;
    let root = library.add_root(folder).map_err(library_error)?;
    let report = library.scan(root).map_err(library_error)?;
    println!(
        "added {}, updated {}, unchanged {}, removed {}, skipped {}",
        report.added, report.updated, report.unchanged, report.removed, report.skipped
    );
    Ok(report)
}

pub fn list(db: &Path) -> Result<(), HostError> {
    let library = open_catalogue(db)?;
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

/// Copy a catalogue grid and its cues onto a deck. A missing database, a
/// file that is not in the catalogue, or a busy database leaves the deck as it
/// was. Memory cues fill the deck's list in catalogue order. Saved loops stay
/// in the catalogue: enabling one would trap playback.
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
    for slot in 0..MEMORY_CUES as u8 {
        deck.apply(Command::ClearCue(CueSlot::Memory(slot)));
    }
    for cue in &cues {
        match cue.kind {
            CueKind::Main => deck.restore_cue(CueSlot::Main, cue.position_frame),
            CueKind::Hot(slot) => Pad::of(cue).restore(deck, slot),
            // Packed by `memory_frames` below, so a new kind is not silent here.
            CueKind::Memory => {}
        }
    }
    for (slot, frame) in memory_frames(&cues).into_iter().enumerate() {
        if let Some(frame) = frame {
            deck.restore_cue(CueSlot::Memory(slot as u8), frame);
        }
    }
    true
}

/// Memory cues in catalogue order, packed from the start of the deck's list.
/// A frame that is not a real position is skipped. Past [`MEMORY_CUES`], the
/// cue stays out of this list.
pub(crate) fn memory_frames(cues: &[Cue]) -> [Option<f64>; MEMORY_CUES] {
    let mut memory = [None; MEMORY_CUES];
    let mut index = 0;
    for cue in cues {
        if cue.kind != CueKind::Memory || index >= MEMORY_CUES {
            continue;
        }
        if cue.position_frame.is_finite() && cue.position_frame >= 0.0 {
            memory[index] = Some(cue.position_frame);
            index += 1;
        }
    }
    memory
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

/// What one performance pad holds: a cue, or a loop when `end` is set.
/// `frame` is the cue, or the loop's in point.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pad {
    pub frame: f64,
    pub end: Option<f64>,
    /// The loop turns on when the playhead reaches its in point.
    pub auto: bool,
}

impl Pad {
    #[cfg(test)]
    pub fn cue(frame: f64) -> Self {
        Self {
            frame,
            end: None,
            auto: false,
        }
    }

    #[cfg(test)]
    pub fn hot_loop(start: f64, end: f64) -> Self {
        Self {
            frame: start,
            end: Some(end),
            auto: false,
        }
    }

    pub(crate) fn of(cue: &Cue) -> Self {
        Self {
            frame: cue.position_frame,
            end: cue.end_frame,
            auto: cue.auto,
        }
    }

    /// Put this pad on the deck. A loop end that does not run forward is
    /// dropped, and the pad keeps its cue.
    pub fn restore(self, deck: &mut Deck, slot: u8) {
        match kept_loop(self.end.map(|end| (self.frame, end))) {
            Some((start, end)) => {
                deck.restore_hot_loop(slot, start, end);
                deck.set_hot_loop_auto(slot, self.auto);
            }
            None => deck.restore_cue(CueSlot::Hot(slot), self.frame),
        }
    }
}

/// Main cue, the eight hot cues, the memory-cue list, and the latched loop.
///
/// The sound-card thread publishes this. The host thread writes it after the
/// stream has stopped. The loop is the one to keep: a roll publishes the loop
/// that was on before the hold, and a roll that started clear publishes none.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DeckCues {
    pub main: Option<f64>,
    pub hot: [Option<Pad>; 8],
    pub memory: [Option<f64>; MEMORY_CUES],
    /// Inclusive start and exclusive end, in source frames.
    pub loop_region: Option<(f64, f64)>,
}

impl DeckCues {
    pub fn from_deck(deck: &Deck) -> Self {
        let mut hot = [None; 8];
        for slot in 0..8u8 {
            hot[slot as usize] = kept_cue(deck.cue(CueSlot::Hot(slot))).map(|frame| Pad {
                frame,
                end: kept_loop(deck.hot_loop_end(slot).map(|end| (frame, end))).map(|(_, end)| end),
                auto: deck.hot_loop_auto(slot),
            });
        }
        let mut memory = [None; MEMORY_CUES];
        for (index, slot) in memory.iter_mut().enumerate() {
            *slot = kept_cue(deck.cue(CueSlot::Memory(index as u8)));
        }
        Self {
            main: kept_cue(deck.cue(CueSlot::Main)),
            hot,
            memory,
            loop_region: kept_loop(deck.stored_loop()),
        }
    }
}

const _: () = assert!(MEMORY_CUES <= 32);

/// Cues and the latched loop, copied out of the audio callback with atomics.
///
/// `load` stays empty until `publish` has run once, so a stream that never
/// called back cannot wipe the catalogue.
pub struct CueMirror {
    bits: [AtomicU64; 9],
    present: AtomicU16,
    /// The out point of each pad that holds a loop, and a bit per such pad.
    hot_end: [AtomicU64; 8],
    hot_loop: AtomicU16,
    hot_auto: AtomicU16,
    memory: [AtomicU64; MEMORY_CUES],
    memory_present: AtomicU32,
    loop_start: AtomicU64,
    loop_end: AtomicU64,
    loop_on: AtomicBool,
    published: AtomicBool,
}

impl CueMirror {
    pub fn new() -> Self {
        Self {
            bits: std::array::from_fn(|_| AtomicU64::new(0)),
            present: AtomicU16::new(0),
            hot_end: std::array::from_fn(|_| AtomicU64::new(0)),
            hot_loop: AtomicU16::new(0),
            hot_auto: AtomicU16::new(0),
            memory: std::array::from_fn(|_| AtomicU64::new(0)),
            memory_present: AtomicU32::new(0),
            loop_start: AtomicU64::new(0),
            loop_end: AtomicU64::new(0),
            loop_on: AtomicBool::new(false),
            published: AtomicBool::new(false),
        }
    }

    /// Copy the deck's cues and the loop to write back. No allocation.
    /// Call this at the end of the buffer.
    pub fn publish(&self, deck: &Deck) {
        let cues = DeckCues::from_deck(deck);
        let mut present = 0u16;
        if let Some(position) = cues.main {
            self.bits[0].store(position.to_bits(), Ordering::Relaxed);
            present |= 1;
        }
        let mut hot_loop = 0u16;
        let mut hot_auto = 0u16;
        for (index, pad) in cues.hot.into_iter().enumerate() {
            if let Some(pad) = pad {
                self.bits[index + 1].store(pad.frame.to_bits(), Ordering::Relaxed);
                present |= 1 << (index + 1);
                hot_auto |= u16::from(pad.auto) << index;
                if let Some(end) = pad.end {
                    self.hot_end[index].store(end.to_bits(), Ordering::Relaxed);
                    hot_loop |= 1 << index;
                }
            }
        }
        self.hot_loop.store(hot_loop, Ordering::Relaxed);
        self.hot_auto.store(hot_auto, Ordering::Relaxed);
        let mut memory_present = 0u32;
        for (index, position) in cues.memory.into_iter().enumerate() {
            if let Some(position) = position {
                self.memory[index].store(position.to_bits(), Ordering::Relaxed);
                if let Ok(shift) = u32::try_from(index) {
                    if let Some(bit) = 1u32.checked_shl(shift) {
                        memory_present |= bit;
                    }
                }
            }
        }
        self.present.store(present, Ordering::Relaxed);
        self.memory_present.store(memory_present, Ordering::Relaxed);
        if let Some((start, end)) = cues.loop_region {
            self.loop_start.store(start.to_bits(), Ordering::Relaxed);
            self.loop_end.store(end.to_bits(), Ordering::Relaxed);
            self.loop_on.store(true, Ordering::Relaxed);
        } else {
            self.loop_on.store(false, Ordering::Relaxed);
        }
        self.published.store(true, Ordering::Release);
    }

    pub fn load(&self) -> Option<DeckCues> {
        if !self.published.load(Ordering::Acquire) {
            return None;
        }
        let present = self.present.load(Ordering::Relaxed);
        let main =
            ((present & 1) != 0).then(|| f64::from_bits(self.bits[0].load(Ordering::Relaxed)));
        let hot_loop = self.hot_loop.load(Ordering::Relaxed);
        let hot_auto = self.hot_auto.load(Ordering::Relaxed);
        let mut hot = [None; 8];
        for (index, slot) in hot.iter_mut().enumerate() {
            if present & (1 << (index + 1)) != 0 {
                *slot = Some(Pad {
                    frame: f64::from_bits(self.bits[index + 1].load(Ordering::Relaxed)),
                    end: (hot_loop & (1 << index) != 0)
                        .then(|| f64::from_bits(self.hot_end[index].load(Ordering::Relaxed))),
                    auto: hot_auto & (1 << index) != 0,
                });
            }
        }
        let memory_present = self.memory_present.load(Ordering::Relaxed);
        let mut memory = [None; MEMORY_CUES];
        for (index, slot) in memory.iter_mut().enumerate() {
            let Ok(shift) = u32::try_from(index) else {
                continue;
            };
            let Some(bit) = 1u32.checked_shl(shift) else {
                continue;
            };
            if memory_present & bit != 0 {
                *slot = Some(f64::from_bits(self.memory[index].load(Ordering::Relaxed)));
            }
        }
        let loop_region = self.loop_on.load(Ordering::Relaxed).then(|| {
            (
                f64::from_bits(self.loop_start.load(Ordering::Relaxed)),
                f64::from_bits(self.loop_end.load(Ordering::Relaxed)),
            )
        });
        Some(DeckCues {
            main,
            hot,
            memory,
            loop_region,
        })
    }
}

/// Write the deck's main, hot, and memory cues back, and a latched loop that
/// runs forward. A missing database, a file that is not in the catalogue, or
/// a busy database leaves the catalogue as it was. An empty loop, a roll that
/// started clear, or a range that does not run forward leaves saved loops in
/// place. The grid stays too: the deck does not hold a flexible grid.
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
    keep(&mut library, id, cues)
}

/// Write the cues and the latched loop of one track into an open catalogue.
pub(crate) fn keep(library: &mut Library, id: i64, cues: &DeckCues) -> bool {
    keep_cues(library, id, cues) && sync_loop(library, id, cues.loop_region).is_ok()
}

/// Write the cues alone. The loop of a deck that still plays is not final.
pub(crate) fn keep_cues(library: &mut Library, id: i64, cues: &DeckCues) -> bool {
    let Ok(stored) = library.cues(id) else {
        return false;
    };
    if sync_slot(library, id, &stored, CueKind::Main, cues.main).is_err() {
        return false;
    }
    for slot in 0..8u8 {
        if sync_pad(library, id, &stored, slot, cues.hot[slot as usize]).is_err() {
            return false;
        }
    }
    sync_memory(library, id, &stored, &cues.memory).is_ok()
}

/// Write a forward latched loop. No loop, or a range that does not run
/// forward, leaves every saved loop in place. The first saved loop, by id,
/// is the one a deck replaces. A second write of the same pair keeps that id.
fn sync_loop(
    library: &mut Library,
    track_id: i64,
    region: Option<(f64, f64)>,
) -> Result<(), dj_library::Error> {
    let Some((start, end)) = kept_loop(region) else {
        return Ok(());
    };
    let existing = library.loops(track_id)?;
    if let Some(earliest) = existing.first() {
        if earliest.start_frame.to_bits() == start.to_bits()
            && earliest.end_frame.to_bits() == end.to_bits()
        {
            return Ok(());
        }
        library.update_loop(track_id, earliest.id, start, end)
    } else {
        library.save_loop(track_id, start, end).map(|_| ())
    }
}

/// Replace the catalogue's memory cues with the deck's list.
///
/// An unchanged list keeps its row ids. When the deck's list is full and
/// matches the start of a longer catalogue list, the cues that did not fit
/// stay. Any other edit replaces the whole list with the frames the deck holds.
fn sync_memory(
    library: &mut Library,
    track_id: i64,
    stored: &[Cue],
    memory: &[Option<f64>; MEMORY_CUES],
) -> Result<(), dj_library::Error> {
    let deck_positions: Vec<f64> = memory.iter().copied().flatten().collect();
    let existing: Vec<&Cue> = stored
        .iter()
        .filter(|cue| cue.kind == CueKind::Memory)
        .collect();
    let same_prefix = existing.len() >= deck_positions.len()
        && existing
            .iter()
            .zip(&deck_positions)
            .all(|(cue, position)| cue.position_frame.to_bits() == position.to_bits());
    let unchanged = same_prefix && existing.len() == deck_positions.len();
    let overflow_kept =
        same_prefix && deck_positions.len() == MEMORY_CUES && existing.len() > MEMORY_CUES;
    if unchanged || overflow_kept {
        return Ok(());
    }
    for cue in existing {
        library.clear_cue(track_id, cue.id)?;
    }
    for position in deck_positions {
        library.set_cue(track_id, CueKind::Memory, position)?;
    }
    Ok(())
}

fn kept_cue(position: Option<f64>) -> Option<f64> {
    position.filter(|position| position.is_finite() && *position >= 0.0)
}

/// A loop the catalogue can store: both ends finite, and the end after the start.
fn kept_loop(region: Option<(f64, f64)>) -> Option<(f64, f64)> {
    region.filter(|(start, end)| start.is_finite() && end.is_finite() && *start < *end)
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

/// Write one pad: a cue, a loop, or nothing. A pad that already holds the
/// same frames keeps its row.
fn sync_pad(
    library: &mut Library,
    track_id: i64,
    stored: &[Cue],
    slot: u8,
    pad: Option<Pad>,
) -> Result<(), dj_library::Error> {
    let Some(pad) = pad else {
        return sync_slot(library, track_id, stored, CueKind::Hot(slot), None);
    };
    let Some((start, end)) = kept_loop(pad.end.map(|end| (pad.frame, end))) else {
        let existing: Vec<&Cue> = stored
            .iter()
            .filter(|cue| cue.kind == CueKind::Hot(slot))
            .collect();
        if existing.len() == 1
            && existing[0].end_frame.is_none()
            && existing[0].position_frame.to_bits() == pad.frame.to_bits()
        {
            return Ok(());
        }
        library.set_cue(track_id, CueKind::Hot(slot), pad.frame)?;
        return Ok(());
    };
    let same = stored.iter().filter(|cue| cue.kind == CueKind::Hot(slot)).count() == 1
        && stored.iter().any(|cue| {
            cue.kind == CueKind::Hot(slot)
                && cue.auto == pad.auto
                && cue.position_frame.to_bits() == start.to_bits()
                && cue.end_frame.map(f64::to_bits) == Some(end.to_bits())
        });
    if !same {
        library.set_hot_loop(track_id, slot, start, end, pad.auto)?;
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
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;
    use std::sync::atomic::{AtomicU64, Ordering};

    use dj_engine::{Audio, Command, CueSlot};
    use dj_library::{CueKind, Grid, Library, TrackDraft};

    use super::*;

    struct Counting;

    thread_local! {
        static COUNTING: Cell<bool> = const { Cell::new(false) };
        static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
    }

    unsafe impl GlobalAlloc for Counting {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            note_allocation();
            unsafe { System.alloc(layout) }
        }

        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            note_allocation();
            unsafe { System.dealloc(ptr, layout) }
        }

        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            note_allocation();
            unsafe { System.realloc(ptr, layout, new_size) }
        }
    }

    fn note_allocation() {
        // `try_with` because the allocator also runs while thread locals are torn down.
        let _ = COUNTING.try_with(|counting| {
            if counting.get() {
                let _ = ALLOCATIONS.try_with(|count| count.set(count.get() + 1));
            }
        });
    }

    #[global_allocator]
    static GLOBAL: Counting = Counting;

    fn counted(work: impl FnOnce()) -> usize {
        ALLOCATIONS.with(|count| count.set(0));
        COUNTING.with(|counting| counting.set(true));
        work();
        COUNTING.with(|counting| counting.set(false));
        ALLOCATIONS.with(Cell::get)
    }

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
        assert_eq!(replaced.updated, 1);
        assert_eq!(replaced.grids, 0);
        let library = Library::open(&db).unwrap();
        let Grid::Fixed { bpm, .. } = library.grid(id).unwrap().unwrap() else {
            panic!("expected a fixed grid");
        };
        assert!((bpm - 120.0).abs() < 0.5, "bpm {bpm}");
        assert!(
            dj_analyser::decode_waveform(&library.track(id).unwrap().unwrap().waveform).is_some()
        );
        let key = library.musical_key(id).unwrap();
        assert!(key.is_some(), "the pass stores a key");
        drop(library);
        {
            let mut library = Library::open(&db).unwrap();
            library.set_key(id, None).unwrap();
        }
        let keyed = analyse(&db).unwrap();
        assert_eq!(keyed.updated, 1, "a missing key is measured on its own");
        assert_eq!(keyed.grids, 0);
        let library = Library::open(&db).unwrap();
        assert_eq!(library.musical_key(id).unwrap(), key);
        let (lufs, peak) = library.loudness(id).unwrap().expect("loudness and peak");
        assert!((peak - 1.0).abs() < 1e-3, "click peak {peak}");
        assert!(lufs < -10.0 && lufs > -40.0, "clicks read {lufs} LUFS");
        drop(library);
        {
            let mut library = Library::open(&db).unwrap();
            library.set_loudness(id, None, None).unwrap();
        }
        let measured = analyse(&db).unwrap();
        assert_eq!(
            measured.updated, 1,
            "a missing loudness is measured on its own"
        );
        let library = Library::open(&db).unwrap();
        assert_eq!(library.loudness(id).unwrap(), Some((lufs, peak)));
        drop(library);
        {
            // A grid from the first estimator: whole hops, off by a third of a BPM.
            let mut library = Library::open(&db).unwrap();
            let old = Grid::Fixed {
                bpm: 119.66,
                origin_frame: 0.0,
            };
            library.set_analysed_grid(id, &old, 1).unwrap();
        }
        let regrid = analyse(&db).unwrap();
        assert_eq!(regrid.grids, 1, "an old estimator's grid is measured again");
        let library = Library::open(&db).unwrap();
        let Grid::Fixed { bpm, .. } = library.grid(id).unwrap().unwrap() else {
            panic!("expected a fixed grid");
        };
        assert!((bpm - 120.0).abs() < 0.01, "bpm {bpm}");
        drop(library);
        {
            // A grid that did not come from the analyser stays.
            let mut library = Library::open(&db).unwrap();
            let edited = Grid::Fixed {
                bpm: 60.0,
                origin_frame: 0.0,
            };
            library.set_grid(id, &edited).unwrap();
        }
        let kept = analyse(&db).unwrap();
        assert_eq!(kept.unchanged, 1);
        let library = Library::open(&db).unwrap();
        assert!(matches!(
            library.grid(id).unwrap(),
            Some(Grid::Fixed { bpm, .. }) if bpm == 60.0
        ));
        let again = analyse(&db).unwrap();
        assert_eq!(again.unchanged, 1);
        assert_eq!(again.grids, 0);
        assert_eq!(again.updated, 0);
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
            library.set_cue(id, CueKind::Memory, 30.0).unwrap();
            library.set_cue(id, CueKind::Memory, 90.5).unwrap();
            library.save_loop(id, 100.0, 200.0).unwrap();
        }
        let mut deck = Deck::new();
        deck.load(Audio::from_frames(48_000, vec![[0.0, 0.0]; 200]));
        assert!(recall(&mut deck, &db, &file));
        let grid = deck.grid().unwrap();
        assert!((grid.bpm - 140.0).abs() < 1e-9);
        assert!((grid.origin - 10.0).abs() < 1e-9);
        assert_eq!(deck.cue(CueSlot::Main), Some(12.25));
        assert_eq!(deck.cue(CueSlot::Hot(1)), Some(80.0));
        assert_eq!(deck.cue(CueSlot::Memory(0)), Some(30.0));
        assert_eq!(deck.cue(CueSlot::Memory(1)), Some(90.5));
        assert_eq!(deck.cue(CueSlot::Memory(2)), None);
        assert!(deck.loop_region().is_none());
        assert_eq!(deck.position_frames(), 0.0);
        let library = Library::open(&db).unwrap();
        assert_eq!(library.loops(id).unwrap().len(), 1);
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
        deck.load(Audio::from_frames(48_000, vec![[0.0, 0.0]; 200]));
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
        assert_eq!(cues.hot[2], Some(Pad::cue(70.0)));
        assert_eq!(cues.memory[0], Some(30.0));
        assert!(cues.memory[1..].iter().all(|cue| cue.is_none()));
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

    #[test]
    fn a_memory_cue_edit_is_written_back_and_the_saved_loop_stays() {
        static N: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "dj-memory-{}-{}",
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
            library.set_cue(id, CueKind::Memory, 30.0).unwrap();
            library.set_cue(id, CueKind::Memory, 90.0).unwrap();
            library.save_loop(id, 100.0, 200.0).unwrap();
            id
        };
        let mut deck = Deck::new();
        deck.load(Audio::from_frames(48_000, vec![[0.0, 0.0]; 200]));
        assert!(recall(&mut deck, &db, &file));
        assert_eq!(deck.cue(CueSlot::Memory(0)), Some(30.0));
        assert_eq!(deck.cue(CueSlot::Memory(1)), Some(90.0));
        assert!(deck.loop_region().is_none());

        deck.apply(Command::ClearCue(CueSlot::Memory(0)));
        deck.seek_frames(44.0);
        deck.apply(Command::SetCue(CueSlot::Memory(0)));
        assert_eq!(deck.cue(CueSlot::Memory(0)), Some(44.0));
        assert_eq!(deck.cue(CueSlot::Memory(1)), Some(90.0));
        assert!(deck.loop_region().is_none());

        let mirror = CueMirror::new();
        mirror.publish(&deck);
        let cues = mirror.load().unwrap();
        assert_eq!(cues.memory[0], Some(44.0));
        assert_eq!(cues.memory[1], Some(90.0));
        assert!(cues.loop_region.is_none());
        assert!(remember(&cues, &db, &file));
        assert!(remember(&cues, &db, &file));

        let library = Library::open(&db).unwrap();
        let stored: Vec<f64> = library
            .cues(id)
            .unwrap()
            .into_iter()
            .filter(|cue| cue.kind == CueKind::Memory)
            .map(|cue| cue.position_frame)
            .collect();
        assert_eq!(stored, vec![44.0, 90.0]);
        let loops = library.loops(id).unwrap();
        assert_eq!(loops.len(), 1);
        assert_eq!(loops[0].start_frame, 100.0);
        assert_eq!(loops[0].end_frame, 200.0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_latched_loop_is_written_back_and_remembering_again_keeps_the_row() {
        let (dir, db, file, id) = catalogue("loop-write");
        let mut deck = deck_for(&file, &db);
        assert!(deck.loop_region().is_none());
        assert!(deck.set_loop(1_000.0, 4_000.0));
        let mirror = CueMirror::new();
        mirror.publish(&deck);
        let cues = mirror.load().unwrap();
        assert_eq!(cues.loop_region, Some((1_000.0, 4_000.0)));
        assert!(remember(&cues, &db, &file));

        let library = Library::open(&db).unwrap();
        let loops = library.loops(id).unwrap();
        assert_eq!(loops.len(), 1);
        let loop_id = loops[0].id;
        assert_eq!(loops[0].start_frame, 1_000.0);
        assert_eq!(loops[0].end_frame, 4_000.0);
        drop(library);

        assert!(remember(&cues, &db, &file));
        let library = Library::open(&db).unwrap();
        let again = library.loops(id).unwrap();
        assert_eq!(again.len(), 1);
        assert_eq!(again[0].id, loop_id);
        assert_eq!(again[0].start_frame, 1_000.0);
        assert_eq!(again[0].end_frame, 4_000.0);
        drop(library);

        let mut loaded = Deck::new();
        loaded.load(Audio::from_frames(48_000, vec![[0.0, 0.0]; 200]));
        assert!(recall(&mut loaded, &db, &file));
        assert!(loaded.loop_region().is_none());
        let library = Library::open(&db).unwrap();
        let kept = library.loops(id).unwrap();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].id, loop_id);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_earlier_saved_loop_is_the_one_the_deck_replaces() {
        let (dir, db, file, id) = catalogue("loop-update");
        let (first, second) = {
            let mut library = Library::open(&db).unwrap();
            let first = library.save_loop(id, 100.0, 200.0).unwrap();
            let second = library.save_loop(id, 300.0, 400.0).unwrap();
            assert!(first < second);
            (first, second)
        };
        let mut deck = deck_for(&file, &db);
        assert!(deck.loop_region().is_none());
        assert!(deck.set_loop(1_000.0, 4_000.0));
        let mirror = CueMirror::new();
        mirror.publish(&deck);
        assert!(remember(&mirror.load().unwrap(), &db, &file));
        assert!(remember(&mirror.load().unwrap(), &db, &file));

        let library = Library::open(&db).unwrap();
        let loops = library.loops(id).unwrap();
        assert_eq!(loops.len(), 2);
        assert_eq!(loops[0].id, first);
        assert_eq!(loops[0].start_frame, 1_000.0);
        assert_eq!(loops[0].end_frame, 4_000.0);
        assert_eq!(loops[1].id, second);
        assert_eq!(loops[1].start_frame, 300.0);
        assert_eq!(loops[1].end_frame, 400.0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_deck_with_no_loop_leaves_saved_loops_in_place() {
        let (dir, db, file, id) = catalogue("loop-absent");
        let saved = {
            let mut library = Library::open(&db).unwrap();
            let first = library.save_loop(id, 100.0, 200.0).unwrap();
            library.save_loop(id, 300.0, 400.0).unwrap();
            first
        };
        let deck = deck_for(&file, &db);
        assert!(deck.stored_loop().is_none());
        let mirror = CueMirror::new();
        mirror.publish(&deck);
        let cues = mirror.load().unwrap();
        assert!(cues.loop_region.is_none());
        assert!(remember(&cues, &db, &file));
        assert!(remember(&cues, &db, &file));

        let library = Library::open(&db).unwrap();
        let loops = library.loops(id).unwrap();
        assert_eq!(loops.len(), 2);
        assert_eq!(loops[0].id, saved);
        assert_eq!(loops[0].start_frame, 100.0);
        assert_eq!(loops[0].end_frame, 200.0);
        assert_eq!(loops[1].start_frame, 300.0);
        assert_eq!(loops[1].end_frame, 400.0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_roll_stores_the_loop_that_was_on_before_it() {
        let (dir, db, file, id) = catalogue("loop-roll");
        let mut deck = deck_for(&file, &db);
        assert!(deck.set_loop(1_000.0, 5_000.0));
        deck.apply(Command::LoopRoll(1.0));
        assert!(deck.is_rolling());
        let roll = deck.loop_region().expect("the roll is the active loop");
        assert_ne!(roll, (1_000.0, 5_000.0));
        assert_eq!(deck.stored_loop(), Some((1_000.0, 5_000.0)));
        let mirror = CueMirror::new();
        mirror.publish(&deck);
        let cues = mirror.load().unwrap();
        assert_eq!(cues.loop_region, Some((1_000.0, 5_000.0)));
        assert!(remember(&cues, &db, &file));
        assert!(remember(&cues, &db, &file));

        let library = Library::open(&db).unwrap();
        let loops = library.loops(id).unwrap();
        assert_eq!(loops.len(), 1);
        assert_eq!(loops[0].start_frame, 1_000.0);
        assert_eq!(loops[0].end_frame, 5_000.0);
        assert_ne!((loops[0].start_frame, loops[0].end_frame), roll);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_roll_that_started_clear_leaves_saved_loops_in_place() {
        let (dir, db, file, id) = catalogue("loop-roll-clear");
        let saved = {
            let mut library = Library::open(&db).unwrap();
            library.save_loop(id, 100.0, 200.0).unwrap()
        };
        let mut deck = deck_for(&file, &db);
        assert!(deck.loop_region().is_none());
        deck.apply(Command::LoopRoll(0.5));
        assert!(deck.is_rolling());
        assert!(deck.loop_region().is_some());
        assert!(deck.stored_loop().is_none());
        let mirror = CueMirror::new();
        mirror.publish(&deck);
        let cues = mirror.load().unwrap();
        assert!(cues.loop_region.is_none());
        assert!(remember(&cues, &db, &file));

        let library = Library::open(&db).unwrap();
        let loops = library.loops(id).unwrap();
        assert_eq!(loops.len(), 1);
        assert_eq!(loops[0].id, saved);
        assert_eq!(loops[0].start_frame, 100.0);
        assert_eq!(loops[0].end_frame, 200.0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_hot_loop_set_on_the_deck_is_written_back_and_recalled() {
        let (dir, db, file, id) = catalogue("hot-loop");
        let mut deck = Deck::new();
        deck.load(Audio::from_frames(48_000, vec![[0.0, 0.0]; 48_000]));
        assert!(recall(&mut deck, &db, &file));
        assert!(deck.set_loop(1_000.0, 13_000.0));
        deck.apply(Command::ToggleCue(CueSlot::Hot(3)));
        deck.restore_cue(CueSlot::Hot(4), 500.0);
        deck.set_hot_loop_auto(3, true);
        deck.set_hot_loop_auto(4, true);
        let mirror = CueMirror::new();
        mirror.publish(&deck);
        let cues = mirror.load().unwrap();
        assert_eq!(
            cues.hot[3],
            Some(Pad {
                auto: true,
                ..Pad::hot_loop(1_000.0, 13_000.0)
            })
        );
        assert_eq!(cues.hot[4], Some(Pad::cue(500.0)));
        assert!(remember(&cues, &db, &file));
        let first = Library::open(&db).unwrap().cues(id).unwrap();
        assert!(remember(&cues, &db, &file));
        let stored = Library::open(&db).unwrap().cues(id).unwrap();
        assert_eq!(first, stored, "an unchanged pad keeps its row");
        let pad = stored
            .iter()
            .find(|cue| cue.kind == CueKind::Hot(3))
            .unwrap();
        assert_eq!((pad.position_frame, pad.end_frame), (1_000.0, Some(13_000.0)));

        let mut fresh = Deck::new();
        fresh.load(Audio::from_frames(48_000, vec![[0.0, 0.0]; 48_000]));
        assert!(recall(&mut fresh, &db, &file));
        assert_eq!(fresh.cue(CueSlot::Hot(3)), Some(1_000.0));
        assert_eq!(fresh.hot_loop_end(3), Some(13_000.0));
        assert!(fresh.hot_loop_auto(3), "auto comes back with the loop");
        assert_eq!(fresh.hot_loop_end(4), None);
        assert!(fresh.loop_region().is_none(), "loading does not arm a hot loop");

        // The pad turned back into a plain cue writes over the loop.
        fresh.apply(Command::ClearCue(CueSlot::Hot(3)));
        fresh.restore_cue(CueSlot::Hot(3), 2_000.0);
        let mirror = CueMirror::new();
        mirror.publish(&fresh);
        assert!(remember(&mirror.load().unwrap(), &db, &file));
        let stored = Library::open(&db).unwrap().cues(id).unwrap();
        let pad = stored
            .iter()
            .find(|cue| cue.kind == CueKind::Hot(3))
            .unwrap();
        assert_eq!((pad.position_frame, pad.end_frame), (2_000.0, None));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_loop_that_does_not_run_forward_is_left_in_the_catalogue() {
        let (dir, db, file, id) = catalogue("loop-order");
        let saved = {
            let mut library = Library::open(&db).unwrap();
            library.save_loop(id, 100.0, 200.0).unwrap()
        };
        let base = DeckCues {
            main: None,
            hot: [None; 8],
            memory: [None; MEMORY_CUES],
            loop_region: None,
        };
        for region in [
            Some((10.0, 10.0)),
            Some((20.0, 10.0)),
            Some((f64::NAN, 4.0)),
            Some((1.0, f64::NAN)),
            Some((f64::INFINITY, 4.0)),
            Some((1.0, f64::INFINITY)),
            Some((f64::NEG_INFINITY, 1.0)),
        ] {
            let cues = DeckCues {
                loop_region: region,
                ..base
            };
            assert!(remember(&cues, &db, &file));
        }
        let library = Library::open(&db).unwrap();
        let loops = library.loops(id).unwrap();
        assert_eq!(loops.len(), 1);
        assert_eq!(loops[0].id, saved);
        assert_eq!(loops[0].start_frame, 100.0);
        assert_eq!(loops[0].end_frame, 200.0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn publishing_a_loop_does_not_allocate() {
        let latched = looping_deck(Some((1_000.0, 5_000.0)), false);
        let rolling = looping_deck(Some((1_000.0, 5_000.0)), true);
        let clear = looping_deck(None, false);
        assert_ne!(rolling.loop_region(), rolling.stored_loop());
        let mirror = CueMirror::new();
        let roll_mirror = CueMirror::new();
        let _ = counted(|| {});
        let allocations = counted(|| {
            mirror.publish(&latched);
            mirror.publish(&clear);
            roll_mirror.publish(&rolling);
        });
        assert_eq!(allocations, 0, "publish allocated {allocations} times");
        assert!(mirror.load().unwrap().loop_region.is_none());
        let published = roll_mirror.load().unwrap();
        assert_eq!(published.main, Some(12.0));
        assert_eq!(published.loop_region, Some((1_000.0, 5_000.0)));
        assert_ne!(rolling.loop_region(), Some((1_000.0, 5_000.0)));
    }

    fn catalogue(label: &str) -> (PathBuf, PathBuf, PathBuf, i64) {
        static N: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "dj-{label}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("one.wav");
        std::fs::write(&file, click_wav(8, 120.0)).unwrap();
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
        (dir, db, file, id)
    }

    fn deck_for(file: &Path, db: &Path) -> Deck {
        let mut deck = Deck::new();
        deck.load(Audio::from_frames(48_000, vec![[0.0, 0.0]; 48_000 * 8]));
        assert!(recall(&mut deck, db, file));
        deck.set_grid(Some(BeatGrid {
            bpm: 120.0,
            origin: 0.0,
        }));
        deck
    }

    fn looping_deck(region: Option<(f64, f64)>, roll: bool) -> Deck {
        let mut deck = Deck::new();
        deck.load(Audio::from_frames(48_000, vec![[0.0, 0.0]; 48_000 * 8]));
        deck.set_grid(Some(BeatGrid {
            bpm: 120.0,
            origin: 0.0,
        }));
        deck.restore_cue(CueSlot::Main, 12.0);
        deck.restore_cue(CueSlot::Hot(1), 80.0);
        deck.restore_cue(CueSlot::Memory(0), 30.0);
        if let Some((start, end)) = region {
            assert!(deck.set_loop(start, end));
        }
        if roll {
            deck.apply(Command::LoopRoll(1.0));
            assert!(deck.is_rolling());
        }
        deck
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
