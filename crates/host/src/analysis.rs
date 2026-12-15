//! One analysis queue for the catalogue.
//!
//! `library analyse` walks this queue. The screen runs the same queue on a
//! worker while the window is open. A deck load of a track that still needs
//! a grid or a current waveform is placed at the front, ahead of whatever is
//! still waiting, including a load that was already queued. A track the
//! worker has already taken is left to finish; it is not put back in front
//! of a newer load.
//!
//! There was no queue before this. The list is the whole mechanism: no second
//! analyser, and the batch does not pause because a deck is playing. Decode
//! and the tempo estimate run off the catalogue lock. The host writes the
//! grid back. The audio callback never enters here, and a deck still starts
//! from the first published chunk.

use std::collections::VecDeque;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

use dj_analyser::{
    encode_waveform, estimate_grid, estimate_key, measure_loudness, measure_waveform,
    EstimatedGrid, Key, Loudness, GRID_VERSION, WAVEFORM_MAGIC,
};
use dj_engine::decode;
use dj_library::{Grid, Library};

use crate::HostError;

/// Decode every track that is missing a grid, a current picture, a key, or
/// its loudness and peak, and store what was missing. A file that is too short or has no onsets is
/// left without a grid. `updated` counts tracks that kept their grid and had
/// the rest filled in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Analysis {
    pub grids: u64,
    pub updated: u64,
    pub unchanged: u64,
    pub unmeasured: u64,
    pub missing: u64,
}

impl Analysis {
    fn add(&mut self, outcome: Outcome) {
        match outcome {
            Outcome::Grid => self.grids += 1,
            Outcome::Updated => self.updated += 1,
            Outcome::Unchanged => self.unchanged += 1,
            Outcome::Unmeasured => self.unmeasured += 1,
            Outcome::Missing => self.missing += 1,
        }
    }
}

pub fn analyse(db: &Path) -> Result<Analysis, HostError> {
    let mut library = Library::open(db).map_err(library_error)?;
    let ids = library.track_ids().map_err(library_error)?;
    let mut queue = AnalysisQueue::new();
    let mut report = Analysis::default();
    for id in ids {
        if needs_work(&library, id)? {
            queue.enqueue_batch(&[id]);
        } else {
            report.unchanged += 1;
        }
    }
    while let Some(id) = queue.pop() {
        report.add(apply(&mut library, id, true)?);
        queue.finish(id);
    }
    println!(
        "grids {}, updated {}, unchanged {}, unmeasured {}, missing {}",
        report.grids, report.updated, report.unchanged, report.unmeasured, report.missing
    );
    Ok(report)
}

/// Whether this track still wants a pass through the analyser.
/// A stored grid, a picture this build can read, a key, and a loudness with
/// its peak are enough.
pub(crate) fn needs_work(library: &Library, id: i64) -> Result<bool, HostError> {
    Ok(!Stored::read(library, id)?.complete())
}

/// What the catalogue already holds for a track. A grid from an older
/// estimator does not count, so it is measured again; a grid that did not
/// come from the analyser does.
struct Stored {
    grid: bool,
    wave: bool,
    key: bool,
    loudness: bool,
}

impl Stored {
    fn read(library: &Library, id: i64) -> Result<Self, HostError> {
        Ok(Self {
            grid: library.grid(id).map_err(library_error)?.is_some()
                && library
                    .grid_analyser(id)
                    .map_err(library_error)?
                    .is_none_or(|version| version >= GRID_VERSION),
            wave: library
                .waveform_starts_with(id, WAVEFORM_MAGIC)
                .map_err(library_error)?,
            key: library.musical_key(id).map_err(library_error)?.is_some(),
            loudness: library.loudness(id).map_err(library_error)?.is_some(),
        })
    }

    fn complete(&self) -> bool {
        self.grid && self.wave && self.key && self.loudness
    }
}

