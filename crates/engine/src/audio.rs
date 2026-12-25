//! Decoded audio a deck can read.
//!
//! A finished file is one buffer. A file still being decoded is a run of
//! chunks a worker publishes. The callback reads a chunk that is already
//! there. A frame that is not published yet is silence. The deck fades
//! across that edge so the silence is not a click. The callback does
//! not wait, allocate, or lock.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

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

fn lerp(a: [f32; 2], b: [f32; 2], t: f32) -> [f32; 2] {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]
}

/// The length word of a file whose length is not known yet.
const OPEN: u64 = u64::MAX;

/// Chunks a worker fills and the callback reads.
///
/// A chunk is stored first and counted after that, so a frame below the count
/// is there to read. `OnceLock::get` does not wait: a slot that is still empty
/// is a miss, and a miss is silence.
#[derive(Debug)]
pub(crate) struct LiveAudio {
    published: AtomicU64,
    /// Where the file ends: what the container states, until the worker has
    /// read it all. [`OPEN`] while neither is known.
    length: AtomicU64,
    slots: Box<[OnceLock<Chunk>]>,
    extra: OnceLock<Box<Page>>,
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
    pub(crate) fn new(sample_rate: u32, n_frames: Option<u64>) -> Arc<Self> {
        let stated = n_frames.filter(|frames| *frames > 0);
        Arc::new(Self {
            published: AtomicU64::new(0),
            length: AtomicU64::new(stated.unwrap_or(OPEN)),
            slots: first_table(sample_rate, n_frames),
            extra: OnceLock::new(),
        })
    }

    pub(crate) fn handle(self: &Arc<Self>, sample_rate: u32) -> Audio {
        Audio {
            sample_rate,
            frames: Vec::new(),
            live: Some(Arc::clone(self)),
        }
    }

    /// Whether anyone can still play this. Handles are only made from another
    /// handle, so once the last one is gone none comes back.
    pub(crate) fn is_held(self: &Arc<Self>) -> bool {
        Arc::strong_count(self) > 1
    }

    /// Add the chunk that begins at `start`. The callback can read it from
    /// then on.
    pub(crate) fn publish(&self, start: u64, frames: Vec<[f32; 2]>) {
        let count = frames.len() as u64;
        let index = (start / CHUNK_FRAMES as u64) as usize;
        if self.slot(index).set(frames.into_boxed_slice()).is_ok() {
            self.published.store(start + count, Ordering::Release);
        }
    }

    /// Record the length that was really read.
    pub(crate) fn finish(&self, total: u64) {
        self.length.store(total, Ordering::Release);
    }

    fn observe_published(&self) -> u64 {
        self.published.load(Ordering::Acquire)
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
    fn resolved(&self) -> Option<u64> {
        Some(self.length.load(Ordering::Acquire)).filter(|frames| *frames != OPEN)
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
        let live = LiveAudio::new(48_000, Some(chunk * 2));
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
        let live = LiveAudio::new(48_000, Some(100));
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
        let live = LiveAudio::new(rate, None);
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

    #[test]
    fn a_seek_past_published_audio_does_not_end_an_open_file() {
        use crate::command::Command;
        use crate::deck::Deck;

        let live = LiveAudio::new(48_000, None);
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
        let live = LiveAudio::new(rate, None);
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
        let live = LiveAudio::new(rate, None);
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
        let live = LiveAudio::new(rate, None);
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
        let live = LiveAudio::new(rate, None);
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
        let live = LiveAudio::new(rate, None);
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
        let live = LiveAudio::new(rate, None);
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
        let live = LiveAudio::new(rate, None);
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
}
