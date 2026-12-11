//! Decoded audio a deck can read.
//!
//! A finished file is one buffer. A file still being decoded is a run of
//! chunks a worker publishes. The callback reads a chunk that is already
//! there. A frame that is not published yet is silence. The callback does
//! not wait, allocate, or lock. A newer load on the same deck wins: a chunk,
//! a finish, or an install from the older decode does not land after it.

use std::fmt;
use std::io::Cursor;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering};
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

    pub(crate) fn is_playable(&self) -> bool {
        if self.sample_rate == 0 {
            return false;
        }
        if let Some(live) = &self.live {
            return live.observe_published() > 0;
        }
        !self.frames.is_empty()
    }

    /// One stereo frame at `position`. A live file plays silence where the
    /// frame, or the next frame a fraction would need, is not published yet.
    /// That is a miss, not a fade and not a wait.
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
#[derive(Debug)]
pub struct LoadEpoch {
    current: AtomicU64,
}

impl LoadEpoch {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            current: AtomicU64::new(0),
        })
    }

    /// The load that wins. Anything from an older ticket stops landing.
    pub fn accept(self: &Arc<Self>) -> LoadTicket {
        let id = self.current.fetch_add(1, Ordering::AcqRel) + 1;
        LoadTicket {
            epoch: Arc::clone(self),
            id,
        }
    }
}

/// A load accepted on one [`LoadEpoch`]. Clone it into the worker.
#[derive(Debug, Clone)]
pub struct LoadTicket {
    epoch: Arc<LoadEpoch>,
    id: u64,
}

impl LoadTicket {
    /// `false` once a newer load has been accepted on this epoch.
    pub fn current(&self) -> bool {
        self.epoch.current.load(Ordering::Acquire) == self.id
    }
}

/// A file waiting for the callback. [`LoadSlot::offer`] runs off the callback.
/// [`LoadSlot::take`] runs on it and does not free the file.
///
/// An older offer does not free a newer file that is already waiting. The
/// offer checks the ticket after anything it does before the swap, and if
/// the swap took a file that is still current, that file goes back.
pub struct LoadSlot<T> {
    pending: AtomicPtr<T>,
    /// Moves `T` between the offer thread and the callback. The slot is shared
    /// only when `T` can be sent.
    _transfer: Transfer<T>,
}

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

impl<T> LoadSlot<T> {
    pub fn new() -> Self {
        Self {
            pending: AtomicPtr::new(std::ptr::null_mut()),
            _transfer: Transfer(std::marker::PhantomData),
        }
    }

    /// Hand `value` to the callback. `ticket_of` reads the load the value
    /// belongs to. A stale offer leaves a newer file where it is.
    pub fn offer(&self, value: T, ticket_of: impl Fn(&T) -> &LoadTicket) {
        let mut value = value;
        loop {
            let ticket = ticket_of(&value).clone();
            if !ticket.current() {
                return;
            }
            let ours = Box::into_raw(Box::new(value));
            let previous = self.pending.swap(ours, Ordering::AcqRel);
            if previous.is_null() {
                return;
            }
            // SAFETY: `offer` allocated `previous`, and the swap took the only
            // copy the slot held. The callback has not taken it.
            let displaced = unsafe { Box::from_raw(previous) };
            let keep_displaced = ticket_of(&displaced).current() && !ticket.current();
            if !keep_displaced {
                drop(displaced);
                return;
            }
            let displaced_ptr = Box::into_raw(displaced);
            match self.pending.compare_exchange(
                ours,
                displaced_ptr,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    // SAFETY: the swap stored `ours` and this CAS took it back,
                    // so the callback does not hold it.
                    drop(unsafe { Box::from_raw(ours) });
                    return;
                }
                Err(_) => {
                    // SAFETY: the CAS did not publish `displaced_ptr`. Whoever
                    // holds the slot now owns `ours`; this offer still owns
                    // the newer file and tries to put it back.
                    value = *unsafe { Box::from_raw(displaced_ptr) };
                }
            }
        }
    }

    /// Take the waiting file. The caller installs it or frees it. A null slot
    /// is a miss, not a wait.
    pub fn take(&self) -> Option<Box<T>> {
        let ptr = self.pending.swap(std::ptr::null_mut(), Ordering::AcqRel);
        if ptr.is_null() {
            None
        } else {
            // SAFETY: `offer` allocated this box, and the swap took the only copy.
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
}

impl<T> Drop for LoadSlot<T> {
    fn drop(&mut self) {
        self.clear();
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
        let _guard = self.lock.lock().unwrap();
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
}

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
        })
    }

    /// Append the next packet's stereo frames. `false` means the file ended.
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
                    append_stereo(decoded, into);
                    if into.is_empty() {
                        continue;
                    }
                    return Ok(true);
                }
                Err(SymphoniaError::DecodeError(_)) => continue,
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

