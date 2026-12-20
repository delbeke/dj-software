//! Decoded audio a deck can read.
//!
//! A finished file is one buffer. A file still being decoded is a run of
//! chunks a worker publishes. The callback reads a chunk that is already
//! there. A frame that is not published yet is silence. The deck fades
//! across that edge so the silence is not a click. The callback does
//! not wait, allocate, or lock. A newer load on the same deck wins: a chunk,
//! a finish, or an install from the older decode does not land after it.

use std::fmt;
use std::io::Cursor;
use std::sync::atomic::{AtomicPtr, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

#[cfg(test)]
use std::sync::atomic::AtomicUsize;
#[cfg(test)]
use std::sync::{Condvar, Mutex};

use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{
    CodecType, Decoder, DecoderOptions, CODEC_TYPE_MP1, CODEC_TYPE_MP2, CODEC_TYPE_MP3,
};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::{FormatOptions, FormatReader};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

/// Frames in one published chunk.
///
/// A callback asks for a few milliseconds. A chunk of this length is about a
/// third of a second at 48 kHz, so the playhead stays inside one chunk for
/// many buffers, and the first chunk is ready while the rest of a track is
/// still on disk.
pub const CHUNK_FRAMES: usize = 16_384;

/// Source frames of the ramp into and out of audio that is not published yet.
///
/// A miss is silence, and the callback does not wait on the worker. The step
/// down into that silence clicks, and so does the step back up when the frame
/// is published under the playhead. This many frames is enough to take the
/// edge off, and short enough that a missing chunk is still mostly silence.
/// It is not a setting. Mixxx fades a cache miss for the same reason
/// (`docs/research/02-looping.md`); the length here is this engine's.
pub(crate) const GAP_FADE_FRAMES: usize = 128;

/// Slots in a page chained on after the first table. A normal track fits in
/// the first table. A longer file grows by pages the worker allocates.
const PAGE_SLOTS: usize = 256;

type Chunk = Box<[[f32; 2]]>;

/// Interleaved stereo frames, native sample rate of the file.
#[derive(Debug, Clone)]
pub struct Audio {
    /// Frames per second of the file, not of the sound card.
    pub sample_rate: u32,
    /// One `[left, right]` pair per frame. Empty when [`Self::published_frames`]
    /// is filled by a worker instead.
    pub frames: Vec<[f32; 2]>,
    live: Option<Arc<LiveAudio>>,
}

impl Audio {
    /// A file that is already fully decoded.
    pub fn from_frames(sample_rate: u32, frames: Vec<[f32; 2]>) -> Self {
        Self {
            sample_rate,
            frames,
            live: None,
        }
    }

    /// Number of frames, as the `f64` a playhead is measured in.
    ///
    /// A header that states a length, and the count stored when the worker
    /// finishes, are that number. While the worker is still going and the
    /// container did not state a length, this is 0. The published count is
    /// not a length: a frame past it is silence, and the deck keeps playing.
    pub fn duration_frames(&self) -> f64 {
        if self.live.is_some() {
            return self.resolved_length().unwrap_or(0.0);
        }
        self.frames.len() as f64
    }

    /// Where playback stops, when that frame is known.
    ///
    /// `None` while a worker has not finished and the container did not state
    /// a length. Callers that stop, seek, or loop use this. [`Self::duration_frames`]
    /// is 0 in that same window, which is not the end of the track.
    pub(crate) fn track_end(&self) -> Option<f64> {
        if self.live.is_some() {
            self.resolved_length()
        } else {
            Some(self.frames.len() as f64)
        }
    }

    fn resolved_length(&self) -> Option<f64> {
        self.live
            .as_ref()
            .and_then(|live| live.resolved().map(|frames| frames as f64))
    }

    /// Frames from the start that a reader can already hear.
    pub fn published_frames(&self) -> u64 {
        if let Some(live) = &self.live {
            live.observe_published()
        } else {
            self.frames.len() as u64
        }
    }

    /// Look for the first frame in `from..upto` where either channel reaches
    /// `level`, linear with full scale at 1. Only published frames are read.
    /// The second value is where the search stopped, so a caller can come
    /// back for the rest once a worker has published more. Auto cue uses
    /// this to find the first sound.
    pub fn first_above(&self, level: f32, from: u64, upto: u64) -> (Option<u64>, u64) {
        let end = upto.min(self.published_frames());
        let mut index = from;
        while index < end {
            let frame = match &self.live {
                Some(live) => live.sample_at(index as f64),
                None => self.frames[index as usize],
            };
            if frame[0].abs() >= level || frame[1].abs() >= level {
                return (Some(index), index);
            }
            index += 1;
        }
        (None, index.max(from))
    }

    pub(crate) fn is_playable(&self) -> bool {
        if self.sample_rate == 0 {
            return false;
        }
        if let Some(live) = &self.live {
            return live.observe_published() > 0;
        }
        !self.frames.is_empty()
    }

    /// Gain for a source frame that may not be published yet.
    ///
    /// `1` while `position` is inside audio that is already published, more
    /// than [`GAP_FADE_FRAMES`] from the first missing frame. It falls to `0`
    /// across those frames, and it is `0` on a frame that is not published.
    /// A finished buffer, and a live file whose end is already published,
    /// stay at `1`: there is no gap to fade. The raw sample is
    /// [`Self::sample_at`]; the deck turns this into the ramp, and a rising
    /// edge after a miss does not snap.
    pub(crate) fn unread_gain(&self, position: f64) -> f32 {
        if self.live.is_none() {
            return 1.0;
        }
        let published = self.published_frames();
        if let Some(end) = self.track_end() {
            if published as f64 >= end {
                return 1.0;
            }
        }
        if !position.is_finite() {
            return 0.0;
        }
        let ahead = published as f64 - position;
        if ahead >= GAP_FADE_FRAMES as f64 {
            return 1.0;
        }
        if ahead <= 0.0 {
            return 0.0;
        }
        (ahead / GAP_FADE_FRAMES as f64) as f32
    }

    /// One stereo frame at `position`. A live file plays silence where the
    /// frame, or the next frame a fraction would need, is not published yet.
    /// That is a miss, not a blend into the hole, and not a wait. The deck
    /// ramps playback across the edge; this read stays a hard silence.
    pub(crate) fn sample_at(&self, position: f64) -> [f32; 2] {
        if let Some(live) = &self.live {
            return live.sample_at(position);
        }
        let frames = &self.frames;
        if frames.is_empty() {
            return [0.0, 0.0];
        }
        let last = frames.len() - 1;
        if position <= 0.0 {
            return frames[0];
        }
        if position >= last as f64 {
            return frames[last];
        }
        let index = position.floor() as usize;
        let fraction = (position - index as f64) as f32;
        lerp(frames[index], frames[index + 1], fraction)
    }

    /// The frame nearest to `position`, for a read that looks past the
    /// playhead: the stretcher, and the curve between two frames. Silence outside the track. Where the worker has not
    /// published yet, the frames before the edge are mirrored across it: the
    /// chunk is usually there by the time the playhead is, and a hole would
    /// be heard before that. The deck fades out if it is not.
    pub(crate) fn frame_near(&self, position: f64) -> [f32; 2] {
        if position < -0.5 {
            return [0.0, 0.0];
        }
        let index = (position + 0.5) as u64;
        let Some(live) = &self.live else {
            return self.frames.get(index as usize).copied().unwrap_or_default();
        };
        let published = live.observe_published();
        if index < published {
            return live.frame(index, published);
        }
        if live.resolved().is_some_and(|end| index >= end) {
            return [0.0, 0.0];
        }
        (2 * published)
            .checked_sub(index + 1)
            .map_or([0.0, 0.0], |mirrored| live.frame(mirrored, published))
    }
}

/// Why [`decode`] returned no audio.
#[derive(Debug)]
pub enum DecodeError {
    /// The bytes were not a format we can read.
    Unrecognised,
    /// A recognised file that still could not be decoded.
    Failed(String),
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DecodeError::Unrecognised => write!(f, "unrecognised audio"),
            DecodeError::Failed(reason) => write!(f, "decode failed: {reason}"),
        }
    }
}

impl std::error::Error for DecodeError {}

/// Decode a whole file into stereo `f32`. Mono is duplicated. Extra channels
/// are dropped. The sample rate is the file's own rate; the deck resamples
/// at playback time.
pub fn decode(bytes: &[u8]) -> Result<Audio, DecodeError> {
    let mut session = Session::open(Box::new(Cursor::new(bytes.to_vec())))?;
    let mut frames = Vec::new();
    let mut packet = Vec::new();
    while session.pull(&mut packet)? {
        frames.append(&mut packet);
    }
    if frames.is_empty() {
        return Err(DecodeError::Failed("file contained no samples".into()));
    }
    Ok(Audio::from_frames(session.sample_rate, frames))
}

/// One deck's loads. [`LoadEpoch::accept`] is the newer load.
///
/// The worker that still holds an older [`LoadTicket`] does not publish
/// another chunk, does not finish the file, and does not hand audio over to
/// be installed. The callback reads whatever is already on the deck and does
/// not wait. This is the generation from the callback notes (openDJ
/// `Shared::is_latest`), written for this engine.
///
/// Accept closes the previous load's [`PublishGate`] before the id moves.
/// A chunk count or a finish length is committed with a compare-exchange on
/// that same word, so the callback's load is a value stored before the close.
#[derive(Debug)]
pub struct LoadEpoch {
    current: AtomicU64,
    /// Newest ticket's gate, kept so the next accept can close it. Null
    /// before the first accept.
    open: AtomicPtr<PublishGate>,
}

impl LoadEpoch {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            current: AtomicU64::new(0),
            open: AtomicPtr::new(std::ptr::null_mut()),
        })
    }

    /// The load that wins. The previous gate is closed first, then the id moves.
    pub fn accept(self: &Arc<Self>) -> LoadTicket {
        let gate = PublishGate::new();
        let raw = Arc::into_raw(Arc::clone(&gate)) as *mut PublishGate;
        let previous = self.open.swap(raw, Ordering::AcqRel);
        if !previous.is_null() {
            // SAFETY: `open` owned this `Arc`, and the swap removed that copy.
            // Tickets and their audio still hold their own clones. Closing
            // before the id moves makes a commit that loses the race fail
            // instead of becoming the word the callback reads.
            unsafe {
                (*previous).close();
                drop(Arc::from_raw(previous));
            }
        }
        let id = self.current.fetch_add(1, Ordering::AcqRel) + 1;
        LoadTicket {
            epoch: Arc::clone(self),
            id,
            gate,
        }
    }
}

impl Drop for LoadEpoch {
    fn drop(&mut self) {
        let previous = self.open.swap(std::ptr::null_mut(), Ordering::AcqRel);
        if !previous.is_null() {
            // SAFETY: `open` owned this `Arc`. Other clones may still exist.
            unsafe { drop(Arc::from_raw(previous)) };
        }
    }
}

/// A load accepted on one [`LoadEpoch`]. Clone it into the worker.
#[derive(Debug, Clone)]
pub struct LoadTicket {
    epoch: Arc<LoadEpoch>,
    id: u64,
    gate: Arc<PublishGate>,
}

impl LoadTicket {
    /// `false` once a newer load has been accepted on this epoch.
    pub fn current(&self) -> bool {
        self.epoch.current.load(Ordering::Acquire) == self.id
    }
}

/// A file waiting for the callback. [`LoadSlot::offer`] runs off the callback.
/// [`LoadSlot::take`] runs on it: one swap, no lock, no allocation.
///
/// The slot publishes a generation, not the box address. Putting a displaced
/// file back compares that generation. A callback that has already taken the
/// box, and a new file that reused the address, hold a different generation,
/// so the compare fails and the new file stays.
pub struct LoadSlot<T> {
    /// `0` is empty. Any other value is the generation now waiting.
    current: AtomicU64,
    /// Next generation to hand out. Starts at 1 so 0 stays empty.
    next_gen: AtomicU64,
    /// Append-only pages of the box for each generation. A page is linked
    /// before that generation is published, and pages are never moved.
    spines: AtomicPtr<Spine<T>>,
    /// Test-only. The offer waits after the ticket check and before the swap,
    /// so a test can place a newer file in that gap.
    #[cfg(test)]
    pause_before_swap: StorePause,
    /// Test-only. The offer waits after it has decided to put a displaced
    /// file back and before the compare-exchange.
    #[cfg(test)]
    pause_before_put_back: StorePause,
    /// Moves `T` between the offer thread and the callback. The slot is shared
    /// only when `T` can be sent.
    _transfer: Transfer<T>,
}

