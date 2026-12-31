//! One analysis queue for the catalogue.
//!
//! `library analyse` walks this queue. The screen runs the same queue on a
//! worker while the window is open. A deck load of a track that still needs
//! a grid or a current waveform is placed at the front, ahead of whatever is
//! still waiting, including a load that was already queued. A track the
//! worker has already taken is left to finish; it is not put back in front
//! of a newer load.
//!
//! The list is the whole mechanism: there is no second analyser. While a deck
//! plays the batch waits, and only a track that was loaded is measured. The
//! worker runs below every other thread, so the track it was busy with when a
//! deck started does not get in the way either. Decode
//! and the tempo estimate run off the catalogue lock. The host writes the
//! grid back. The audio callback never enters here, and a deck still starts
//! from the first published chunk.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::Instant;

use dj_analyser::{
    encode_waveform, estimate_beats, estimate_key, measure_loudness, measure_waveform,
    EstimatedBeats, Key, Loudness, GRID_VERSION, WAVEFORM_MAGIC,
};
use dj_engine::decode;
use dj_library::{Beat, Grid, Library};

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
    let mut library = crate::library::open_catalogue(db)?;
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
        queue.finish(id, Finished::Done);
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

    /// What a pass over the whole file did not find.
    fn lacks(&self) -> Option<&'static str> {
        if !self.grid {
            Some("No steady beat was found")
        } else if !self.loudness {
            Some("It is too short or too quiet to measure the loudness")
        } else if !self.key {
            Some("No key was found")
        } else if !self.wave {
            Some("The picture could not be stored")
        } else {
            None
        }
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
    forced: HashSet<i64>,
    /// The track being measured was asked for again.
    active_forced: bool,
    /// Waiting because a deck took them. A cancel leaves these.
    loads: HashSet<i64>,
    /// Why a track is still not analysed after a pass. Not stored: the host
    /// tries those again when it starts, and finds the reason again.
    failed: HashMap<i64, Failure>,
    /// The batch waits because a deck plays.
    held: bool,
    run: Run,
}

/// One stretch of work, from the first track taken until nothing waits.
#[derive(Debug, Default)]
struct Run {
    done: usize,
    failed: usize,
    /// Seconds spent on the tracks in `done`.
    busy: f64,
    /// The track being measured, once its name is known.
    title: String,
    since: Option<Instant>,
}

/// Why a track was not measured.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Failure {
    pub reason: String,
    /// The file itself could not be read, so nothing was measured. Otherwise
    /// only a part is missing, and that part may be set by hand later.
    pub unreadable: bool,
}

/// How a track left the worker.
#[derive(Debug)]
pub(crate) enum Finished {
    /// Nothing to do, or no file. It does not count as work.
    Skipped,
    Done,
    Failed(Failure),
}

/// Where the current run stands, for the line under the list. After the run
/// `track_id` is absent and the counts stay until the next one.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Progress {
    pub done: usize,
    pub total: usize,
    pub failed: usize,
    pub track_id: Option<i64>,
    pub title: String,
    pub left_seconds: Option<f64>,
    /// The rest waits until no deck plays.
    pub held: bool,
}

/// How often a batch that waits looks whether the decks have stopped.
const HELD: std::time::Duration = std::time::Duration::from_millis(500);