/// The front of the list is the next track. Loads sit in front of the batch,
/// newest first. Batch tracks keep the order they were enqueued in.
#[derive(Debug, Default)]
pub(crate) struct AnalysisQueue {
    jobs: VecDeque<i64>,
    /// A worker has taken this track and not finished it. Loading it again
    /// must not put it back ahead of a load that arrived while it ran.
    active: Option<i64>,
    /// Asked for again from the screen. These are measured from scratch,
    /// whatever is already stored.
    forced: std::collections::HashSet<i64>,
}

impl AnalysisQueue {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Append tracks that are not already waiting or in progress.
    pub(crate) fn enqueue_batch(&mut self, ids: &[i64]) {
        for id in ids {
            if self.active == Some(*id) || self.jobs.contains(id) {
                continue;
            }
            self.jobs.push_back(*id);
        }
    }

    /// The deck just took `track_id`. It jumps ahead of the batch, and ahead
    /// of a load that was already waiting.
    /// Measure these again from scratch, at the front, in this order. A
    /// later deck load still jumps ahead of them. A track already running
    /// is queued again, so the measure that counts starts after this ask.
    pub(crate) fn force(&mut self, ids: &[i64]) {
        for id in ids.iter().rev() {
            self.jobs.retain(|queued| queued != id);
            self.forced.insert(*id);
            self.jobs.push_front(*id);
        }
    }

    /// Whether the worker should ignore what is stored for this track.
    pub(crate) fn take_forced(&mut self, track_id: i64) -> bool {
        self.forced.remove(&track_id)
    }

    pub(crate) fn note_load(&mut self, track_id: i64) {
        if self.active == Some(track_id) {
            return;
        }
        self.jobs.retain(|queued| *queued != track_id);
        self.jobs.push_front(track_id);
    }

    pub(crate) fn pop(&mut self) -> Option<i64> {
        let id = self.jobs.pop_front()?;
        self.active = Some(id);
        Some(id)
    }

    pub(crate) fn finish(&mut self, track_id: i64) {
        if self.active == Some(track_id) {
            self.active = None;
        }
    }
}

/// The screen's background pass. `prioritize` only queues the id. The worker
/// decodes, and the catalogue lock is held for the read and the write, not
/// for the file.
#[derive(Clone)]
pub(crate) struct Batch {
    inner: Arc<Inner>,
}