/// Boxes for 64 generations. The next page hangs off `next`.
struct Spine<T> {
    ptrs: [AtomicPtr<T>; SPINE_LEN],
    next: AtomicPtr<Spine<T>>,
}

const SPINE_LEN: usize = 64;

/// `*const T` is not `Send`, so this marker is not either until the impls below.
struct Transfer<T>(std::marker::PhantomData<*const T>);

// SAFETY: the slot moves `T` to another thread. It never shares `&T`.
unsafe impl<T: Send> Send for Transfer<T> {}
unsafe impl<T: Send> Sync for Transfer<T> {}

impl<T> Default for LoadSlot<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> Spine<T> {
    fn new() -> Self {
        Self {
            ptrs: std::array::from_fn(|_| AtomicPtr::new(std::ptr::null_mut())),
            next: AtomicPtr::new(std::ptr::null_mut()),
        }
    }
}

impl<T> LoadSlot<T> {
    pub fn new() -> Self {
        Self {
            current: AtomicU64::new(0),
            next_gen: AtomicU64::new(1),
            spines: AtomicPtr::new(std::ptr::null_mut()),
            #[cfg(test)]
            pause_before_swap: StorePause::new(),
            #[cfg(test)]
            pause_before_put_back: StorePause::new(),
            _transfer: Transfer(std::marker::PhantomData),
        }
    }

    /// Hand `value` to the callback. `ticket_of` reads the load the value
    /// belongs to. A stale offer leaves a newer file where it is. A put-back
    /// that loses the generation leaves the file now waiting where it is.
    pub fn offer(&self, value: T, ticket_of: impl Fn(&T) -> &LoadTicket) {
        let mut value = Some(value);
        loop {
            let held = value.as_ref().expect("offer retry");
            let ticket = ticket_of(held).clone();
            if !ticket.current() {
                return;
            }
            #[cfg(test)]
            self.pause_before_swap.pause();
            let our_gen = self.store_new(value.take().expect("offer value"));
            let previous = self.current.swap(our_gen, Ordering::AcqRel);
            if previous == 0 {
                return;
            }
            let displaced = self.take_gen(previous);
            let keep_displaced = ticket_of(&displaced).current() && !ticket.current();
            if !keep_displaced {
                drop(displaced);
                return;
            }
            let displaced_gen = self.store_new(displaced);
            #[cfg(test)]
            self.pause_before_put_back.pause();
            match self.current.compare_exchange(
                our_gen,
                displaced_gen,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    // The generation was still ours, so the callback did not
                    // take that box. Free it. The displaced file is current.
                    self.free_gen(our_gen);
                    return;
                }
                Err(_) => {
                    // `displaced_gen` was never published. The slot's generation
                    // changed, which includes a file installed at a recycled
                    // address. Leave that file alone.
                    value = Some(self.take_gen(displaced_gen));
                }
            }
        }
    }

    /// Take the waiting file. The caller installs it or frees it. An empty
    /// slot is a miss, not a wait.
    pub fn take(&self) -> Option<Box<T>> {
        let generation = self.current.swap(0, Ordering::AcqRel);
        if generation == 0 {
            return None;
        }
        let ptr = self.exchange_ptr(generation, std::ptr::null_mut());
        if ptr.is_null() {
            None
        } else {
            // SAFETY: `store_new` allocated this box, and the swap of
            // `current` plus this exchange took the only pointer still held.
            Some(unsafe { Box::from_raw(ptr) })
        }
    }

    /// Drop whatever is waiting. A new accept does this off the callback,
    /// so the file it just replaced is not installed later.
    pub fn clear(&self) {
        if let Some(waiting) = self.take() {
            drop(waiting);
        }
    }

    fn store_new(&self, value: T) -> u64 {
        let generation = self.next_gen.fetch_add(1, Ordering::Relaxed);
        let ptr = Box::into_raw(Box::new(value));
        self.store_ptr(generation, ptr);
        generation
    }

    fn store_ptr(&self, generation: u64, ptr: *mut T) {
        let (page, slot) = locate(generation);
        self.spine_grow(page).ptrs[slot].store(ptr, Ordering::Release);
    }

    fn take_gen(&self, generation: u64) -> T {
        *self.take_box(generation)
    }

    fn take_box(&self, generation: u64) -> Box<T> {
        let ptr = self.exchange_ptr(generation, std::ptr::null_mut());
        assert!(!ptr.is_null(), "generation {generation} has no box");
        // SAFETY: `store_new` allocated this box, and the exchange took the
        // only pointer the slot still held for this generation.
        unsafe { Box::from_raw(ptr) }
    }

    fn free_gen(&self, generation: u64) {
        let ptr = self.exchange_ptr(generation, std::ptr::null_mut());
        if !ptr.is_null() {
            // SAFETY: this generation still owned the box. A take would have
            // exchanged it to null first.
            drop(unsafe { Box::from_raw(ptr) });
        }
    }

    fn exchange_ptr(&self, generation: u64, next: *mut T) -> *mut T {
        let (page, slot) = locate(generation);
        self.spine_existing(page).ptrs[slot].swap(next, Ordering::AcqRel)
    }

    /// Page `index`, allocating the chain if an offer has not reached it yet.
    /// The callback uses [`Self::spine_existing`] and does not allocate.
    fn spine_grow(&self, index: usize) -> &Spine<T> {
        let mut spine = link(&self.spines);
        for _ in 0..index {
            spine = link(&spine.next);
        }
        spine
    }

    fn spine_existing(&self, index: usize) -> &Spine<T> {
        let mut spine = self.spines.load(Ordering::Acquire);
        for _ in 0..index {
            // SAFETY: the offer linked this page before publishing a generation
            // that indexes it. The caller's acquire load of that generation
            // synchronizes with that publish.
            spine = unsafe { (*spine).next.load(Ordering::Acquire) };
        }
        assert!(!spine.is_null(), "generation page {index} was not linked");
        // SAFETY: the page stays allocated until this slot is dropped.
        unsafe { &*spine }
    }

    /// Drop the occupant and write `value` into the same allocation, then
    /// publish that allocation under a new generation. A put-back that still
    /// names the old generation must not free this box.
    #[cfg(test)]
    fn reseat_current(&self, value: T) {
        let generation = self.current.load(Ordering::Acquire);
        assert_ne!(generation, 0, "reseat needs an occupant");
        let ptr = self.exchange_ptr(generation, std::ptr::null_mut());
        assert!(!ptr.is_null(), "reseat lost the occupant");
        // SAFETY: `ptr` is the box `store_new` allocated for `generation`,
        // and the exchange took it out of the page.
        unsafe { ptr.write(value) };
        let new_gen = self.next_gen.fetch_add(1, Ordering::Relaxed);
        self.store_ptr(new_gen, ptr);
        self.current.store(new_gen, Ordering::Release);
    }

    #[cfg(test)]
    fn occupant_address(&self) -> usize {
        let generation = self.current.load(Ordering::Acquire);
        assert_ne!(generation, 0, "the slot is empty");
        let (page, slot) = locate(generation);
        self.spine_existing(page).ptrs[slot].load(Ordering::Acquire) as usize
    }
}

fn locate(generation: u64) -> (usize, usize) {
    let index = (generation - 1) as usize;
    (index / SPINE_LEN, index % SPINE_LEN)
}

/// The page stored in `slot`, allocating one if it is empty.
fn link<T>(slot: &AtomicPtr<Spine<T>>) -> &Spine<T> {
    let mut ptr = slot.load(Ordering::Acquire);
    if ptr.is_null() {
        let created = Box::into_raw(Box::new(Spine::new()));
        match slot.compare_exchange(
            std::ptr::null_mut(),
            created,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => ptr = created,
            Err(actual) => {
                // SAFETY: this thread allocated `created` and lost the race
                // to publish it, so nobody else can observe it.
                unsafe { drop(Box::from_raw(created)) };
                ptr = actual;
            }
        }
    }
    // SAFETY: `ptr` is a page owned by the slot. Pages are not freed until
    // the slot is dropped, and they are not moved.
    unsafe { &*ptr }
}

impl<T> Drop for LoadSlot<T> {
    fn drop(&mut self) {
        self.current.store(0, Ordering::Release);
        let end = self.next_gen.load(Ordering::Acquire);
        for generation in 1..end {
            self.free_gen(generation);
        }
        let mut spine = self.spines.swap(std::ptr::null_mut(), Ordering::AcqRel);
        while !spine.is_null() {
            // SAFETY: this slot owns the page chain. Each page's boxes were
            // freed above.
            let next = unsafe { (*spine).next.load(Ordering::Acquire) };
            unsafe { drop(Box::from_raw(spine)) };
            spine = next;
        }
    }
}

/// The worker waits here, off the callback, so a test can accept a newer
/// load in the gap between the ticket check and the store.
#[cfg(test)]
#[derive(Debug)]
pub(crate) struct StorePause {
    armed: AtomicUsize,
    arrived: AtomicUsize,
    release: AtomicUsize,
    lock: Mutex<()>,
    wake: Condvar,
}

#[cfg(test)]
impl StorePause {
    pub(crate) fn new() -> Self {
        Self {
            armed: AtomicUsize::new(0),
            arrived: AtomicUsize::new(0),
            release: AtomicUsize::new(0),
            lock: Mutex::new(()),
            wake: Condvar::new(),
        }
    }

    pub(crate) fn arm(&self, n: usize) {
        let _guard = self.lock.lock().unwrap();
        self.arrived.store(0, Ordering::Release);
        self.release.store(0, Ordering::Release);
        self.armed.store(n, Ordering::Release);
    }

    /// Claim one armed pause, then wait until it is released. Unarmed is a
    /// return, not a wait.
    pub(crate) fn pause(&self) {
        let mut armed = self.armed.load(Ordering::Acquire);
        loop {
            if armed == 0 {
                return;
            }
            match self.armed.compare_exchange_weak(
                armed,
                armed - 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(actual) => armed = actual,
            }
        }
        let id = self.arrived.fetch_add(1, Ordering::AcqRel);
        let mut guard = self.lock.lock().unwrap();
        self.wake.notify_all();
        while self.release.load(Ordering::Acquire) <= id {
            guard = self.wake.wait(guard).unwrap();
        }
    }

    pub(crate) fn wait_arrived(&self, n: usize) {
        let mut guard = self.lock.lock().unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while self.arrived.load(Ordering::Acquire) < n {
            let now = std::time::Instant::now();
            assert!(now < deadline, "the store was not reached");
            let (next, timeout) = self
                .wake
                .wait_timeout(guard, deadline - now)
                .expect("pause lock");
            guard = next;
            if timeout.timed_out() && self.arrived.load(Ordering::Acquire) < n {
                panic!("the store was not reached");
            }
        }
    }

    pub(crate) fn release_one(&self) {
        let _guard = self.lock.lock().unwrap_or_else(|err| err.into_inner());
        self.release.fetch_add(1, Ordering::Release);
        self.wake.notify_all();
    }
}