/// Chunks a worker fills and the callback reads.
///
/// A chunk is stored, then the published count is release-stored. The
/// callback acquire-loads that count and reads the chunk. `OnceLock::get`
/// does not wait: a slot that is still empty is a miss. A publish or a
/// finish is visible only when the callback can sandwich it inside this
/// load's ticket. A store that lands after a newer accept is not read, and
/// it is not rewound: the rewind itself would be visible in the gap.
#[derive(Debug)]
struct LiveAudio {
    /// Container length. Finish never writes this.
    header: Option<u64>,
    total: AtomicU64,
    done: AtomicBool,
    published: AtomicU64,
    /// Highest published count a reader observed while this load was current.
    heard: AtomicU64,
    /// Length a reader observed while this load was current. `u64::MAX` is
    /// still open.
    remembered: AtomicU64,
    ticket: Option<LoadTicket>,
    slots: Box<[OnceLock<Chunk>]>,
    extra: OnceLock<Box<Page>>,
    /// Test-only. The worker waits in the gap after the ticket check and
    /// before the store, so a test can accept a newer load there.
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
        let header = n_frames.filter(|frames| *frames > 0);
        Arc::new(Self {
            header,
            total: AtomicU64::new(header.unwrap_or(0)),
            done: AtomicBool::new(false),
            published: AtomicU64::new(0),
            heard: AtomicU64::new(0),
            remembered: AtomicU64::new(header.unwrap_or(u64::MAX)),
            ticket,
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

    /// Store `frames` and then the published count.
    ///
    /// A ticket that is already stale does not store. A store that races a
    /// newer accept is left in place: the callback's read sandwiches the
    /// count inside the ticket, so that store is never what it plays. Rewinding
    /// the count would itself be visible in the gap.
    fn publish_for(&self, start: u64, frames: Vec<[f32; 2]>, ticket: Option<&LoadTicket>) -> bool {
        if frames.is_empty() {
            return ticket.is_none_or(LoadTicket::current);
        }
        if ticket.is_some_and(|ticket| !ticket.current()) {
            return false;
        }
        #[cfg(test)]
        self.store_pause.pause();
        let count = frames.len() as u64;
        let index = (start / CHUNK_FRAMES as u64) as usize;
        let stored = self.slot(index).set(frames.into_boxed_slice()).is_ok();
        if stored {
            self.published.store(start + count, Ordering::Release);
        }
        ticket.is_none_or(LoadTicket::current)
    }

    #[cfg(test)]
    fn finish(&self, total: u64) {
        let _ = self.finish_for(total, None);
    }

    /// Record the real length. A finish that races a newer accept is left
    /// stored. The callback only reports a length it could sandwich inside
    /// the ticket, so that finish does not close the file it is reading.
    fn finish_for(&self, total: u64, ticket: Option<&LoadTicket>) -> bool {
        if ticket.is_some_and(|ticket| !ticket.current()) {
            return false;
        }
        #[cfg(test)]
        self.store_pause.pause();
        self.total.store(total, Ordering::Release);
        self.done.store(true, Ordering::Release);
        ticket.is_none_or(LoadTicket::current)
    }

    /// Published count the callback may play.
    ///
    /// Two loads of this load's epoch sit around the count. When they still
    /// name the ticket, the count was stored before the newer accept and is
    /// remembered. Otherwise the callback keeps the last count it already
    /// observed. It does not spin, lock, or allocate.
    fn observe_published(&self) -> u64 {
        let Some(ticket) = &self.ticket else {
            return self.published.load(Ordering::Acquire);
        };
        let epoch = &ticket.epoch.current;
        let before = epoch.load(Ordering::Acquire);
        if before != ticket.id {
            return self.heard.load(Ordering::Acquire);
        }
        let count = self.published.load(Ordering::Acquire);
        let after = epoch.load(Ordering::Acquire);
        if before != after || after != ticket.id {
            return self.heard.load(Ordering::Acquire);
        }
        self.heard.fetch_max(count, Ordering::Release);
        count
    }

    /// Length the callback may stop on. Same sandwich as the published count.
    /// A header is remembered from the start, so a stale finish cannot replace it.
    fn observe_end(&self) -> Option<u64> {
        let Some(ticket) = &self.ticket else {
            return self.raw_end();
        };
        let epoch = &ticket.epoch.current;
        let before = epoch.load(Ordering::Acquire);
        if before != ticket.id {
            return self.stable_end();
        }
        let end = self.raw_end();
        let after = epoch.load(Ordering::Acquire);
        if before != after || after != ticket.id {
            return self.stable_end();
        }
        if let Some(frames) = end {
            self.remembered.fetch_min(frames, Ordering::Release);
        }
        end
    }

    fn raw_end(&self) -> Option<u64> {
        if self.done.load(Ordering::Acquire) || self.header.is_some() {
            Some(self.total.load(Ordering::Acquire))
        } else {
            None
        }
    }

    fn stable_end(&self) -> Option<u64> {
        match self.remembered.load(Ordering::Acquire) {
            u64::MAX => None,
            frames => Some(frames),
        }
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
    use std::sync::atomic::AtomicUsize;
    use std::sync::{Condvar, Mutex};

    use super::*;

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
            let mut later = vec![[0.0; 2]; 64];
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
        assert_eq!(&later[..], &samples[from..from + 64]);
        assert!(
            later.iter().any(|frame| frame[0].abs() > 0.1),
            "the later chunk should be audible"
        );
        assert!(playing_later);
        assert!((position_later - (from + 64) as f64).abs() < 1e-6);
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

    /// The deck plays the buffer the first worker is still writing. A newer
    /// load is accepted in the gap before that worker stores again. The next
    /// read does not hear the late chunk, and a finish parked in the same gap
    /// does not change the length. The newer file is already waiting when the
    /// older offer arrives, and the deck plays that file.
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
        pause.release_one();
        worker
            .join()
            .unwrap()
            .expect("the older decode should stop quietly");

        let (late, duration_after, playing_after, _) = render_timed(&mut deck, 64, rate);
        assert!(
            late.iter().all(|frame| *frame == [0.0, 0.0]),
            "a late chunk from the first decode changed what the callback reads"
        );
        assert_eq!(
            duration_after, duration_before,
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
        pause.release_one();
        worker.join().unwrap().expect("the decode should stop");
        let (after, duration, playing, _) = render_timed(&mut deck, 64, rate);
        assert_eq!(
            duration, open,
            "a late finish from the first decode changed what the callback reads"
        );
        assert!(
            playing,
            "a late finish from the first decode changed what the callback reads"
        );
        assert_eq!(after, before);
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

    impl Drop for Unpause<'_> {
        fn drop(&mut self) {
            self.0.release_one();
        }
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
