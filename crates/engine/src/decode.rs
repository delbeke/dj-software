//! Reading a sound file: whole, or in chunks while a deck already plays it.

use std::fmt;
use std::io::Cursor;

use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{
    CodecType, Decoder, DecoderOptions, CODEC_TYPE_MP1, CODEC_TYPE_MP2, CODEC_TYPE_MP3,
};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::{FormatOptions, FormatReader};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

use crate::audio::{Audio, LiveAudio, CHUNK_FRAMES};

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

/// Decode `source` on this thread and publish chunks as they are ready.
///
/// `on_first` runs once, after the first chunk is published, with a handle
/// the callback can play. Later chunks appear in that same handle. Until then
/// `wanted` is asked, so a load that was replaced in the meantime stops and
/// is never handed over. After that the decode goes on for as long as anyone
/// holds the handle: a track on a deck is read to its end, whatever happens
/// to the load that should replace it.
///
/// An error before the first chunk is returned. A failure after it ends the
/// file at the audio already read. Call this on a worker.
pub fn decode_streaming<R, W, F>(source: R, wanted: W, on_first: F) -> Result<(), DecodeError>
where
    R: MediaSource + 'static,
    W: Fn() -> bool,
    F: FnOnce(Audio),
{
    if !wanted() {
        return Ok(());
    }
    let mut session = Session::open(Box::new(source))?;
    let live = LiveAudio::new(session.sample_rate, session.n_frames);
    let mut on_first = Some(on_first);
    let mut pending = Vec::new();
    let mut packet = Vec::new();
    let mut written = 0u64;
    let mut more = true;
    while more {
        let go_on = match on_first {
            Some(_) => wanted(),
            None => live.is_held(),
        };
        if !go_on {
            return Ok(());
        }
        more = match session.pull(&mut packet) {
            Ok(more) => more,
            Err(err) if on_first.is_some() => return Err(err),
            Err(_) => false,
        };
        pending.append(&mut packet);
        while pending.len() >= CHUNK_FRAMES || (!more && !pending.is_empty()) {
            let count = pending.len().min(CHUNK_FRAMES);
            live.publish(written, pending.drain(..count).collect());
            written += count as u64;
            if let Some(notify) = on_first.take() {
                if !wanted() {
                    return Ok(());
                }
                notify(live.handle(session.sample_rate));
            }
        }
    }
    live.finish(written);
    if on_first.is_some() {
        return Err(DecodeError::Failed("file contained no samples".into()));
    }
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

#[cfg(test)]
mod tests {
    use std::io::{Read, Seek, SeekFrom};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Condvar, Mutex};

    use super::*;

    /// The start of a file is rendered while the worker is blocked on the
    /// rest. The early samples match the file. The callback does not wait.
    #[test]
    fn the_start_plays_while_later_audio_is_still_unpublished() {
        use std::time::Duration;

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

        let Gated {
            gate,
            audio,
            worker,
            ..
        } = start_gated(bytes, allow);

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

        release_hold(&gate);
        worker.join().unwrap().expect("decode");
    }

    /// The first chunk, and one packet more. WAV packets are at most 1152 frames.
    const FIRST_CHUNK: usize = 44 + (CHUNK_FRAMES + 1_152) * 4;

    fn ramp(frames: usize) -> Vec<[f32; 2]> {
        (0..frames)
            .map(|index| [(index % 1_000) as f32 / 1_000.0; 2])
            .collect()
    }

    /// A newer load on the deck used to cut this short, also when that load
    /// failed and the track stayed on the deck.
    #[test]
    fn a_track_on_a_deck_is_read_to_its_end_after_a_newer_load() {
        let samples = ramp(CHUNK_FRAMES * 3 + 100);
        // The header states more than there is, so the end is only known once
        // the file has been read.
        let bytes = wav_claiming(&samples, 48_000, CHUNK_FRAMES * 5);
        let whole = decode(&bytes).expect("wav");
        let Gated {
            gate,
            audio,
            wanted,
            worker,
        } = start_gated(bytes, FIRST_CHUNK);
        assert_eq!(audio.published_frames(), CHUNK_FRAMES as u64);
        assert_eq!(audio.duration_frames(), (CHUNK_FRAMES * 5) as f64);
        let mut deck = crate::deck::Deck::new();
        deck.load(audio.clone());

        wanted.store(false, Ordering::Release);
        release_hold(&gate);
        worker.join().unwrap().expect("decode");
        assert_eq!(audio.published_frames(), samples.len() as u64);
        assert_eq!(deck.duration_frames(), samples.len() as f64);
        for (index, frame) in whole.frames.iter().enumerate() {
            assert_eq!(audio.sample_at(index as f64), *frame, "frame {index}");
        }
    }

    #[test]
    fn a_decode_stops_once_nobody_holds_its_audio() {
        // Longer than the reader takes in at once.
        let bytes = pcm16(&Audio::from_frames(48_000, ramp(CHUNK_FRAMES * 60)));
        let Gated {
            gate,
            audio,
            worker,
            ..
        } = start_gated(bytes, FIRST_CHUNK);
        let mut deck = crate::deck::Deck::new();
        deck.load(audio);
        let replaced = deck.load(Audio::from_frames(48_000, ramp(10)));
        drop(replaced);
        release_hold(&gate);
        worker.join().unwrap().expect("a quiet stop");
        let read = gate.pos.load(Ordering::Acquire);
        assert!(read < gate.data.len() / 2, "read {read} of {}", gate.data.len());
    }

    #[test]
    fn a_load_replaced_before_its_first_chunk_is_not_handed_over() {
        let bytes = pcm16(&Audio::from_frames(48_000, ramp(CHUNK_FRAMES * 2)));
        // Asked before the file opens, before each packet, and once more
        // before the handle leaves.
        for answers in [0, 1, 5, CHUNK_FRAMES / 1_152 + 2] {
            let asked = std::cell::Cell::new(0);
            let wanted = || asked.replace(asked.get() + 1) < answers;
            let handed = std::cell::Cell::new(false);
            decode_streaming(Cursor::new(bytes.clone()), wanted, |_| handed.set(true))
                .expect("a quiet stop");
            assert_eq!(asked.get(), answers + 1);
            assert!(!handed.get(), "handed over after {answers} answers");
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

    /// A 16-bit WAV whose header states `claimed` frames, which can be more
    /// than there are.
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

    struct Gated {
        gate: Arc<Hold>,
        audio: Audio,
        /// What the decode is told when it asks whether to go on.
        wanted: Arc<AtomicBool>,
        worker: std::thread::JoinHandle<Result<(), DecodeError>>,
    }

    /// A decode on its own thread that has handed over its first chunk and
    /// waits, because the file gives no more than `allow` bytes.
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
        let wanted = Arc::new(AtomicBool::new(true));
        let (tx, rx) = std::sync::mpsc::channel();
        let worker_gate = Arc::clone(&gate);
        let asked = Arc::clone(&wanted);
        let worker = std::thread::spawn(move || {
            decode_streaming(
                Held { gate: worker_gate },
                move || asked.load(Ordering::Acquire),
                move |audio| {
                    let _ = tx.send(audio);
                },
            )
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
            wanted,
            worker,
        }
    }

    fn release_hold(gate: &Hold) {
        let _guard = gate.lock.lock().unwrap();
        gate.release.store(true, Ordering::Release);
        gate.wake.notify_all();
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
        wav_claiming(&audio.frames, audio.sample_rate, audio.frames.len())
    }
}