/// Decode `source` on this thread and publish chunks as they are ready.
///
/// `on_first` runs once, after the first chunk is published, with a handle
/// the callback can play. Later chunks appear in that same handle. This
/// returns when the file ends, when `ticket` is no longer the newest load,
/// or when the decode fails before any chunk. A failure after the first
/// chunk ends the file at the audio already published. A newer load does
/// not: the rest of this file is dropped, including a finish. Call this on
/// a worker. The callback only reads the handle.
pub fn decode_streaming<R, F>(source: R, ticket: LoadTicket, on_first: F) -> Result<(), DecodeError>
where
    R: MediaSource + 'static,
    F: FnOnce(Audio),
{
    if !ticket.current() {
        return Ok(());
    }
    let mut session = Session::open(Box::new(source))?;
    let live = LiveAudio::new(session.sample_rate, session.n_frames, Some(ticket.clone()));
    let mut on_first = Some(on_first);
    let mut pending = Vec::new();
    let mut packet = Vec::new();
    let mut written = 0u64;

    loop {
        if !ticket.current() {
            return Ok(());
        }
        let more = match session.pull(&mut packet) {
            Ok(more) => more,
            Err(err) => {
                if !ticket.current() {
                    return Ok(());
                }
                if on_first.is_some() {
                    return Err(err);
                }
                return commit_tail(&live, &ticket, &mut pending, &mut written);
            }
        };
        if !more {
            break;
        }
        pending.append(&mut packet);
        while pending.len() >= CHUNK_FRAMES {
            if !take_chunk(
                &live,
                &ticket,
                &mut pending,
                &mut written,
                &mut on_first,
                session.sample_rate,
            ) {
                return Ok(());
            }
        }
    }

    if !pending.is_empty()
        && !take_chunk(
            &live,
            &ticket,
            &mut pending,
            &mut written,
            &mut on_first,
            session.sample_rate,
        )
    {
        return Ok(());
    }
    if !live.finish_for(written, Some(&ticket)) {
        return Ok(());
    }
    if on_first.is_some() {
        return Err(DecodeError::Failed("file contained no samples".into()));
    }
    Ok(())
}

/// Publish one chunk and, the first time, hand the handle over.
///
/// Returns false when this load is no longer the newest. Nothing from the
/// chunk is visible, and `on_first` is not called.
fn take_chunk<F>(
    live: &Arc<LiveAudio>,
    ticket: &LoadTicket,
    pending: &mut Vec<[f32; 2]>,
    written: &mut u64,
    on_first: &mut Option<F>,
    sample_rate: u32,
) -> bool
where
    F: FnOnce(Audio),
{
    if !ticket.current() {
        return false;
    }
    let count = pending.len().min(CHUNK_FRAMES) as u64;
    let chunk: Vec<[f32; 2]> = pending.drain(..count as usize).collect();
    if !live.publish_for(*written, chunk, Some(ticket)) {
        return false;
    }
    *written += count;
    if let Some(notify) = on_first.take() {
        if !ticket.current() {
            return false;
        }
        notify(live.handle(sample_rate));
    }
    true
}

fn commit_tail(
    live: &LiveAudio,
    ticket: &LoadTicket,
    pending: &mut Vec<[f32; 2]>,
    written: &mut u64,
) -> Result<(), DecodeError> {
    if !pending.is_empty() {
        let count = pending.len() as u64;
        if !live.publish_for(*written, std::mem::take(pending), Some(ticket)) {
            return Ok(());
        }
        *written += count;
    }
    let _ = live.finish_for(*written, Some(ticket));
    Ok(())
}

struct Session {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn Decoder>,
    track_id: u32,
    sample_rate: u32,
    n_frames: Option<u64>,
    /// Packets decoded, and packets that failed and became silence.
    decoded: u32,
    concealed: u32,
}

/// Failed packets after which a stream that mostly fails is refused. A real
/// MP3 lead-in fails for up to about 90 packets in a row.
const REFUSE_AFTER: u32 = 300;

impl Session {
    fn open(source: Box<dyn MediaSource>) -> Result<Self, DecodeError> {
        let stream = MediaSourceStream::new(source, Default::default());
        let probed = symphonia::default::get_probe()
            .format(
                &Hint::new(),
                stream,
                &FormatOptions::default(),
                &MetadataOptions::default(),
            )
            .map_err(|_| DecodeError::Unrecognised)?;
        let format = probed.format;
        let track = format
            .default_track()
            .ok_or_else(|| DecodeError::Failed("no audio track".into()))?;
        let track_id = track.id;
        let sample_rate = track
            .codec_params
            .sample_rate
            .ok_or_else(|| DecodeError::Failed("no sample rate".into()))?;
        let n_frames = header_length(track.codec_params.codec, track.codec_params.n_frames);
        let params = track.codec_params.clone();
        let decoder = symphonia::default::get_codecs()
            .make(&params, &DecoderOptions::default())
            .map_err(|err| DecodeError::Failed(err.to_string()))?;
        Ok(Self {
            format,
            decoder,
            track_id,
            sample_rate,
            n_frames,
            decoded: 0,
            concealed: 0,
        })
    }

    /// Append the next packet's stereo frames. `false` means the file ended.
    ///
    /// A packet the codec cannot decode is silence of its own length. Some
    /// MP3 encoders write silent frames at the start and end whose bit
    /// reservoir points before the stream, which symphonia rejects. Skipping
    /// them moved everything after them earlier: a lead-in of a few hundred
    /// milliseconds put every beat, cue, and grid from another program early
    /// by that much. A stream where failures pile up and almost nothing
    /// decodes is not this codec at all, and is refused.
    fn pull(&mut self, into: &mut Vec<[f32; 2]>) -> Result<bool, DecodeError> {
        into.clear();
        loop {
            let packet = match self.format.next_packet() {
                Ok(packet) => packet,
                Err(SymphoniaError::IoError(err))
                    if err.kind() == std::io::ErrorKind::UnexpectedEof =>
                {
                    return Ok(false);
                }
                Err(SymphoniaError::ResetRequired) => {
                    self.decoder.reset();
                    continue;
                }
                Err(err) => return Err(DecodeError::Failed(err.to_string())),
            };
            if packet.track_id() != self.track_id {
                continue;
            }
            match self.decoder.decode(&packet) {
                Ok(decoded) => {
                    self.decoded += 1;
                    append_stereo(decoded, into);
                    if into.is_empty() {
                        continue;
                    }
                    return Ok(true);
                }
                Err(SymphoniaError::DecodeError(_)) => {
                    self.concealed += 1;
                    if self.concealed >= REFUSE_AFTER && self.decoded * 4 < self.concealed {
                        return Err(DecodeError::Failed("most packets do not decode".into()));
                    }
                    // No codec here has packets longer than a second, so a
                    // longer stated length is held to one.
                    let frames = packet.dur.min(u64::from(self.sample_rate)) as usize;
                    if frames == 0 {
                        continue;
                    }
                    into.resize(frames, [0.0; 2]);
                    return Ok(true);
                }
                Err(err) => return Err(DecodeError::Failed(err.to_string())),
            }
        }
    }
}

fn append_stereo(decoded: symphonia::core::audio::AudioBufferRef<'_>, into: &mut Vec<[f32; 2]>) {
    let spec = *decoded.spec();
    let mut buffer = SampleBuffer::<f32>::new(decoded.capacity() as u64, spec);
    buffer.copy_interleaved_ref(decoded);
    let channels = spec.channels.count().max(1);
    for frame in buffer.samples().chunks(channels) {
        let left = frame.first().copied().unwrap_or(0.0);
        let right = frame.get(1).copied().unwrap_or(left);
        into.push([left, right]);
    }
}

fn lerp(a: [f32; 2], b: [f32; 2], t: f32) -> [f32; 2] {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]
}

/// Length stated by the container, when that number will not grow at finish.
///
/// Symphonia 0.5.5 leaves `n_frames` empty for a FLAC stream whose total-sample
/// field is 0, and for an MP3 whose Xing or Info tag has no frame count. It
/// also writes a bitrate estimate into the same field when an MPEG file has
/// neither that count nor a VBRI tag. The estimate can be short of the samples
/// the worker decodes. Stopping on it leaves the deck paused after finish
/// stores the real length, so an MPEG `n_frames` waits for the worker.
fn header_length(codec: CodecType, n_frames: Option<u64>) -> Option<u64> {
    let frames = n_frames.filter(|frames| *frames > 0)?;
    if matches!(codec, CODEC_TYPE_MP1 | CODEC_TYPE_MP2 | CODEC_TYPE_MP3) {
        return None;
    }
    Some(frames)
}

/// The word a worker commits and [`LoadEpoch::accept`] closes.
///
/// Bit 63 is the closed bit. A commit compare-exchanges the word only while
/// that bit is clear, and accept sets it with `fetch_or`, which keeps the
/// bits already stored. The callback loads the word once. A count or a length
/// in those bits was stored before the close. A commit that loses the race
/// does not enter the word, and nothing on the callback remembers a load.
///
/// The length word uses bit 62 as "a length is known" and the low 62 bits as
/// the length. The count word uses the low 63 bits as a frame count.
#[derive(Debug)]
struct PublishGate {
    published: AtomicU64,
    length: AtomicU64,
}

const CLOSED: u64 = 1 << 63;
const HAS_LENGTH: u64 = 1 << 62;
const LENGTH_MASK: u64 = HAS_LENGTH - 1;
const COUNT_MASK: u64 = CLOSED - 1;

