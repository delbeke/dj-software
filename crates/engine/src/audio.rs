//! Decoded audio owned by a deck. The whole track is in memory so a cue, a
//! loop, or a scratch can read any frame without touching the disk. A worker
//! will fill this later; the callback only reads it.

use std::fmt;
use std::io::{Cursor, Read, Seek, SeekFrom};

use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::DecoderOptions;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

/// Interleaved stereo frames, native sample rate of the file.
#[derive(Debug, Clone)]
pub struct Audio {
    /// Frames per second of the file, not of the sound card.
    pub sample_rate: u32,
    /// One `[left, right]` pair per frame.
    pub frames: Vec<[f32; 2]>,
}

impl Audio {
    /// Number of frames, as the `f64` a playhead is measured in.
    pub fn duration_frames(&self) -> f64 {
        self.frames.len() as f64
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
    let source = MediaSourceStream::new(
        Box::new(Bytes {
            cursor: Cursor::new(bytes.to_vec()),
        }),
        Default::default(),
    );
    let probed = symphonia::default::get_probe()
        .format(
            &Hint::new(),
            source,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|_| DecodeError::Unrecognised)?;

    let mut format = probed.format;
    let track = format
        .default_track()
        .ok_or_else(|| DecodeError::Failed("no audio track".into()))?;
    let track_id = track.id;
    let sample_rate = track
        .codec_params
        .sample_rate
        .ok_or_else(|| DecodeError::Failed("no sample rate".into()))?;
    let params = track.codec_params.clone();

    let mut decoder = symphonia::default::get_codecs()
        .make(&params, &DecoderOptions::default())
        .map_err(|err| DecodeError::Failed(err.to_string()))?;

    let mut frames = Vec::new();
    loop {
        let packet = match format.next_packet() {
            Ok(packet) => packet,
            Err(SymphoniaError::IoError(err))
                if err.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(SymphoniaError::ResetRequired) => {
                decoder.reset();
                continue;
            }
            Err(err) => return Err(DecodeError::Failed(err.to_string())),
        };
        if packet.track_id() != track_id {
            continue;
        }
        match decoder.decode(&packet) {
            Ok(decoded) => append_stereo(decoded, &mut frames),
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(err) => return Err(DecodeError::Failed(err.to_string())),
        }
    }

    if frames.is_empty() {
        return Err(DecodeError::Failed("file contained no samples".into()));
    }
    Ok(Audio {
        sample_rate,
        frames,
    })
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

/// `Cursor<Vec<u8>>` does not implement Symphonia's `MediaSource`.
struct Bytes {
    cursor: Cursor<Vec<u8>>,
}

impl Read for Bytes {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.cursor.read(buf)
    }
}

impl Seek for Bytes {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        self.cursor.seek(pos)
    }
}

impl MediaSource for Bytes {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        Some(self.cursor.get_ref().len() as u64)
    }
}