/// Fewer tracks than this say little about the time the rest takes.
const TIMED_AFTER: usize = 2;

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
        self.active_forced = self.forced.remove(&track_id);
        self.active_forced
    }

    /// The deck just took `track_id`. It jumps ahead of the batch, and ahead
    /// of a load that was already waiting.
    pub(crate) fn note_load(&mut self, track_id: i64) {
        if self.active == Some(track_id) {
            return;
        }
        self.jobs.retain(|queued| *queued != track_id);
        self.jobs.push_front(track_id);
    }

    pub(crate) fn pop(&mut self) -> Option<i64> {
        self.take(0)
    }

    /// The next track that a deck took. The batch stays where it is.
    pub(crate) fn pop_loaded(&mut self) -> Option<i64> {
        let at = self.jobs.iter().position(|id| self.loads.contains(id))?;
        self.take(at)
    }

    fn take(&mut self, at: usize) -> Option<i64> {
        let id = self.jobs.remove(at)?;
        if self.run.since.is_none() {
            self.run = Run::default();
        }
        self.run.since = Some(Instant::now());
        self.run.title.clear();
        self.active = Some(id);
        self.active_forced = false;
        self.loads.remove(&id);
        Some(id)
    }

    pub(crate) fn finish(&mut self, track_id: i64, how: Finished) {
        if self.active != Some(track_id) {
            return;
        }
        self.active = None;
        self.active_forced = false;
        self.failed.remove(&track_id);
        let spent = self.run.since.map_or(0.0, |since| since.elapsed().as_secs_f64());
        if !matches!(how, Finished::Skipped) {
            self.run.done += 1;
            self.run.busy += spent;
        }
        if let Finished::Failed(failure) = how {
            self.run.failed += 1;
            self.failed.insert(track_id, failure);
        }
        if self.jobs.is_empty() {
            self.run.since = None;
        }
    }

    /// Drop what waits. The track being measured is finished, and a track on
    /// a deck keeps its turn. Returns how many were dropped.
    pub(crate) fn cancel(&mut self) -> usize {
        let before = self.jobs.len();
        let loads = &self.loads;
        self.jobs.retain(|id| loads.contains(id));
        let jobs = &self.jobs;
        self.forced.retain(|id| jobs.contains(id));
        if self.active.is_none() && self.jobs.is_empty() {
            self.run.since = None;
        }
        before - self.jobs.len()
    }

    /// Nothing before the first run.
    pub(crate) fn progress(&self) -> Option<Progress> {
        let run = &self.run;
        let waiting = self.jobs.len() + usize::from(self.active.is_some());
        let fresh = run.since.is_none() && self.held;
        if run.since.is_none() && run.done == 0 && !fresh {
            return None;
        }
        // Between runs the counts are the last run's. A track that was only
        // just queued belongs to the next.
        let waiting = if run.since.is_some() || fresh { waiting } else { 0 };
        let (done, failed) = if fresh { (0, 0) } else { (run.done, run.failed) };
        let left_seconds = (waiting > 0 && done >= TIMED_AFTER).then(|| {
            let each = run.busy / run.done as f64;
            let spent = match self.active {
                Some(_) => run.since.map_or(0.0, |since| since.elapsed().as_secs_f64()),
                None => 0.0,
            };
            each * waiting as f64 - spent.min(each)
        });
        Some(Progress {
            done,
            total: done + waiting,
            failed,
            track_id: self.active,
            held: self.held && self.active.is_none(),
            title: run.title.clone(),
            left_seconds,
        })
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
    /// Whether a deck plays, so the batch waits.
    playing: Box<dyn Fn() -> bool + Send + Sync>,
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
                playing: Box::new(|| false),
            }),
        }
    }

    /// Analyse the open catalogue until [`Batch::shutdown`]. A load can move
    /// its track to the front while this is running, and while `playing` says
    /// so nothing but a load is taken.
    pub(crate) fn start(
        library: Arc<Mutex<Library>>,
        playing: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Self {
        let inner = Arc::new(Inner {
            queue: Mutex::new(AnalysisQueue::new()),
            wake: Condvar::new(),
            stop: AtomicBool::new(false),
            worker: Mutex::new(None),
            playing: Box::new(playing),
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
        if queue.active != Some(track_id) {
            queue.loads.insert(track_id);
        }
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
    /// picture are all replaced. A grid set by hand and a key typed on the
    /// screen stay. Cues stay.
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
        let mut forced = queue.forced.clone();
        if queue.active_forced {
            forced.extend(queue.active);
        }
        crate::pane::AnalysisView {
            active: queue.active,
            queued: queue.jobs.iter().copied().collect(),
            forced,
            failed: queue.failed.clone(),
        }
    }

    /// For the live feed.
    pub(crate) fn progress(&self) -> Option<Progress> {
        self.inner.queue.lock().ok()?.progress()
    }

    /// Drop what waits, except a track on a deck.
    pub(crate) fn cancel(&self) -> usize {
        self.inner.queue.lock().map_or(0, |mut queue| queue.cancel())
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
    crate::priority::background();
    fill(&library, &inner);
    while let Some(id) = next_id(&inner) {
        let forced = inner
            .queue
            .lock()
            .map(|mut queue| queue.take_forced(id))
            .unwrap_or(false);
        let how = apply_shared(&library, &inner, id, forced).unwrap_or_else(|err| {
            eprintln!("analyse: {err}");
            Finished::Failed(Failure {
                reason: err.to_string(),
                unreadable: true,
            })
        });
        let changed = !matches!(how, Finished::Skipped);
        if let Ok(mut queue) = inner.queue.lock() {
            queue.finish(id, how);
        }
        // After the queue let go of it, so a list read now has its new state.
        if changed {
            crate::pane::catalogue_changed();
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
        let playing = (inner.playing)();
        let next = if playing { queue.pop_loaded() } else { queue.pop() };
        queue.held = playing && next.is_none() && !queue.jobs.is_empty();
        if next.is_some() {
            return next;
        }
        // Nothing wakes the worker when a deck stops, so it looks.
        queue = if queue.held {
            inner.wake.wait_timeout(queue, HELD).ok()?.0
        } else {
            inner.wake.wait(queue).ok()?
        };
    }
}

fn apply_shared(
    library: &Mutex<Library>,
    inner: &Inner,
    id: i64,
    forced: bool,
) -> Result<Finished, HostError> {
    let (ready, title) = {
        let library = library.lock().map_err(|_| poisoned())?;
        let ready = match read_job(&library, id, forced)? {
            Job::Skip(_) => return Ok(Finished::Skipped),
            Job::Ready(ready) => ready,
        };
        let track = library.track(id).map_err(library_error)?;
        (ready, track.map(|track| track.title).unwrap_or_default())
    };
    if let Ok(mut queue) = inner.queue.lock() {
        queue.run.title = if title.trim().is_empty() {
            ready.relative_path.clone()
        } else {
            title
        };
    }
    let measured = measure(&ready)?;
    if let Measured::Failed(message) = measured {
        return Ok(Finished::Failed(Failure {
            reason: message,
            unreadable: true,
        }));
    }
    let mut library = library.lock().map_err(|_| poisoned())?;
    write_job(&mut library, id, &ready, measured)?;
    Ok(match Stored::read(&library, id)?.lacks() {
        Some(reason) => Finished::Failed(Failure {
            reason: reason.into(),
            unreadable: false,
        }),
        None => Finished::Done,
    })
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
            Some(found) if found.changes.is_some() => {
                format!("about {:.2}, and it changes", found.grid.bpm)
            }
            Some(found) => format!("{:.2}", found.grid.bpm),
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

/// The grid the catalogue keeps. Beats that change their tempo are numbered
/// from the first, which is the first of a bar, and the tempo of the fixed
/// grid stands for them all.
fn stored_grid(found: EstimatedBeats) -> Grid {
    let EstimatedBeats { grid, changes } = found;
    match changes {
        Some(beats) => Grid::Flexible {
            bpm: Some(grid.bpm),
            beats: (0..)
                .zip(beats)
                .map(|(number, frame)| Beat { number, frame })
                .collect(),
        },
        None => Grid::Fixed {
            bpm: grid.bpm,
            origin_frame: grid.origin_frame,
        },
    }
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
        grid: Option<EstimatedBeats>,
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
        estimate_beats(mono, audio.sample_rate)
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
    // A grid set by hand stays, also when the track is measured again.
    let by_hand = library.grid(id).map_err(library_error)?.is_some()
        && library.grid_analyser(id).map_err(library_error)?.is_none();
    if ready.stored.grid || by_hand {
        return Ok(Outcome::Updated);
    }
    match grid {
        Some(found) => {
            library
                .set_analysed_grid(id, &stored_grid(found), GRID_VERSION)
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

    fn failure(reason: &str) -> Finished {
        Finished::Failed(Failure {
            reason: reason.into(),
            unreadable: false,
        })
    }

    #[test]
    fn progress_counts_one_run_and_starts_again_with_the_next() {
        let mut queue = AnalysisQueue::new();
        assert_eq!(queue.progress(), None);
        queue.enqueue_batch(&[1, 2, 3, 4]);
        assert_eq!(queue.progress(), None, "nothing is taken yet");
        let at = |queue: &AnalysisQueue| {
            let now = queue.progress().unwrap();
            (now.done, now.total, now.failed, now.track_id)
        };

        assert_eq!(queue.pop(), Some(1));
        assert_eq!(at(&queue), (0, 4, 0, Some(1)));
        assert_eq!(queue.progress().unwrap().left_seconds, None);
        queue.finish(1, Finished::Done);
        queue.pop();
        // It had everything already, so it is not work.
        queue.finish(2, Finished::Skipped);
        queue.pop();
        assert_eq!(at(&queue), (1, 3, 0, Some(3)));
        queue.finish(3, failure("no beat"));
        assert_eq!(queue.failed[&3].reason, "no beat");
        queue.pop();
        assert!(queue.progress().unwrap().left_seconds.unwrap() >= 0.0);
        // A track that joins while it works makes the run longer.
        queue.enqueue_batch(&[5]);
        assert_eq!(at(&queue), (2, 4, 1, Some(4)));
        queue.finish(4, Finished::Done);
        queue.pop();
        queue.finish(5, Finished::Done);
        assert_eq!(at(&queue), (4, 4, 1, None), "the result stays");

        queue.enqueue_batch(&[3]);
        queue.pop();
        assert_eq!(at(&queue), (0, 1, 0, Some(3)));
        queue.finish(3, Finished::Done);
        assert!(queue.failed.is_empty(), "a pass that works clears the reason");
    }

    #[test]
    fn a_cancel_keeps_the_running_track_and_the_one_on_a_deck() {
        let batch = Batch::idle();
        batch.enqueue(&[1, 2, 3]);
        assert_eq!(batch.inner.queue.lock().unwrap().pop(), Some(1));
        batch.reanalyse(&[4, 5]);
        batch.prioritize(3);
        assert_eq!(batch.cancel(), 3);
        let now = batch.progress().unwrap();
        assert_eq!((now.done, now.total, now.track_id), (0, 2, Some(1)));
        assert!(batch.view().forced.is_empty());
        let mut queue = batch.inner.queue.lock().unwrap();
        queue.finish(1, Finished::Done);
        assert_eq!(queue.pop(), Some(3));
        queue.finish(3, Finished::Done);
        assert_eq!(queue.pop(), None);
    }

    #[test]
    fn a_grid_set_by_hand_survives_a_new_measure() {
        let (dir, mut library) = catalogue();
        let id = import_clicks(&dir, &mut library, "a.wav", 6);
        let mine = Grid::Fixed {
            bpm: 93.0,
            origin_frame: 7.0,
        };
        library.set_grid(id, &mine).unwrap();
        let Job::Ready(ready) = read_job(&library, id, true).unwrap() else {
            unreachable!()
        };
        let measured = measure(&ready).unwrap();
        assert!(matches!(&measured, Measured::Audio { grid: Some(_), .. }));
        write_job(&mut library, id, &ready, measured).unwrap();
        assert_eq!(library.grid(id).unwrap(), Some(mine));
        drop(library);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_track_that_changes_its_tempo_keeps_every_beat() {
        let grid = dj_analyser::EstimatedGrid {
            bpm: 120.0,
            origin_frame: 7.0,
        };
        let one = EstimatedBeats { grid, changes: None };
        assert!(matches!(stored_grid(one), Grid::Fixed { bpm, .. } if bpm == 120.0));
        let changes = Some((0..40).map(|n| 100.0 + f64::from(n * n)).collect());

        let (dir, mut library) = catalogue();
        let id = import_clicks(&dir, &mut library, "a.wav", 6);
        let Job::Ready(ready) = read_job(&library, id, true).unwrap() else {
            unreachable!()
        };
        let measured = Measured::Audio {
            waveform: None,
            grid: Some(EstimatedBeats { grid, changes }),
            key: None,
            loudness: None,
        };
        write_job(&mut library, id, &ready, measured).unwrap();
        let Some(Grid::Flexible { bpm, beats }) = library.grid(id).unwrap() else {
            panic!("one tempo was stored");
        };
        assert_eq!((bpm, beats.len()), (Some(120.0), 40));
        assert_eq!((beats[3].number, beats[3].frame), (3, 109.0));
        assert_eq!(library.grid_analyser(id).unwrap(), Some(GRID_VERSION));
        drop(library);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The worker itself: a good file, one that is not audio, and one without
    /// a beat.
    #[test]
    fn the_worker_says_why_a_track_failed() {
        let (dir, mut library) = catalogue();
        let good = import_clicks(&dir, &mut library, "good.wav", 6);
        let broken = import_clicks(&dir, &mut library, "broken.wav", 7);
        let still = import_clicks(&dir, &mut library, "still.wav", 8);
        std::fs::write(dir.join("broken.wav"), b"RIFF, but nothing else").unwrap();
        let mut silent = click_wav(8);
        silent[44..].fill(0);
        std::fs::write(dir.join("still.wav"), silent).unwrap();

        let batch = Batch::start(Arc::new(Mutex::new(library)), || false);
        let until = Instant::now() + std::time::Duration::from_secs(60);
        let ended = loop {
            if let Some(now) = batch.progress() {
                if now.track_id.is_none() && now.done == 3 {
                    break now;
                }
            }
            assert!(Instant::now() < until, "{:?}", batch.progress());
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        batch.shutdown();
        assert_eq!((ended.total, ended.failed), (3, 2));
        let failed = batch.view().failed;
        assert!(!failed.contains_key(&good));
        assert!(failed[&broken].unreadable);
        assert_eq!(failed[&still].reason, "No steady beat was found");
        drop(batch);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_playing_deck_holds_the_batch_and_not_the_track_it_loaded() {
        let (dir, mut library) = catalogue();
        let first = import_clicks(&dir, &mut library, "first.wav", 6);
        let loaded = import_clicks(&dir, &mut library, "loaded.wav", 7);
        let playing = Arc::new(AtomicBool::new(true));
        let batch = {
            let playing = Arc::clone(&playing);
            Batch::start(Arc::new(Mutex::new(library)), move || {
                playing.load(Ordering::Relaxed)
            })
        };
        let wait = |done: usize| {
            let until = Instant::now() + std::time::Duration::from_secs(60);
            loop {
                match batch.progress() {
                    Some(now) if now.done == done && now.track_id.is_none() => return now,
                    now => assert!(Instant::now() < until, "{now:?}"),
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        };
        let now = wait(0);
        assert!(now.held && now.total > 0, "{now:?}");
        batch.prioritize(loaded);
        let now = wait(1);
        assert_eq!((now.held, now.total), (true, 2));
        assert_eq!(batch.view().queued, HashSet::from([first]));
        playing.store(false, Ordering::Relaxed);
        assert!(!wait(2).held);
        batch.shutdown();
        drop(batch);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn drain(library: &mut Library, queue: &mut AnalysisQueue) -> Vec<i64> {
        let mut order = Vec::new();
        while let Some(id) = queue.pop() {
            let outcome = apply(library, id, false).unwrap();
            queue.finish(id, Finished::Done);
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