impl PublishGate {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            published: AtomicU64::new(0),
            length: AtomicU64::new(0),
        })
    }

    fn close(&self) {
        self.published.fetch_or(CLOSED, Ordering::AcqRel);
        self.length.fetch_or(CLOSED, Ordering::AcqRel);
    }

    /// The word a count commit must match. `None` when the gate is already
    /// closed or the count would move backwards. The compare-exchange is
    /// [`Self::cas_count`], so a close between the two cannot land the count.
    fn observed_count(&self, count: u64) -> Option<u64> {
        let count = count & COUNT_MASK;
        let current = self.published.load(Ordering::Acquire);
        if current & CLOSED != 0 || (current & COUNT_MASK) > count {
            None
        } else {
            Some(current)
        }
    }

    fn cas_count(&self, observed: u64, count: u64) -> bool {
        self.published
            .compare_exchange(
                observed,
                count & COUNT_MASK,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
    }

    /// The word a length commit must match. `None` when the gate is already
    /// closed. [`Self::cas_length`] is the store.
    fn observed_length(&self, total: u64) -> Option<u64> {
        if total > LENGTH_MASK {
            return None;
        }
        let current = self.length.load(Ordering::Acquire);
        if current & CLOSED != 0 {
            None
        } else {
            Some(current)
        }
    }

    fn cas_length(&self, observed: u64, total: u64) -> bool {
        self.length
            .compare_exchange(
                observed,
                HAS_LENGTH | total,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
    }

    /// Record a container length. Fails once the gate is closed or a length
    /// is already stored, and does not clear the closed bit.
    fn ensure_header(&self, header: u64) -> bool {
        if header == 0 || header > LENGTH_MASK {
            return false;
        }
        let current = self.length.load(Ordering::Acquire);
        if current & CLOSED != 0 {
            return false;
        }
        if current & HAS_LENGTH != 0 {
            return true;
        }
        self.length
            .compare_exchange(
                current,
                HAS_LENGTH | header,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
    }

    fn observe_count(&self) -> u64 {
        self.published.load(Ordering::Acquire) & COUNT_MASK
    }

    fn observe_length(&self) -> Option<u64> {
        let word = self.length.load(Ordering::Acquire);
        if word & HAS_LENGTH == 0 {
            None
        } else {
            Some(word & LENGTH_MASK)
        }
    }
}

/// Chunks a worker fills and the callback reads.
///
/// A chunk is stored, then its frame count is committed on the load's
/// [`PublishGate`]. The callback acquire-loads that count and reads the
/// chunk. `OnceLock::get` does not wait: a slot that is still empty is a
/// miss, and a miss is silence. A commit that loses to a newer accept does
/// not change the word, so the callback cannot play it and has nothing to
/// keep for a later buffer.
#[derive(Debug)]
struct LiveAudio {
    gate: Arc<PublishGate>,
    slots: Box<[OnceLock<Chunk>]>,
    extra: OnceLock<Box<Page>>,
    /// Test-only. The worker waits after the chunk is stored and before the
    /// commit, so a test can close the gate in that gap.
    #[cfg(test)]
    store_pause: StorePause,
}

#[derive(Debug)]
struct Page {
    slots: Box<[OnceLock<Chunk>]>,
    next: OnceLock<Box<Page>>,
}

impl Page {
    fn new() -> Self {
        Self {
            slots: std::iter::repeat_with(OnceLock::new)
                .take(PAGE_SLOTS)
                .collect::<Vec<_>>()
                .into_boxed_slice(),
            next: OnceLock::new(),
        }
    }
}

impl LiveAudio {
    fn new(sample_rate: u32, n_frames: Option<u64>, ticket: Option<LoadTicket>) -> Arc<Self> {
        let gate = ticket
            .map(|ticket| ticket.gate)
            .unwrap_or_else(PublishGate::new);
        if let Some(header) = n_frames.filter(|frames| *frames > 0) {
            let _ = gate.ensure_header(header);
        }
        Arc::new(Self {
            gate,
            slots: first_table(sample_rate, n_frames),
            extra: OnceLock::new(),
            #[cfg(test)]
            store_pause: StorePause::new(),
        })
    }

    fn handle(self: &Arc<Self>, sample_rate: u32) -> Audio {
        Audio {
            sample_rate,
            frames: Vec::new(),
            live: Some(Arc::clone(self)),
        }
    }

    #[cfg(test)]
    fn publish(&self, start: u64, frames: Vec<[f32; 2]>) {
        let _ = self.publish_for(start, frames, None);
    }

    /// Store `frames`, then commit the published count on this load's gate.
    ///
    /// A ticket that is already stale does not store. The commit fails when
    /// a newer accept has closed the gate, so that count never becomes the
    /// word the callback loads.
    fn publish_for(&self, start: u64, frames: Vec<[f32; 2]>, ticket: Option<&LoadTicket>) -> bool {
        if frames.is_empty() {
            return ticket.is_none_or(LoadTicket::current);
        }
        if ticket.is_some_and(|ticket| !ticket.current()) {
            return false;
        }
        let count = frames.len() as u64;
        let index = (start / CHUNK_FRAMES as u64) as usize;
        if self.slot(index).set(frames.into_boxed_slice()).is_err() {
            return false;
        }
        let Some(observed) = self.gate.observed_count(start + count) else {
            return false;
        };
        // After the word was loaded and before the compare-exchange. A close
        // in this gap changes the word, so the exchange fails and the count
        // the callback loads stays the one from before the accept.
        #[cfg(test)]
        self.store_pause.pause();
        self.gate.cas_count(observed, start + count)
    }

    #[cfg(test)]
    fn finish(&self, total: u64) {
        let _ = self.finish_for(total, None);
    }

    /// Record the real length on this load's gate.
    ///
    /// A finish that loses to a newer accept does not change the word, so the
    /// callback keeps the length that was stored before the close. That is
    /// the header, when the container stated one.
    fn finish_for(&self, total: u64, ticket: Option<&LoadTicket>) -> bool {
        if ticket.is_some_and(|ticket| !ticket.current()) {
            return false;
        }
        let Some(observed) = self.gate.observed_length(total) else {
            return false;
        };
        #[cfg(test)]
        self.store_pause.pause();
        self.gate.cas_length(observed, total)
    }

    /// Published count the callback may play. One load of the gate word.
    fn observe_published(&self) -> u64 {
        self.gate.observe_count()
    }

    /// Length the callback may stop on. One load of the gate word.
    fn observe_end(&self) -> Option<u64> {
        self.gate.observe_length()
    }

    fn slot(&self, index: usize) -> &OnceLock<Chunk> {
        if let Some(slot) = self.slots.get(index) {
            return slot;
        }
        extra_slot(
            self.extra.get_or_init(|| Box::new(Page::new())),
            index - self.slots.len(),
        )
    }

    fn chunk(&self, index: usize) -> Option<&[[f32; 2]]> {
        if let Some(slot) = self.slots.get(index) {
            return slot.get().map(|chunk| chunk.as_ref());
        }
        let page = self.extra.get()?;
        read_extra(page, index - self.slots.len())
    }

    fn sample_at(&self, position: f64) -> [f32; 2] {
        let published = self.observe_published();
        if published == 0 || !position.is_finite() {
            return [0.0, 0.0];
        }
        if position <= 0.0 {
            return self.frame(0, published);
        }
        let index_f = position.floor();
        if index_f < 0.0 || index_f > u64::MAX as f64 {
            return [0.0, 0.0];
        }
        let index = index_f as u64;
        if let Some(total) = self.resolved() {
            if total == 0 {
                return [0.0, 0.0];
            }
            let last = total - 1;
            if index >= last {
                return if last < published {
                    self.frame(last, published)
                } else {
                    [0.0, 0.0]
                };
            }
        }
        if index >= published {
            return [0.0, 0.0];
        }
        let here = self.frame(index, published);
        let fraction = (position - index_f) as f32;
        if fraction == 0.0 {
            return here;
        }
        let next = index + 1;
        if self.resolved().is_some_and(|total| next >= total) {
            return here;
        }
        if next >= published {
            return [0.0, 0.0];
        }
        lerp(here, self.frame(next, published), fraction)
    }

    /// Header length, or the count finish stored. Absent while both are still open.
    /// A finish stored after this load was replaced is not this length.
    fn resolved(&self) -> Option<u64> {
        self.observe_end()
    }

    fn frame(&self, index: u64, published: u64) -> [f32; 2] {
        if index >= published {
            return [0.0, 0.0];
        }
        let chunk_index = (index / CHUNK_FRAMES as u64) as usize;
        let offset = (index % CHUNK_FRAMES as u64) as usize;
        self.chunk(chunk_index)
            .and_then(|chunk| chunk.get(offset).copied())
            .unwrap_or([0.0, 0.0])
    }
}

fn first_table(sample_rate: u32, n_frames: Option<u64>) -> Box<[OnceLock<Chunk>]> {
    // Thirty minutes at the file's rate. Past that, pages chain on.
    let cap = u64::from(sample_rate.max(1)).saturating_mul(30 * 60);
    let frames = n_frames.unwrap_or(cap).min(cap).max(1);
    let count = ((frames as usize).saturating_add(CHUNK_FRAMES - 1) / CHUNK_FRAMES).max(1);
    std::iter::repeat_with(OnceLock::new)
        .take(count)
        .collect::<Vec<_>>()
        .into_boxed_slice()
}

fn extra_slot(page: &Page, rest: usize) -> &OnceLock<Chunk> {
    if rest < PAGE_SLOTS {
        &page.slots[rest]
    } else {
        extra_slot(
            page.next.get_or_init(|| Box::new(Page::new())),
            rest - PAGE_SLOTS,
        )
    }
}

fn read_extra(page: &Page, rest: usize) -> Option<&[[f32; 2]]> {
    if rest < PAGE_SLOTS {
        page.slots.get(rest)?.get().map(|chunk| chunk.as_ref())
    } else {
        read_extra(page.next.get()?, rest - PAGE_SLOTS)
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Seek, SeekFrom};
    use std::sync::atomic::{AtomicBool, AtomicUsize};
    use std::sync::{Condvar, Mutex};

    use super::*;

    #[test]
    fn the_first_sound_is_the_first_frame_at_the_level_on_either_channel() {
        let mut frames = vec![[0.0005, -0.0005]; 1_000];
        frames[700] = [0.0, -0.002];
        let audio = Audio::from_frames(48_000, frames);
        assert_eq!(audio.first_above(0.001, 0, 1_000), (Some(700), 700));
        assert_eq!(audio.first_above(0.001, 0, 500), (None, 500));
        assert_eq!(audio.first_above(0.01, 0, 5_000), (None, 1_000));
    }

    #[test]
    fn the_first_sound_search_stops_at_the_published_frames_and_resumes() {
        let chunk = CHUNK_FRAMES as u64;
        let live = LiveAudio::new(48_000, Some(chunk * 2), None);
        live.publish(0, vec![[0.0, 0.0]; CHUNK_FRAMES]);
        let audio = live.handle(48_000);
        assert_eq!(audio.first_above(0.001, 0, chunk * 2), (None, chunk));
        let mut rest = vec![[0.0, 0.0]; CHUNK_FRAMES];
        rest[30] = [0.5, 0.5];
        live.publish(chunk, rest);
        assert_eq!(
            audio.first_above(0.001, chunk, chunk * 2),
            (Some(chunk + 30), chunk + 30)
        );
    }

    #[test]
    fn a_frame_past_the_published_chunk_is_silence() {
        let live = LiveAudio::new(48_000, Some(100), None);
        live.publish(0, vec![[0.25, -0.5]; 8]);
        let audio = live.handle(48_000);
        assert_eq!(audio.sample_at(0.0), [0.25, -0.5]);
        assert_eq!(audio.sample_at(7.0), [0.25, -0.5]);
        // The next frame is not published. Silence, not a blend toward it.
        assert_eq!(audio.sample_at(7.5), [0.0, 0.0]);
        assert_eq!(audio.sample_at(8.0), [0.0, 0.0]);
        assert_eq!(audio.duration_frames(), 100.0);
        assert_eq!(audio.published_frames(), 8);
        assert!(audio.is_playable());
    }

    #[test]
    fn a_finished_buffer_still_interpolates() {
        let audio = Audio::from_frames(48_000, vec![[0.0, 0.0], [1.0, -1.0]]);
        assert_eq!(audio.sample_at(0.5), [0.5, -0.5]);
        assert_eq!(audio.sample_at(4.0), [1.0, -1.0]);
        assert_eq!(audio.published_frames(), 2);
    }

    /// The start of a file is rendered while the worker is blocked on the
    /// rest. The early samples match the file. The callback does not wait.
    #[test]
    fn the_start_plays_while_later_audio_is_still_unpublished() {
        use std::time::{Duration, Instant};

        use crate::command::Command;
        use crate::deck::Deck;

        let rate = 48_000;
        let total = (CHUNK_FRAMES * 4) as u32;
        let mut samples = Vec::with_capacity(total as usize);
        for i in 0..total {
            let value =
                (2.0 * std::f64::consts::PI * 440.0 * i as f64 / f64::from(rate)).sin() as f32;
            samples.push([value, value]);
        }
        let bytes = pcm16(&Audio::from_frames(rate, samples));
        let full = decode(&bytes).expect("wav should decode");
        // One packet past the first chunk is enough to publish it, and not
        // enough to publish the next. WAV packets are at most 1152 frames.
        let allow = 44 + (CHUNK_FRAMES + 1152) * 4;
        assert!(
            allow < bytes.len(),
            "the gate must stop before the file ends"
        );

        let gate = Arc::new(Hold {
            data: bytes,
            allow,
            pos: AtomicUsize::new(0),
            blocked: AtomicBool::new(false),
            release: AtomicBool::new(false),
            lock: Mutex::new(()),
            wake: Condvar::new(),
        });
        let (tx, rx) = std::sync::mpsc::channel();
        let worker_gate = Arc::clone(&gate);
        let worker = std::thread::spawn(move || {
            let ticket = LoadEpoch::new().accept();
            decode_streaming(Held { gate: worker_gate }, ticket, move |audio| {
                let _ = tx.send(audio);
            })
        });

        let audio = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("the first chunk was not published");
        let deadline = Instant::now() + Duration::from_secs(2);
        while !gate.blocked.load(Ordering::Acquire) {
            assert!(
                Instant::now() < deadline,
                "the worker never paused, so the rest of the file was already read"
            );
            std::thread::sleep(Duration::from_millis(1));
        }

        let published = audio.published_frames();
        assert!(published >= 256, "published {published}");
        assert!(
            (published as usize) < full.frames.len(),
            "published {published}, file {}",
            full.frames.len()
        );
        assert!(
            gate.pos.load(Ordering::Acquire) < gate.data.len(),
            "the worker read the whole file"
        );
        assert!(
            (published as f64) < audio.duration_frames(),
            "duration {}",
            audio.duration_frames()
        );
        let view = audio.clone();
        let (rendered_tx, rendered_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut deck = Deck::new();
            deck.load(audio);
            deck.play();
            let mut start = vec![[0.0; 2]; 256];
            deck.process(&mut start, rate);
            deck.apply(Command::SeekFrames(published as f64 + 32.0));
            let mut missed = vec![[0.0; 2]; 32];
            deck.process(&mut missed, rate);
            let _ = rendered_tx.send((start, missed, deck.is_playing()));
        });
        let (start, missed, playing) = rendered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("the callback waited for a chunk that was not published");

        assert_eq!(&start[..], &full.frames[..256]);
        assert!(
            missed.iter().all(|frame| *frame == [0.0, 0.0]),
            "a missing chunk should be silence"
        );
        assert!(
            playing,
            "the header length is the whole file, so the first chunk is not the end"
        );
        assert!(gate.blocked.load(Ordering::Acquire));
        assert_eq!(view.published_frames(), published);

        {
            let _guard = gate.lock.lock().unwrap();
            gate.release.store(true, Ordering::Release);
            gate.wake.notify_all();
        }
        worker.join().unwrap().expect("decode");
    }

    /// A WAV header states the length, so the other test never reaches the
    /// window where finish is what makes the file finite. Here the length
    /// stays open until finish. Silence past the published audio is not the
    /// end: the deck is still playing, and a later chunk is heard.
    #[test]
    fn an_unknown_length_keeps_playing_until_finish() {
        use std::time::Duration;

        use crate::deck::Deck;

        let rate = 48_000;
        let total = CHUNK_FRAMES * 2 + 64;
        let mut samples = Vec::with_capacity(total);
        for i in 0..total {
            let value =
                (2.0 * std::f64::consts::PI * 440.0 * i as f64 / f64::from(rate)).sin() as f32;
            samples.push([value, value]);
        }
        let live = LiveAudio::new(rate, None, None);
        live.publish(0, samples[..CHUNK_FRAMES].to_vec());
        let audio = live.handle(rate);
        assert_eq!(audio.published_frames(), CHUNK_FRAMES as u64);
        assert_eq!(
            audio.duration_frames(),
            0.0,
            "an open length is not the published count"
        );

        let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
        let (gap_tx, gap_rx) = std::sync::mpsc::channel();
        let (later_tx, later_rx) = std::sync::mpsc::channel();
        let (end_tx, end_rx) = std::sync::mpsc::channel();
        let played = audio.clone();
        std::thread::spawn(move || {
            let mut deck = Deck::new();
            deck.load(played);
            deck.play();
            let mut start = vec![[0.0; 2]; 256];
            deck.process(&mut start, rate);
            let mut through = vec![[0.0; 2]; CHUNK_FRAMES - 256];
            deck.process(&mut through, rate);
            let mut gap = vec![[0.0; 2]; 32];
            deck.process(&mut gap, rate);
            let _ = gap_tx.send((start, gap, deck.is_playing(), deck.position_frames()));
            if go_rx.recv().is_err() {
                return;
            }
            let mut later = vec![[0.0; 2]; GAP_FADE_FRAMES + 64];
            deck.process(&mut later, rate);
            let _ = later_tx.send((later, deck.is_playing(), deck.position_frames()));
            if go_rx.recv().is_err() {
                return;
            }
            let mut rest = vec![[0.0; 2]; CHUNK_FRAMES];
            deck.process(&mut rest, rate);
            let _ = end_tx.send((deck.is_playing(), deck.position_frames()));
        });

        let (start, gap, playing, position) = gap_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("the callback waited for audio that was not published");
        assert_eq!(&start[..], &samples[..256]);
        assert!(
            gap.iter().all(|frame| *frame == [0.0, 0.0]),
            "a frame past the published count is silence"
        );
        assert!(playing, "silence past the published audio is not the end");
        assert!(
            (position - (CHUNK_FRAMES as f64 + 32.0)).abs() < 1e-6,
            "position {position}"
        );

        live.publish(
            CHUNK_FRAMES as u64,
            samples[CHUNK_FRAMES..CHUNK_FRAMES * 2].to_vec(),
        );
        go_tx.send(()).expect("render thread ended early");
        let (later, playing_later, position_later) = later_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("the later chunk was not rendered");
        let from = CHUNK_FRAMES + 32;
        let fade = GAP_FADE_FRAMES;
        for (index, frame) in later.iter().enumerate() {
            let raw = samples[from + index];
            // The playhead was in the gap. The new frames ramp back in, then
            // match the file once the envelope is open.
            let gain = ((index + 1) as f32 / fade as f32).min(1.0);
            let want = [raw[0] * gain, raw[1] * gain];
            assert!(
                (frame[0] - want[0]).abs() < 1e-5 && (frame[1] - want[1]).abs() < 1e-5,
                "frame {index}: {frame:?} != {want:?}"
            );
        }
        assert!(
            later[fade..].iter().any(|frame| frame[0].abs() > 0.1),
            "the later chunk should be audible"
        );
        assert!(playing_later);
        assert!((position_later - (from + later.len()) as f64).abs() < 1e-6);
        assert_eq!(
            audio.duration_frames(),
            0.0,
            "another published chunk is still not the length"
        );

        live.finish(total as u64);
        assert_eq!(audio.duration_frames(), total as f64);
        go_tx.send(()).expect("render thread ended early");
        let (playing_at_end, position_at_end) = end_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("the deck did not reach the finished length");
        assert!(!playing_at_end);
        assert!((position_at_end - total as f64).abs() < 1e-6);
    }

    /// A commit that runs after the gate is closed is not a count or a length
    /// the callback loads, and a second read does not grow one. The read that
    /// matters runs while the commit does: joining the worker afterwards is
    /// not what keeps the late value out.
    #[test]
    fn a_late_commit_is_not_played_and_does_not_stick() {
        let epoch = LoadEpoch::new();
        let ticket = epoch.accept();
        let claimed = CHUNK_FRAMES as u64 * 4;
        let live = LiveAudio::new(48_000, Some(claimed), Some(ticket.clone()));
        let audio = live.handle(48_000);
        assert!(live.publish_for(0, vec![[0.2, 0.2]; 64], Some(&ticket)));
        assert_eq!(audio.published_frames(), 64);
        assert_eq!(audio.duration_frames(), claimed as f64);

        live.store_pause.arm(1);
        let _hold = Unpause(&live.store_pause);
        let publishing = Arc::clone(&live);
        let ticket_pub = ticket.clone();
        let worker = std::thread::spawn(move || {
            publishing.publish_for(
                CHUNK_FRAMES as u64,
                vec![[0.9, -0.9]; 64],
                Some(&ticket_pub),
            )
        });
        live.store_pause.wait_arrived(1);
        epoch.accept();

        let stop = Arc::new(AtomicBool::new(false));
        let stop_read = StopRead(Arc::clone(&stop));
        let stop_flag = Arc::clone(&stop);
        let watched = audio.clone();
        let reader = std::thread::spawn(move || {
            let late = |audio: &Audio| {
                audio.sample_at(CHUNK_FRAMES as f64) != [0.0, 0.0] || audio.published_frames() != 64
            };
            let mut seen = false;
            while !stop_flag.load(Ordering::Acquire) {
                seen |= late(&watched);
                std::hint::spin_loop();
            }
            seen | late(&watched)
        });
        live.store_pause.release_one();
        assert!(
            !worker.join().unwrap(),
            "a closed gate accepted the late chunk"
        );
        drop(stop_read);
        assert!(
            !reader.join().unwrap(),
            "a late chunk was what the callback played"
        );
        assert_eq!(audio.sample_at(CHUNK_FRAMES as f64), [0.0, 0.0]);
        assert_eq!(audio.published_frames(), 64);
        assert_eq!(audio.sample_at(CHUNK_FRAMES as f64), [0.0, 0.0]);
        assert_eq!(audio.published_frames(), 64);
        assert_eq!(audio.duration_frames(), claimed as f64);

        let epoch = LoadEpoch::new();
        let ticket = epoch.accept();
        let live = LiveAudio::new(48_000, Some(claimed), Some(ticket.clone()));
        let audio = live.handle(48_000);
        assert!(live.publish_for(0, vec![[0.2, 0.2]; 32], Some(&ticket)));
        live.store_pause.arm(1);
        let _hold = Unpause(&live.store_pause);
        let finishing = Arc::clone(&live);
        let ticket_fin = ticket.clone();
        let worker = std::thread::spawn(move || finishing.finish_for(32, Some(&ticket_fin)));
        live.store_pause.wait_arrived(1);
        epoch.accept();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_read = StopRead(Arc::clone(&stop));
        let stop_flag = Arc::clone(&stop);
        let watched = audio.clone();
        let reader = std::thread::spawn(move || {
            let late = |audio: &Audio| audio.duration_frames() != claimed as f64;
            let mut seen = false;
            while !stop_flag.load(Ordering::Acquire) {
                seen |= late(&watched);
                std::hint::spin_loop();
            }
            seen | late(&watched)
        });
        live.store_pause.release_one();
        assert!(
            !worker.join().unwrap(),
            "a closed gate accepted the late finish"
        );
        drop(stop_read);
        assert!(
            !reader.join().unwrap(),
            "a late finish was what the callback played"
        );
        assert_eq!(audio.duration_frames(), claimed as f64);
        assert_eq!(audio.duration_frames(), claimed as f64);
        assert_eq!(audio.published_frames(), 32);
    }

    /// The older offer is in the put-back compare. The callback takes that
    /// box and a newer load is written into the same allocation. The compare
    /// must not free it.
    #[test]
    fn a_put_back_does_not_free_a_reused_address() {
        let epoch = LoadEpoch::new();
        let older = epoch.accept();
        let slot = LoadSlot::new();
        slot.pause_before_swap.arm(1);
        slot.pause_before_put_back.arm(1);
        let _release_swap = Unpause(&slot.pause_before_swap);
        let _release_put_back = Unpause(&slot.pause_before_put_back);

        let older_drops = Arc::new(AtomicUsize::new(0));
        let survivor_drops = Arc::new(AtomicUsize::new(0));
        let older_file = Marked {
            id: 1,
            ticket: older,
            drops: Arc::clone(&older_drops),
        };

        std::thread::scope(|scope| {
            let worker = scope.spawn(|| {
                slot.offer(older_file, |item| &item.ticket);
            });
            slot.pause_before_swap.wait_arrived(1);

            let newer = epoch.accept();
            let newer_drops = Arc::new(AtomicUsize::new(0));
            slot.offer(
                Marked {
                    id: 2,
                    ticket: newer,
                    drops: Arc::clone(&newer_drops),
                },
                |item| &item.ticket,
            );

            slot.pause_before_swap.release_one();
            slot.pause_before_put_back.wait_arrived(1);

            let address = slot.occupant_address();
            let generation = slot.current.load(Ordering::Acquire);
            let survivor_ticket = epoch.accept();
            slot.reseat_current(Marked {
                id: 3,
                ticket: survivor_ticket,
                drops: Arc::clone(&survivor_drops),
            });
            assert_eq!(
                slot.occupant_address(),
                address,
                "the newer load has to occupy the freed box's address"
            );
            assert_ne!(
                slot.current.load(Ordering::Acquire),
                generation,
                "a new file at that address is a different generation"
            );

            slot.pause_before_put_back.release_one();
            worker.join().unwrap();

            assert_eq!(
                survivor_drops.load(Ordering::Acquire),
                0,
                "the put-back freed the reused box"
            );
            let waiting = slot.take().expect("the put-back dropped the newer load");
            assert_eq!(waiting.id, 3, "the put-back dropped the newer load");
            assert!(waiting.ticket.current());
            assert_eq!(survivor_drops.load(Ordering::Acquire), 0);
        });
    }

    struct Marked {
        id: u64,
        ticket: LoadTicket,
        drops: Arc<AtomicUsize>,
    }

    impl Drop for Marked {
        fn drop(&mut self) {
            self.drops.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// The deck plays the buffer the first worker is still writing. A newer
    /// load closes that gate before the next commit. The callback reads while
    /// that commit runs, and reads again after it. The late chunk and the late
    /// finish are not what it plays. The newer file is already waiting when
    /// the older offer arrives, and the deck plays that file.
    #[test]
    fn a_newer_load_wins_while_the_first_decode_is_still_unpublished() {
        use std::io::Cursor;
        use std::time::Duration;

        use crate::command::Command;
        use crate::deck::Deck;

        let rate = 48_000;
        let claimed = CHUNK_FRAMES * 4;
        let actual = CHUNK_FRAMES * 2;
        let mut samples = Vec::with_capacity(actual);
        for i in 0..actual {
            let value =
                (2.0 * std::f64::consts::PI * 440.0 * i as f64 / f64::from(rate)).sin() as f32;
            samples.push([value, value]);
        }
        assert!(
            samples[CHUNK_FRAMES][0].abs() > 0.1,
            "the late chunk has to be audible if it lands"
        );
        let honest = decode(&pcm16(&Audio::from_frames(rate, samples.clone()))).expect("wav");
        let bytes = wav_claiming(&samples, rate, claimed);
        let allow = 44 + (CHUNK_FRAMES + 1152) * 4;
        assert!(
            allow < bytes.len(),
            "the gate must stop before the file ends"
        );

        let Gated {
            gate,
            audio: audio1,
            ticket: first,
            epoch,
            worker,
        } = start_gated(bytes, allow);
        assert!(
            (audio1.published_frames() as usize) < actual,
            "the first file was already fully published"
        );
        let mut second_samples = Vec::with_capacity(CHUNK_FRAMES);
        for i in 0..CHUNK_FRAMES {
            let value = if i % 2 == 0 { 0.5f32 } else { -0.25 };
            second_samples.push([value, -value]);
        }
        let second_bytes = pcm16(&Audio::from_frames(rate, second_samples));
        let expected = decode(&second_bytes).expect("second wav");
        assert_ne!(&expected.frames[..64], &honest.frames[..64]);

        let mut deck = Deck::new();
        deck.load_latest(&first, audio1.clone())
            .expect("the first file is current");
        deck.play();
        let (start, _, _, elapsed) = render(&mut deck, None, 64, rate);
        assert!(
            elapsed < Duration::from_secs(1),
            "the callback took {elapsed:?}"
        );
        assert_eq!(&start[..], &honest.frames[..64]);

        let pause = &audio1.live.as_ref().expect("live").store_pause;
        pause.arm(1);
        let _unpause = Unpause(pause);
        release_hold(&gate);
        pause.wait_arrived(1);

        deck.apply(Command::SeekFrames(CHUNK_FRAMES as f64));
        let (gap, duration_before, playing, elapsed) = render_timed(&mut deck, 64, rate);
        assert!(
            elapsed < Duration::from_secs(1),
            "the callback waited for the first decode"
        );
        assert!(gap.iter().all(|frame| *frame == [0.0, 0.0]));
        assert!(playing);

        let newer = epoch.accept();
        let (second_tx, second_rx) = std::sync::mpsc::channel();
        let second_ticket = newer.clone();
        let second_worker = std::thread::spawn(move || {
            decode_streaming(Cursor::new(second_bytes), second_ticket, move |audio| {
                let _ = second_tx.send(audio);
            })
        });
        let audio2 = second_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("the newer file's first chunk was not published");
        second_worker
            .join()
            .unwrap()
            .expect("the newer file should decode");

        let slot = LoadSlot::new();
        slot.offer((audio2, newer.clone()), |item| &item.1);
        slot.offer((audio1.clone(), first.clone()), |item| &item.1);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_read = StopRead(Arc::clone(&stop));
        let stop_flag = Arc::clone(&stop);
        let watched = audio1.clone();
        let reader = std::thread::spawn(move || {
            let late = |audio: &Audio| {
                audio.sample_at(CHUNK_FRAMES as f64) != [0.0, 0.0]
                    || audio.published_frames() != CHUNK_FRAMES as u64
                    || audio.duration_frames() != duration_before
            };
            let mut seen = false;
            while !stop_flag.load(Ordering::Acquire) {
                seen |= late(&watched);
                std::hint::spin_loop();
            }
            seen | late(&watched)
        });
        pause.release_one();
        worker
            .join()
            .unwrap()
            .expect("the older decode should stop quietly");
        drop(stop_read);
        assert!(
            !reader.join().unwrap(),
            "a late chunk from the first decode changed what the callback reads"
        );

        let (late, duration_after, playing_after, _) = render_timed(&mut deck, 64, rate);
        let (late_again, duration_again, _, _) = render_timed(&mut deck, 64, rate);
        assert!(
            late.iter().all(|frame| *frame == [0.0, 0.0]),
            "a late chunk from the first decode changed what the callback reads"
        );
        assert!(
            late_again.iter().all(|frame| *frame == [0.0, 0.0]),
            "a late chunk from the first decode changed what the callback reads"
        );
        assert_eq!(
            duration_after, duration_before,
            "a late finish from the first decode changed what the callback reads"
        );
        assert_eq!(
            duration_again, duration_before,
            "a late finish from the first decode changed what the callback reads"
        );
        assert!(playing_after);

        let waiting = slot.take().expect("an older offer dropped the newer file");
        assert!(waiting.1.current(), "an older offer dropped the newer file");
        deck.load_latest(&waiting.1, waiting.0)
            .expect("the newer file should install");
        deck.play();
        let (heard, _, _, _) = render(&mut deck, Some(0.0), 64, rate);
        assert_eq!(
            &heard[..],
            &expected.frames[..64],
            "the deck is not playing the newer file"
        );

        let finish_at = (CHUNK_FRAMES * 2) as f64;
        let Gated {
            gate,
            audio,
            ticket,
            epoch,
            worker,
        } = start_gated(wav_claiming(&samples, rate, claimed), allow);
        let mut deck = Deck::new();
        deck.load_latest(&ticket, audio.clone())
            .expect("the file is current");
        deck.play();
        let pause = &audio.live.as_ref().expect("live").store_pause;
        pause.arm(2);
        let _unpause = Unpause(pause);
        release_hold(&gate);
        pause.wait_arrived(1);
        pause.release_one();
        pause.wait_arrived(2);
        let open = deck.duration_frames();
        assert_ne!(
            open, finish_at,
            "finishing at the decoded length would not move duration"
        );
        let (before, _, playing, elapsed) = render(&mut deck, Some(finish_at), 64, rate);
        assert!(
            elapsed < Duration::from_secs(1),
            "the callback took {elapsed:?}"
        );
        assert!(playing);
        assert_eq!(deck.duration_frames(), open);
        epoch.accept();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_read = StopRead(Arc::clone(&stop));
        let stop_flag = Arc::clone(&stop);
        let watched = audio.clone();
        let reader = std::thread::spawn(move || {
            let late = |audio: &Audio| audio.duration_frames() != open;
            let mut seen = false;
            while !stop_flag.load(Ordering::Acquire) {
                seen |= late(&watched);
                std::hint::spin_loop();
            }
            seen | late(&watched)
        });
        pause.release_one();
        worker.join().unwrap().expect("the decode should stop");
        drop(stop_read);
        assert!(
            !reader.join().unwrap(),
            "a late finish from the first decode changed what the callback reads"
        );
        let (after, duration, playing, _) = render_timed(&mut deck, 64, rate);
        let (after_again, duration_again, playing_again, _) = render_timed(&mut deck, 64, rate);
        assert_eq!(
            duration, open,
            "a late finish from the first decode changed what the callback reads"
        );
        assert_eq!(
            duration_again, open,
            "a late finish from the first decode changed what the callback reads"
        );
        assert!(
            playing,
            "a late finish from the first decode changed what the callback reads"
        );
        assert!(playing_again);
        assert_eq!(after, before);
        assert_eq!(after_again, before);
    }

    fn render(
        deck: &mut crate::deck::Deck,
        at: Option<f64>,
        frames: usize,
        rate: u32,
    ) -> (Vec<[f32; 2]>, f64, bool, std::time::Duration) {
        use crate::command::Command;

        if let Some(at) = at {
            deck.apply(Command::SeekFrames(at));
        }
        render_timed(deck, frames, rate)
    }

    /// The worker is parked on its own pause. The callback does not take that
    /// pause, so this returns while the worker is still inside the store.
    fn render_timed(
        deck: &mut crate::deck::Deck,
        frames: usize,
        rate: u32,
    ) -> (Vec<[f32; 2]>, f64, bool, std::time::Duration) {
        use std::time::Instant;

        let mut samples = vec![[0.0; 2]; frames];
        let began = Instant::now();
        deck.process(&mut samples, rate);
        (
            samples,
            deck.duration_frames(),
            deck.is_playing(),
            began.elapsed(),
        )
    }

    struct Gated {
        gate: Arc<Hold>,
        audio: Audio,
        ticket: LoadTicket,
        epoch: Arc<LoadEpoch>,
        worker: std::thread::JoinHandle<Result<(), DecodeError>>,
    }

    fn start_gated(bytes: Vec<u8>, allow: usize) -> Gated {
        use std::time::{Duration, Instant};

        let gate = Arc::new(Hold {
            data: bytes,
            allow,
            pos: AtomicUsize::new(0),
            blocked: AtomicBool::new(false),
            release: AtomicBool::new(false),
            lock: Mutex::new(()),
            wake: Condvar::new(),
        });
        let epoch = LoadEpoch::new();
        let ticket = epoch.accept();
        let (tx, rx) = std::sync::mpsc::channel();
        let worker_gate = Arc::clone(&gate);
        let worker_ticket = ticket.clone();
        let worker = std::thread::spawn(move || {
            decode_streaming(Held { gate: worker_gate }, worker_ticket, move |audio| {
                let _ = tx.send(audio);
            })
        });
        let audio = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("the first chunk was not published");
        let deadline = Instant::now() + Duration::from_secs(2);
        while !gate.blocked.load(Ordering::Acquire) {
            assert!(
                Instant::now() < deadline,
                "the worker never paused, so the rest of the file was already read"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        Gated {
            gate,
            audio,
            ticket,
            epoch,
            worker,
        }
    }

    fn release_hold(gate: &Hold) {
        let _guard = gate.lock.lock().unwrap();
        gate.release.store(true, Ordering::Release);
        gate.wake.notify_all();
    }

    /// Releases a parked store if the test fails before it does.
    struct Unpause<'a>(&'a StorePause);

    /// Stops a spinning reader if the test fails while it is running.
    struct StopRead(Arc<AtomicBool>);

    impl Drop for StopRead {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Release);
        }
    }

    impl Drop for Unpause<'_> {
        fn drop(&mut self) {
            self.0.release_one();
        }
    }

    /// Silent mono MPEG-1 Layer III frames at 128 kb/s and 44.1 kHz, 1152
    /// samples each. The frames in `broken` point their bit reservoir 511
    /// bytes back, which at the start of the stream is before the file.
    fn silent_mp3(count: usize, broken: &[usize]) -> Vec<u8> {
        const FRAME_BYTES: usize = 417;
        let mut bytes = Vec::with_capacity(count * FRAME_BYTES);
        for index in 0..count {
            let mut frame = vec![0u8; FRAME_BYTES];
            frame[..4].copy_from_slice(&[0xFF, 0xFB, 0x90, 0xC0]);
            if broken.contains(&index) {
                // Granule 0 claims 4095 bits of main data, past the 396
                // bytes the frame holds, so granule 1 starts outside it.
                frame[6] = 0x3F;
                frame[7] = 0xFC;
            }
            bytes.extend_from_slice(&frame);
        }
        bytes
    }

    #[test]
    fn an_mp3_frame_that_cannot_be_decoded_keeps_its_length_as_silence() {
        let whole = decode(&silent_mp3(40, &[])).expect("mp3");
        assert_eq!(whole.sample_rate, 44_100);
        assert_eq!(whole.frames.len(), 40 * 1_152);

        let broken = decode(&silent_mp3(40, &[0])).expect("mp3 with a broken lead-in");
        assert_eq!(broken.frames.len(), whole.frames.len(), "the timeline moved");
        assert!(broken.frames.iter().all(|frame| *frame == [0.0, 0.0]));

        // A lead-in longer than any real one seen still keeps its length.
        let lead_in: Vec<usize> = (0..120).collect();
        let long = decode(&silent_mp3(400, &lead_in)).expect("mp3 with a long lead-in");
        assert_eq!(long.frames.len(), 400 * 1_152);
    }

    /// One second of a 440 Hz sine at 44.1 kHz, AAC in an MP4 container,
    /// made with `ffmpeg -f lavfi -i sine=frequency=440:duration=1 -ac 2 -c:a aac`.
    const SINE_M4A: &[u8] = include_bytes!("testdata/sine-440.m4a");

    #[test]
    fn an_aac_file_in_an_mp4_container_decodes_at_its_pitch() {
        let audio = decode(SINE_M4A).expect("m4a");
        assert_eq!(audio.sample_rate, 44_100);
        // The encoder adds up to three 1024-sample blocks of priming and padding.
        let length = audio.frames.len();
        assert!((44_100..44_100 + 3 * 1_024).contains(&length), "{length} frames");
        let middle = &audio.frames[11_025..33_075];
        let crossings = middle
            .windows(2)
            .filter(|pair| pair[0][0] < 0.0 && pair[1][0] >= 0.0)
            .count();
        let hz = crossings as f64 / (middle.len() as f64 / 44_100.0);
        assert!((hz - 440.0).abs() < 3.0, "{hz} Hz");
        let peak = middle.iter().map(|frame| frame[0].abs()).fold(0.0, f32::max);
        assert!(peak > 0.05, "peak {peak}");
    }

    #[test]
    fn a_stream_that_mostly_fails_is_refused() {
        let all: Vec<usize> = (0..400).filter(|index| index % 10 != 0).collect();
        assert!(decode(&silent_mp3(400, &all)).is_err());
    }

    /// A WAV whose header states `claimed` frames and whose bytes stop sooner,
    /// so a finish stores a shorter length than the header.
    fn wav_claiming(frames: &[[f32; 2]], rate: u32, claimed: usize) -> Vec<u8> {
        let mut data = Vec::with_capacity(frames.len() * 4);
        for frame in frames {
            for sample in frame {
                let scaled = (sample.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16;
                data.extend_from_slice(&scaled.to_le_bytes());
            }
        }
        let data_len = (claimed * 4) as u32;
        let mut out = Vec::with_capacity(44 + data.len());
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_len).to_le_bytes());
        out.extend_from_slice(b"WAVE");
        out.extend_from_slice(b"fmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&rate.to_le_bytes());
        out.extend_from_slice(&(rate * 4).to_le_bytes());
        out.extend_from_slice(&4u16.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_len.to_le_bytes());
        out.extend_from_slice(&data);
        out
    }

    #[test]
    fn a_seek_past_published_audio_does_not_end_an_open_file() {
        use crate::command::Command;
        use crate::deck::Deck;

        let live = LiveAudio::new(48_000, None, None);
        live.publish(0, vec![[0.25, -0.5]; CHUNK_FRAMES]);
        let mut deck = Deck::new();
        deck.load(live.handle(48_000));
        deck.play();
        deck.apply(Command::SeekFrames(CHUNK_FRAMES as f64 + 32.0));
        assert!(
            (deck.position_frames() - (CHUNK_FRAMES as f64 + 32.0)).abs() < 1e-9,
            "seek clamped to {}",
            deck.position_frames()
        );
        let mut missed = vec![[0.0; 2]; 16];
        deck.process(&mut missed, 48_000);
        assert!(missed.iter().all(|frame| *frame == [0.0, 0.0]));
        assert!(deck.is_playing());
    }

    /// Unity tempo stays on the linear reader, key lock or not. The samples
    /// decay across the unpublished edge, the callback returns while the
    /// next chunk is still missing, and the return ramps back up.
    #[test]
    fn an_unpublished_chunk_fades_instead_of_stepping() {
        use std::time::{Duration, Instant};

        use crate::command::Command;
        use crate::deck::Deck;

        let rate = 48_000;
        let level = [0.5f32, -0.25];
        let live = LiveAudio::new(rate, None, None);
        live.publish(0, vec![level; CHUNK_FRAMES]);
        let audio = live.handle(rate);
        let mut deck = Deck::new();
        deck.load(audio.clone());
        deck.set_key_lock(true);
        deck.set_tempo(1.0);
        deck.play();

        deck.apply(Command::SeekFrames(64.0));
        let mut inside = vec![[0.0; 2]; 64];
        deck.process(&mut inside, rate);
        assert_eq!(
            inside,
            vec![level; 64],
            "audio that was already published should not fade"
        );

        let fade = GAP_FADE_FRAMES;
        deck.apply(Command::SeekFrames(CHUNK_FRAMES as f64 - fade as f64));
        let mut across = vec![[0.0; 2]; fade + 16];
        let began = Instant::now();
        deck.process(&mut across, rate);
        let elapsed = began.elapsed();
        assert!(
            elapsed < Duration::from_millis(500),
            "the callback waited for the next chunk: {elapsed:?}"
        );
        assert_eq!(audio.published_frames(), CHUNK_FRAMES as u64);
        assert!(deck.is_playing(), "the open length is not the gap");
        for (index, frame) in across.iter().enumerate() {
            let gain = if index < fade {
                (fade - index) as f32 / fade as f32
            } else {
                0.0
            };
            let want = [level[0] * gain, level[1] * gain];
            assert_eq!(*frame, want, "frame {index} stepped");
        }
        assert_eq!(across[0], level);
        assert_ne!(across[fade - 1], [0.0, 0.0]);
        assert_eq!(across[fade], [0.0, 0.0]);

        let mut held = vec![[0.0; 2]; 8];
        let began = Instant::now();
        deck.process(&mut held, rate);
        assert!(
            began.elapsed() < Duration::from_millis(500),
            "the callback waited while the later chunk was unpublished"
        );
        assert!(held.iter().all(|frame| *frame == [0.0, 0.0]));
        assert_eq!(audio.published_frames(), CHUNK_FRAMES as u64);

        live.publish(CHUNK_FRAMES as u64, vec![level; CHUNK_FRAMES]);
        let mut back = vec![[0.0; 2]; fade + 32];
        deck.process(&mut back, rate);
        for (index, frame) in back.iter().enumerate() {
            let gain = ((index + 1) as f32 / fade as f32).min(1.0);
            let want = [level[0] * gain, level[1] * gain];
            assert_eq!(*frame, want, "return frame {index} stepped");
        }
        let mut steady = vec![[0.0; 2]; 64];
        deck.process(&mut steady, rate);
        assert_eq!(
            steady,
            vec![level; 64],
            "the ramp should be over once the playhead is inside published audio"
        );
    }

    /// The stretcher reads ahead of the playhead. The same edge still decays
    /// and comes back, instead of stepping, when key lock is what is playing.
    #[test]
    fn an_unpublished_chunk_fades_with_key_lock() {
        use crate::deck::Deck;

        let rate = 48_000;
        let level = 0.8f32;
        let frame = [level, -level];
        let live = LiveAudio::new(rate, None, None);
        live.publish(0, vec![frame; CHUNK_FRAMES]);
        let mut deck = Deck::new();
        deck.load(live.handle(rate));
        deck.set_key_lock(true);
        deck.set_tempo(2.0);
        deck.play();

        let mut inside = vec![[0.0; 2]; 2_048];
        deck.process(&mut inside, rate);
        for sample in &inside[1_024..] {
            assert!(
                (sample[0] - level).abs() < 0.02 && (sample[1] + level).abs() < 0.02,
                "key lock faded audio that was already published: {sample:?}"
            );
        }

        let mut across = vec![[0.0; 2]; 8_000];
        deck.process(&mut across, rate);
        assert!(deck.position_frames() > CHUNK_FRAMES as f64);
        assert!(deck.is_playing());
        let early = peak(&across[..1_000]);
        assert!(early > 0.7, "the stretch dropped out early, peak {early}");
        let tail = &across[across.len() - 256..];
        assert!(
            tail.iter()
                .all(|sample| sample[0].abs() < 0.02 && sample[1].abs() < 0.02),
            "the gap should be silence, last {:?}",
            tail.last()
        );
        let (max_step, at) = max_adjacent(&across);
        assert!(
            max_step < 0.05,
            "key lock stepped into the gap, max step {max_step} at {at}, around {:?}",
            &across[at.saturating_sub(2)..(at + 3).min(across.len())]
        );

        live.publish(CHUNK_FRAMES as u64, vec![frame; CHUNK_FRAMES]);
        let mut back = vec![[0.0; 2]; 2_048];
        deck.process(&mut back, rate);
        assert!(
            back[0][0].abs() < 0.15,
            "the return stepped up to {}",
            back[0][0]
        );
        let arrived = peak(&back[back.len() / 2..]);
        assert!(
            arrived > 0.6,
            "key lock did not come back in, peak {arrived}"
        );
        let (max_step, at) = max_adjacent(&back);
        assert!(
            max_step < 0.05,
            "key lock stepped back in, max step {max_step} at {at}, around {:?}",
            &back[at.saturating_sub(2)..(at + 3).min(back.len())]
        );
    }

    /// The stretcher reads about a window ahead of the playhead. Publishing
    /// the next chunk while that lookahead has already seen the hole, and
    /// the overlap is still full, must not duck the level. Unity tempo stays
    /// on the linear reader and holds the constant.
    #[test]
    fn key_lock_does_not_duck_full_audio_when_the_next_chunk_arrives() {
        use crate::deck::Deck;

        let rate = 48_000;
        let level = 0.8f32;
        let frame = [level, -level];
        let publish_at = 15_488.0;

        let mut linear = Deck::new();
        let live = LiveAudio::new(rate, None, None);
        live.publish(0, vec![frame; CHUNK_FRAMES]);
        linear.load(live.handle(rate));
        linear.set_key_lock(true);
        linear.set_tempo(1.0);
        linear.play();
        let mut before = vec![[0.0; 2]; publish_at as usize];
        linear.process(&mut before, rate);
        assert!((linear.position_frames() - publish_at).abs() < 1e-6);
        assert_eq!(before.last().copied(), Some(frame));
        live.publish(CHUNK_FRAMES as u64, vec![frame; CHUNK_FRAMES]);
        let mut after = vec![[0.0; 2]; 2_048];
        linear.process(&mut after, rate);
        assert_eq!(
            after,
            vec![frame; after.len()],
            "unity tempo ducked audio that was already published"
        );

        let mut deck = Deck::new();
        let live = LiveAudio::new(rate, None, None);
        live.publish(0, vec![frame; CHUNK_FRAMES]);
        deck.load(live.handle(rate));
        deck.set_key_lock(true);
        deck.set_tempo(2.0);
        deck.play();
        let until = (publish_at / 2.0) as usize;
        let mut before = vec![[0.0; 2]; until];
        deck.process(&mut before, rate);
        assert!((deck.position_frames() - publish_at).abs() < 1e-6);
        let held = before.last().copied().unwrap();
        assert!(
            (held[0] - level).abs() < 0.02 && (held[1] + level).abs() < 0.02,
            "the overlap should still be full when the chunk arrives, got {held:?}"
        );
        live.publish(CHUNK_FRAMES as u64, vec![frame; CHUNK_FRAMES]);
        let mut after = vec![[0.0; 2]; 1_024];
        deck.process(&mut after, rate);
        let mut previous = held[0];
        for (index, sample) in after.iter().enumerate() {
            let playhead = publish_at + 2.0 * index as f64;
            let step = (previous - sample[0]).abs();
            assert!(
                step < 0.02,
                "key lock stepped at source {playhead}: {previous} -> {} (step {step})",
                sample[0]
            );
            assert!(
                (sample[0] - level).abs() < 0.05 && (sample[1] + level).abs() < 0.05,
                "key lock ducked full audio at source {playhead}: {sample:?}"
            );
            previous = sample[0];
        }
    }

    /// The playhead can be inside the 128-frame window while the key-lock
    /// overlap is still full. Publishing there must not multiply that hop by
    /// the playhead gain. The linear reader has already faded, and it rises
    /// without a step.
    #[test]
    fn key_lock_does_not_duck_inside_the_fade_window() {
        use crate::deck::Deck;

        let rate = 48_000;
        let level = 0.8f32;
        let frame = [level, -level];
        let publish_at = 16_300.0;

        let mut linear = Deck::new();
        let live = LiveAudio::new(rate, None, None);
        live.publish(0, vec![frame; CHUNK_FRAMES]);
        linear.load(live.handle(rate));
        linear.set_key_lock(true);
        linear.set_tempo(1.0);
        linear.play();
        let mut before = vec![[0.0; 2]; publish_at as usize];
        linear.process(&mut before, rate);
        assert!((linear.position_frames() - publish_at).abs() < 1e-6);
        let faded = before.last().copied().unwrap()[0];
        assert!(
            (faded - 0.53125).abs() < 0.001,
            "the linear reader should already be inside the window, got {faded}"
        );
        live.publish(CHUNK_FRAMES as u64, vec![frame; CHUNK_FRAMES]);
        let mut back = vec![[0.0; 2]; 256];
        linear.process(&mut back, rate);
        let mut previous = faded;
        let mut max_step = 0.0f32;
        for sample in &back {
            max_step = max_step.max((previous - sample[0]).abs());
            previous = sample[0];
        }
        assert!(max_step < 0.01, "the linear return stepped by {max_step}");
        let end = back.last().copied().unwrap();
        assert!(
            (end[0] - level).abs() < 0.001 && (end[1] + level).abs() < 0.001,
            "the linear return should finish at full level, got {end:?}"
        );

        let mut deck = Deck::new();
        let live = LiveAudio::new(rate, None, None);
        live.publish(0, vec![frame; CHUNK_FRAMES]);
        deck.load(live.handle(rate));
        deck.set_key_lock(true);
        deck.set_tempo(2.0);
        deck.play();
        let until = (publish_at / 2.0) as usize;
        let mut before = vec![[0.0; 2]; until];
        deck.process(&mut before, rate);
        assert!((deck.position_frames() - publish_at).abs() < 1e-6);
        let held = before.last().copied().unwrap();
        assert!(
            (held[0] - level).abs() < 0.02 && (held[1] + level).abs() < 0.02,
            "the overlap should still be full inside the window, got {held:?}"
        );
        live.publish(CHUNK_FRAMES as u64, vec![frame; CHUNK_FRAMES]);
        let mut after = vec![[0.0; 2]; 768];
        deck.process(&mut after, rate);
        assert_no_duck(&after, held[0], publish_at, 2.0, level);

        let mut stepped = Deck::new();
        let live = LiveAudio::new(rate, None, None);
        live.publish(0, vec![frame; CHUNK_FRAMES]);
        stepped.load(live.handle(rate));
        stepped.set_key_lock(true);
        stepped.set_tempo(2.0);
        stepped.play();
        let mut previous = level;
        let mut at_edge = None;
        while stepped.position_frames() < publish_at {
            let mut callback = vec![[0.0; 2]; 64];
            let start = stepped.position_frames();
            stepped.process(&mut callback, rate);
            for (index, sample) in callback.iter().enumerate() {
                let playhead = start + 2.0 * index as f64;
                let step = (previous - sample[0]).abs();
                assert!(
                    step < 0.02,
                    "key lock stepped before the chunk, at source {playhead}: {previous} -> {} (step {step})",
                    sample[0]
                );
                previous = sample[0];
            }
            at_edge = Some((stepped.position_frames(), previous));
        }
        let (boundary, held) = at_edge.unwrap();
        assert!(
            (boundary - CHUNK_FRAMES as f64).abs() < 1e-6,
            "the callback should land on the chunk edge, at {boundary}"
        );
        assert!(
            (held - level).abs() < 0.02,
            "the overlap should still be full at the callback boundary, got {held}"
        );
        live.publish(CHUNK_FRAMES as u64, vec![frame; CHUNK_FRAMES]);
        let mut heard = Vec::new();
        for _ in 0..12 {
            let mut callback = vec![[0.0; 2]; 64];
            stepped.process(&mut callback, rate);
            heard.extend(callback);
        }
        assert_no_duck(&heard, held, boundary, 2.0, level);
    }

    fn assert_no_duck(frames: &[[f32; 2]], mut previous: f32, origin: f64, step: f64, level: f32) {
        for (index, sample) in frames.iter().enumerate() {
            let playhead = origin + step * index as f64;
            let jump = (previous - sample[0]).abs();
            assert!(
                jump < 0.02,
                "key lock stepped at source {playhead}: {previous} -> {} (step {jump})",
                sample[0]
            );
            assert!(
                (sample[0] - level).abs() < 0.05 && (sample[1] + level).abs() < 0.05,
                "key lock ducked full audio at source {playhead}: {sample:?}"
            );
            previous = sample[0];
        }
    }

    /// A newer load closed the gate. The fade must not ramp the old decode's
    /// next chunk in: if that chunk becomes what the callback reads, these
    /// samples are not silence.
    #[test]
    fn a_replaced_decode_does_not_fade_its_late_chunk_in() {
        use crate::command::Command;
        use crate::deck::Deck;

        let rate = 48_000;
        let epoch = LoadEpoch::new();
        let ticket = epoch.accept();
        let live = LiveAudio::new(rate, None, Some(ticket.clone()));
        let level = [0.5f32, -0.25];
        assert!(live.publish_for(0, vec![level; CHUNK_FRAMES], Some(&ticket)));
        let mut deck = Deck::new();
        deck.load_latest(&ticket, live.handle(rate))
            .expect("the file is current");
        deck.play();
        deck.apply(Command::SeekFrames(CHUNK_FRAMES as f64));
        let mut gap = vec![[0.0; 2]; 32];
        deck.process(&mut gap, rate);
        assert!(gap.iter().all(|frame| *frame == [0.0, 0.0]));
        assert!(deck.is_playing());

        let newer = epoch.accept();
        let late = [0.9f32, -0.9];
        assert!(
            !live.publish_for(CHUNK_FRAMES as u64, vec![late; CHUNK_FRAMES], Some(&ticket)),
            "the closed gate accepted the late chunk"
        );
        let mut heard = vec![[0.0; 2]; GAP_FADE_FRAMES + 16];
        deck.process(&mut heard, rate);
        assert!(
            heard.iter().all(|frame| *frame == [0.0, 0.0]),
            "a late chunk from the replaced decode became audible: {:?}",
            heard.iter().find(|frame| **frame != [0.0, 0.0])
        );

        let live2 = LiveAudio::new(rate, None, Some(newer.clone()));
        let fresh = [0.4f32, -0.4];
        assert!(live2.publish_for(0, vec![fresh; CHUNK_FRAMES], Some(&newer)));
        deck.load_latest(&newer, live2.handle(rate))
            .expect("the newer file should install");
        deck.play();
        let mut played = vec![[0.0; 2]; 64];
        deck.process(&mut played, rate);
        assert_eq!(
            played,
            vec![fresh; 64],
            "the newer file should play at full level"
        );
    }

    fn max_adjacent(frames: &[[f32; 2]]) -> (f32, usize) {
        frames
            .windows(2)
            .enumerate()
            .fold((0.0f32, 0usize), |best, (index, pair)| {
                let step = (pair[0][0] - pair[1][0]).abs();
                if step > best.0 {
                    (step, index)
                } else {
                    best
                }
            })
    }

    fn peak(frames: &[[f32; 2]]) -> f32 {
        frames
            .iter()
            .map(|frame| frame[0].abs())
            .fold(0.0, f32::max)
    }

    #[test]
    fn an_mpeg_frame_count_is_not_a_header_length() {
        use symphonia::core::codecs::{CODEC_TYPE_FLAC, CODEC_TYPE_MP3, CODEC_TYPE_PCM_S16LE};

        assert_eq!(header_length(CODEC_TYPE_MP3, Some(12_000)), None);
        assert_eq!(header_length(CODEC_TYPE_MP3, None), None);
        assert_eq!(header_length(CODEC_TYPE_FLAC, Some(12_000)), Some(12_000));
        assert_eq!(header_length(CODEC_TYPE_FLAC, Some(0)), None);
        assert_eq!(header_length(CODEC_TYPE_FLAC, None), None);
        assert_eq!(
            header_length(CODEC_TYPE_PCM_S16LE, Some(12_000)),
            Some(12_000)
        );
    }

    struct Hold {
        data: Vec<u8>,
        allow: usize,
        pos: AtomicUsize,
        blocked: AtomicBool,
        release: AtomicBool,
        lock: Mutex<()>,
        wake: Condvar,
    }

    impl Hold {
        fn pause(&self) {
            let mut guard = self.lock.lock().unwrap();
            self.blocked.store(true, Ordering::Release);
            while self.pos.load(Ordering::Acquire) >= self.allow
                && !self.release.load(Ordering::Acquire)
                && self.pos.load(Ordering::Acquire) < self.data.len()
            {
                guard = self.wake.wait(guard).unwrap();
            }
            self.blocked.store(false, Ordering::Release);
        }
    }

    struct Held {
        gate: Arc<Hold>,
    }

    impl Read for Held {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if buf.is_empty() {
                return Ok(0);
            }
            self.take(buf)
        }

        fn read_vectored(
            &mut self,
            bufs: &mut [std::io::IoSliceMut<'_>],
        ) -> std::io::Result<usize> {
            let mut total = 0;
            for buf in bufs {
                if buf.is_empty() {
                    continue;
                }
                let n = self.take(buf)?;
                total += n;
                if n < buf.len() {
                    break;
                }
            }
            Ok(total)
        }
    }

    impl Held {
        fn take(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            loop {
                let pos = self.gate.pos.load(Ordering::Acquire);
                let len = self.gate.data.len();
                if pos >= len {
                    return Ok(0);
                }
                if pos >= self.gate.allow && !self.gate.release.load(Ordering::Acquire) {
                    self.gate.pause();
                    continue;
                }
                let end = if self.gate.release.load(Ordering::Acquire) {
                    len
                } else {
                    self.gate.allow.min(len)
                };
                let n = (end - pos).min(buf.len());
                if n == 0 {
                    return Err(std::io::Error::other("gated read made no progress"));
                }
                buf[..n].copy_from_slice(&self.gate.data[pos..pos + n]);
                self.gate.pos.store(pos + n, Ordering::Release);
                return Ok(n);
            }
        }
    }

    impl Seek for Held {
        fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
            let len = self.gate.data.len() as i64;
            let cur = self.gate.pos.load(Ordering::Acquire) as i64;
            let next = match pos {
                SeekFrom::Start(at) => at as i64,
                SeekFrom::End(delta) => len + delta,
                SeekFrom::Current(delta) => cur + delta,
            };
            if next < 0 || next > len {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "seek",
                ));
            }
            self.gate.pos.store(next as usize, Ordering::Release);
            Ok(next as u64)
        }
    }

    impl MediaSource for Held {
        fn is_seekable(&self) -> bool {
            true
        }

        fn byte_len(&self) -> Option<u64> {
            Some(self.gate.data.len() as u64)
        }
    }

    fn pcm16(audio: &Audio) -> Vec<u8> {
        let mut data = Vec::with_capacity(audio.frames.len() * 4);
        for frame in &audio.frames {
            for sample in frame {
                let scaled = (sample.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16;
                data.extend_from_slice(&scaled.to_le_bytes());
            }
        }
        let data_len = data.len() as u32;
        let mut out = Vec::with_capacity(44 + data.len());
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_len).to_le_bytes());
        out.extend_from_slice(b"WAVE");
        out.extend_from_slice(b"fmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&audio.sample_rate.to_le_bytes());
        out.extend_from_slice(&(audio.sample_rate * 4).to_le_bytes());
        out.extend_from_slice(&4u16.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_len.to_le_bytes());
        out.extend_from_slice(&data);
        out
    }
}