struct Inner {
    queue: Mutex<AnalysisQueue>,
    wake: Condvar,
    stop: AtomicBool,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl Batch {
    /// Accept loads and do not decode them. Tests that only load a deck use this.
    #[cfg(test)]
    pub(crate) fn idle() -> Self {
        Self {
            inner: Arc::new(Inner {
                queue: Mutex::new(AnalysisQueue::new()),
                wake: Condvar::new(),
                stop: AtomicBool::new(true),
                worker: Mutex::new(None),
            }),
        }
    }

    /// Analyse the open catalogue until [`Batch::shutdown`]. A load can move
    /// its track to the front while this is running.
    pub(crate) fn start(library: Arc<Mutex<Library>>) -> Self {
        let inner = Arc::new(Inner {
            queue: Mutex::new(AnalysisQueue::new()),
            wake: Condvar::new(),
            stop: AtomicBool::new(false),
            worker: Mutex::new(None),
        });
        let thread_inner = Arc::clone(&inner);
        let thread_library = Arc::clone(&library);
        match std::thread::Builder::new()
            .name("analyse".into())
            .spawn(move || run_batch(thread_library, thread_inner))
        {
            Ok(handle) => {
                if let Ok(mut slot) = inner.worker.lock() {
                    *slot = Some(handle);
                }
            }
            Err(err) => eprintln!("analyse: {err}"),
        }
        Self { inner }
    }

    /// Queue `track_id` ahead of the batch. This does not decode the file.
    pub(crate) fn prioritize(&self, track_id: i64) {
        let Ok(mut queue) = self.inner.queue.lock() else {
            return;
        };
        queue.note_load(track_id);
        self.inner.wake.notify_one();
    }

    /// Queue tracks that still miss something, in this order, ahead of the
    /// rest of the batch.
    pub(crate) fn analyse(&self, ids: &[i64]) {
        let Ok(mut queue) = self.inner.queue.lock() else {
            return;
        };
        for id in ids.iter().rev() {
            queue.note_load(*id);
        }
        self.inner.wake.notify_one();
    }

    /// Measure these again from scratch. The grid, key, loudness, and the
    /// picture are all replaced. A key typed on the screen stays. Cues stay.
    pub(crate) fn reanalyse(&self, ids: &[i64]) {
        let Ok(mut queue) = self.inner.queue.lock() else {
            return;
        };
        queue.force(ids);
        self.inner.wake.notify_one();
    }

    /// What the worker holds now, for the status on each row.
    pub(crate) fn view(&self) -> crate::pane::AnalysisView {
        let Ok(queue) = self.inner.queue.lock() else {
            return crate::pane::AnalysisView::default();
        };
        crate::pane::AnalysisView {
            active: queue.active,
            queued: queue.jobs.iter().copied().collect(),
        }
    }

    /// New tracks, at the end of the batch.
    pub(crate) fn enqueue(&self, ids: &[i64]) {
        let Ok(mut queue) = self.inner.queue.lock() else {
            return;
        };
        queue.enqueue_batch(ids);
        self.inner.wake.notify_one();
    }

    /// Stop after the track already being measured, and wait for that write.
    pub(crate) fn shutdown(&self) {
        self.inner.stop.store(true, Ordering::Release);
        self.inner.wake.notify_one();
        let Ok(mut slot) = self.inner.worker.lock() else {
            return;
        };
        if let Some(handle) = slot.take() {
            let _ = handle.join();
        }
    }
}

fn run_batch(library: Arc<Mutex<Library>>, inner: Arc<Inner>) {
    fill(&library, &inner);
    while let Some(id) = next_id(&inner) {
        let forced = inner
            .queue
            .lock()
            .map(|mut queue| queue.take_forced(id))
            .unwrap_or(false);
        match apply_shared(&library, id, forced) {
            Err(err) => eprintln!("analyse: {err}"),
            Ok(Outcome::Unchanged | Outcome::Missing) => {}
            Ok(_) => crate::pane::catalogue_changed(),
        }
        if let Ok(mut queue) = inner.queue.lock() {
            queue.finish(id);
        }
    }
}

fn fill(library: &Mutex<Library>, inner: &Inner) {
    let ids = {
        let Ok(library) = library.lock() else {
            return;
        };
        library.track_ids().unwrap_or_default()
    };
    for id in ids {
        if inner.stop.load(Ordering::Acquire) {
            return;
        }
        let needs = {
            let Ok(library) = library.lock() else {
                return;
            };
            needs_work(&library, id).unwrap_or(false)
        };
        if !needs {
            continue;
        }
        let Ok(mut queue) = inner.queue.lock() else {
            return;
        };
        queue.enqueue_batch(&[id]);
    }
    inner.wake.notify_one();
}

fn next_id(inner: &Inner) -> Option<i64> {
    let Ok(mut queue) = inner.queue.lock() else {
        return None;
    };
    loop {
        if inner.stop.load(Ordering::Acquire) {
            return None;
        }
        if let Some(id) = queue.pop() {
            return Some(id);
        }
        queue = inner.wake.wait(queue).ok()?;
    }
}

fn apply_shared(library: &Mutex<Library>, id: i64, forced: bool) -> Result<Outcome, HostError> {
    let ready = {
        let library = library.lock().map_err(|_| poisoned())?;
        match read_job(&library, id, forced)? {
            Job::Skip(outcome) => return Ok(outcome),
            Job::Ready(ready) => ready,
        }
    };
    let measured = measure(&ready)?;
    let mut library = library.lock().map_err(|_| poisoned())?;
    write_job(&mut library, id, &ready, measured)
}

fn apply(library: &mut Library, id: i64, verbose: bool) -> Result<Outcome, HostError> {
    let ready = match read_job(library, id, false)? {
        Job::Skip(outcome) => return Ok(outcome),
        Job::Ready(ready) => ready,
    };
    if verbose {
        print!("{}  ", ready.relative_path);
        let _ = io::stdout().flush();
    }
    let measured = measure(&ready)?;
    let printed = verbose_line(&ready, &measured);
    let outcome = write_job(library, id, &ready, measured)?;
    if verbose {
        if let Some(line) = printed {
            println!("{line}");
        }
    }
    Ok(outcome)
}

fn verbose_line(ready: &Ready, measured: &Measured) -> Option<String> {
    let (grid, key, loudness) = match measured {
        Measured::Failed(message) => return Some(message.clone()),
        Measured::Audio {
            grid,
            key,
            loudness,
            ..
        } => (grid, key, loudness),
    };
    let mut parts = Vec::new();
    if !ready.stored.grid {
        parts.push(match grid {
            Some(grid) => format!("{:.2}", grid.bpm),
            None => "no tempo".into(),
        });
    }
    if let Some(key) = key {
        parts.push(key.name().into());
    }
    if let Some(loudness) = loudness {
        parts.push(format!("{:.1} LUFS", loudness.integrated_lufs));
    }
    if !ready.stored.wave {
        parts.push("wave".into());
    }
    Some(parts.join(" "))
}

enum Outcome {
    Grid,
    Updated,
    Unchanged,
    Unmeasured,
    Missing,
}

enum Job {
    Skip(Outcome),
    Ready(Ready),
}

struct Ready {
    path: PathBuf,
    relative_path: String,
    /// What is already stored is not measured again. A stored grid in
    /// particular stays, so an old picture is rewritten without the tempo.
    stored: Stored,
}

enum Measured {
    Failed(String),
    Audio {
        waveform: Option<Vec<u8>>,
        grid: Option<EstimatedGrid>,
        key: Option<Key>,
        loudness: Option<Loudness>,
    },
}

fn read_job(library: &Library, id: i64, forced: bool) -> Result<Job, HostError> {
    let stored = if forced {
        Stored {
            grid: false,
            wave: false,
            key: false,
            loudness: false,
        }
    } else {
        Stored::read(library, id)?
    };
    if stored.complete() {
        return Ok(Job::Skip(Outcome::Unchanged));
    }
    let placements = library.placements(id).map_err(library_error)?;
    let Some(place) = placements.into_iter().find(|place| place.path.is_file()) else {
        return Ok(Job::Skip(Outcome::Missing));
    };
    Ok(Job::Ready(Ready {
        path: place.path,
        relative_path: place.relative_path,
        stored,
    }))
}

fn measure(ready: &Ready) -> Result<Measured, HostError> {
    let bytes = std::fs::read(&ready.path).map_err(|err| HostError::Io(ready.path.clone(), err))?;
    let audio = match decode(&bytes) {
        Ok(audio) => audio,
        Err(err) => return Ok(Measured::Failed(err.to_string())),
    };
    let stored = &ready.stored;
    let waveform = (!stored.wave)
        .then(|| encode_waveform(&measure_waveform(&audio.frames, audio.sample_rate)));
    let mono = (!stored.grid || !stored.key).then(|| downmix(&audio.frames));
    let mono = mono.as_deref().unwrap_or_default();
    let grid = if stored.grid {
        None
    } else {
        estimate_grid(mono, audio.sample_rate)
    };
    let key = if stored.key {
        None
    } else {
        estimate_key(mono, audio.sample_rate)
    };
    let loudness = if stored.loudness {
        None
    } else {
        measure_loudness(&audio.frames, audio.sample_rate)
    };
    Ok(Measured::Audio {
        waveform,
        grid,
        key,
        loudness,
    })
}

fn write_job(
    library: &mut Library,
    id: i64,
    ready: &Ready,
    measured: Measured,
) -> Result<Outcome, HostError> {
    let Measured::Audio {
        waveform,
        grid,
        key,
        loudness,
    } = measured
    else {
        return Ok(Outcome::Unmeasured);
    };
    if let Some(waveform) = waveform {
        library.set_waveform(id, &waveform).map_err(library_error)?;
    }
    if let Some(key) = key {
        library
            .set_key(id, Some(key.name()))
            .map_err(library_error)?;
    }
    if let Some(loudness) = loudness {
        library
            .set_loudness(
                id,
                Some(loudness.integrated_lufs),
                Some(loudness.peak as f64),
            )
            .map_err(library_error)?;
    }
    // A grid set by hand while this track was being measured stays.
    let by_hand = library.grid(id).map_err(library_error)?.is_some()
        && library.grid_analyser(id).map_err(library_error)?.is_none();
    if ready.stored.grid || by_hand {
        return Ok(Outcome::Updated);
    }
    match grid {
        Some(grid) => {
            library
                .set_analysed_grid(
                    id,
                    &Grid::Fixed {
                        bpm: grid.bpm,
                        origin_frame: grid.origin_frame,
                    },
                    GRID_VERSION,
                )
                .map_err(library_error)?;
            Ok(Outcome::Grid)
        }
        None => Ok(Outcome::Unmeasured),
    }
}

fn downmix(frames: &[[f32; 2]]) -> Vec<f32> {
    frames
        .iter()
        .map(|frame| (frame[0] + frame[1]) * 0.5)
        .collect()
}

fn library_error(err: dj_library::Error) -> HostError {
    HostError::Library(err.to_string())
}

fn poisoned() -> HostError {
    HostError::Library("catalogue lock".into())
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use dj_library::{Grid, Library, TrackDraft};

    use super::*;

    /// A loaded track that still needs a grid is measured before the batch.
    /// A track that was already waiting does not stay ahead of a newer load.
    #[test]
    fn a_loaded_track_is_analysed_before_the_batch() {
        let (dir, mut library) = catalogue();
        // Different lengths, so each file is its own track.
        let first = import_clicks(&dir, &mut library, "a.wav", 4);
        let loaded = import_clicks(&dir, &mut library, "b.wav", 5);
        let last = import_clicks(&dir, &mut library, "c.wav", 6);

        let mut queue = AnalysisQueue::new();
        queue.enqueue_batch(&[first, loaded, last]);
        queue.note_load(loaded);
        let order = drain(&mut library, &mut queue);
        assert_eq!(order, vec![loaded, first, last]);
        assert!(near_120(&library, loaded));

        let early = import_clicks(&dir, &mut library, "d.wav", 7);
        let middle = import_clicks(&dir, &mut library, "e.wav", 8);
        let newer = import_clicks(&dir, &mut library, "f.wav", 9);
        let mut queue = AnalysisQueue::new();
        queue.enqueue_batch(&[early, middle, newer]);
        // `early` is already in the batch. Promoting it, then loading `newer`,
        // must leave `newer` first. `early` does not jump ahead of that load.
        queue.note_load(early);
        queue.note_load(newer);
        let order = drain(&mut library, &mut queue);
        assert_eq!(order, vec![newer, early, middle]);
        assert!(near_120(&library, newer));
        assert!(near_120(&library, early));
        drop(library);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn drain(library: &mut Library, queue: &mut AnalysisQueue) -> Vec<i64> {
        let mut order = Vec::new();
        while let Some(id) = queue.pop() {
            let outcome = apply(library, id, false).unwrap();
            queue.finish(id);
            if matches!(outcome, Outcome::Grid) {
                order.push(id);
            }
        }
        order
    }

    fn near_120(library: &Library, id: i64) -> bool {
        let Some(Grid::Fixed { bpm, .. }) = library.grid(id).unwrap() else {
            return false;
        };
        (bpm - 120.0).abs() < 1.0
    }

    fn catalogue() -> (PathBuf, Library) {
        static N: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "dj-queue-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let library = Library::open(dir.join("library.sqlite")).unwrap();
        (dir, library)
    }

    fn import_clicks(dir: &Path, library: &mut Library, name: &str, seconds: u32) -> i64 {
        std::fs::write(dir.join(name), click_wav(seconds)).unwrap();
        let root = library.add_root(dir).unwrap();
        library
            .import(
                root,
                name,
                TrackDraft {
                    title: name,
                    artist: "",
                    album: "",
                    duration_frames: None,
                    sample_rate: Some(48_000),
                },
            )
            .unwrap()
    }

    fn click_wav(seconds: u32) -> Vec<u8> {
        let rate = 48_000u32;
        let bpm = 120.0f64;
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
