//! Where rekordbox and our decoder disagree about the start of an MP3.
//!
//! An encoder can put a frame before the music that only describes the file.
//! Our decoder skips it. rekordbox skips it too when ffmpeg wrote it, but
//! plays it as one frame of silence when LAME did. Every time it stores for
//! that file is then one frame late, 26 ms at 44.1 kHz.
//!
//! This was measured on 38 tracks by laying the waveform rekordbox stores over
//! our own decode: three files tagged by LAME were 26 ms late, and 22 tagged by
//! ffmpeg, the untagged ones, the M4A, and the WAV files were not late at all.
//! The length of rekordbox's waveform shows the extra frame, so each file is
//! checked by its own numbers. The name of the encoder is only asked when the
//! length says neither.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// Columns a second in the waveform rekordbox stores.
const COLUMNS: f64 = 150.0;

#[derive(Debug, PartialEq)]
struct Tagged {
    /// Seconds in one frame.
    frame: f64,
    /// Frames of music the tag counts.
    frames: Option<u32>,
    lame: bool,
}

/// Seconds to take off every time rekordbox stored for this file. `columns`
/// is how many columns its waveform has.
pub(crate) fn late(path: &Path, columns: Option<usize>) -> f64 {
    let is_mp3 = path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("mp3"));
    if !is_mp3 {
        return 0.0;
    }
    first_frame(path)
        .and_then(|frame| tag(&frame))
        .map_or(0.0, |tag| shift(&tag, columns))
}

fn shift(tag: &Tagged, columns: Option<usize>) -> f64 {
    if let Some((columns, frames)) = columns.zip(tag.frames) {
        // The waveform is rounded up to a whole column.
        let extra = columns as f64 / COLUMNS - f64::from(frames) * tag.frame;
        let slack = 1.5 / COLUMNS;
        if (-slack..=slack).contains(&extra) {
            return 0.0;
        }
        if (tag.frame - slack..=tag.frame + slack).contains(&extra) {
            return tag.frame;
        }
    }
    if tag.lame {
        tag.frame
    } else {
        0.0
    }
}

/// The bytes from the first frame on, past an ID3 tag of any size.
fn first_frame(path: &Path) -> Option<Vec<u8>> {
    let mut file = File::open(path).ok()?;
    let mut head = [0u8; 10];
    file.read_exact(&mut head).ok()?;
    let mut start = 0;
    if &head[..3] == b"ID3" {
        let size = head[6..10]
            .iter()
            .fold(0u64, |size, byte| size << 7 | u64::from(byte & 0x7f));
        let footer = if head[5] & 0x10 != 0 { 10 } else { 0 };
        start = 10 + size + footer;
    }
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = Vec::new();
    file.take(16_384).read_to_end(&mut bytes).ok()?;
    let sync = bytes
        .windows(4)
        .position(|four| header(four).is_some())?;
    Some(bytes.split_off(sync))
}

/// Seconds in the frame, and where its `Xing` or `Info` tag would start.
fn header(four: &[u8]) -> Option<(f64, usize)> {
    if four[0] != 0xff || four[1] & 0xe0 != 0xe0 {
        return None;
    }
    let version = four[1] >> 3 & 3;
    let layer = four[1] >> 1 & 3;
    let rate = [44_100.0, 48_000.0, 32_000.0].get(usize::from(four[2] >> 2 & 3))?;
    let bitrate = four[2] >> 4;
    if version == 1 || layer != 1 || bitrate == 0 || bitrate == 15 {
        return None;
    }
    let mono = four[3] >> 6 == 3;
    // Version 3 is MPEG 1. The two lower ones have half the samples a frame.
    let (rate, samples, side) = match (version, mono) {
        (3, false) => (*rate, 1152.0, 32),
        (3, true) => (*rate, 1152.0, 17),
        (2, false) => (rate / 2.0, 576.0, 17),
        (2, true) => (rate / 2.0, 576.0, 9),
        (_, false) => (rate / 4.0, 576.0, 17),
        (_, true) => (rate / 4.0, 576.0, 9),
    };
    Some((samples / rate, 4 + side))
}

fn tag(frame: &[u8]) -> Option<Tagged> {
    let (seconds, at) = header(frame.get(..4)?)?;
    let tag = frame.get(at..)?;
    if !tag.starts_with(b"Xing") && !tag.starts_with(b"Info") {
        return None;
    }
    let flags = *tag.get(7)?;
    let mut next = 8;
    let mut frames = None;
    if flags & 1 != 0 {
        frames = Some(u32::from_be_bytes(tag.get(next..next + 4)?.try_into().ok()?));
        next += 4;
    }
    next += usize::from(flags >> 1 & 1) * 4;
    next += usize::from(flags >> 2 & 1) * 100;
    next += usize::from(flags >> 3 & 1) * 4;
    Some(Tagged {
        frame: seconds,
        frames,
        lame: tag.get(next..).is_some_and(|rest| rest.starts_with(b"LAME")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An MPEG 1 stereo frame at 44.1 kHz with an `Info` tag.
    fn info(encoder: &[u8], frames: u32) -> Vec<u8> {
        let mut out = vec![0xff, 0xfb, 0xe0, 0x00];
        out.resize(36, 0);
        out.extend_from_slice(b"Info");
        out.extend_from_slice(&15u32.to_be_bytes());
        out.extend_from_slice(&frames.to_be_bytes());
        out.resize(out.len() + 108, 0);
        out.extend_from_slice(encoder);
        out.resize(1044, 0);
        out
    }

    #[test]
    fn the_length_of_the_waveform_decides() {
        // The numbers of two real files, one from each encoder.
        let spice = tag(&info(b"LAME3.99r", 11_142)).unwrap();
        assert!((shift(&spice, Some(43_663)) - 1152.0 / 44_100.0).abs() < 1e-12);
        let ivan = tag(&info(b"Lavc58.35", 8_307)).unwrap();
        assert_eq!(shift(&ivan, Some(32_550)), 0.0);
        // A LAME file that rekordbox did not read late is left alone.
        assert_eq!(shift(&spice, Some(43_659)), 0.0);
    }

    #[test]
    fn the_encoder_decides_when_the_length_does_not() {
        let lame = tag(&info(b"LAME3.100", 1_000)).unwrap();
        assert!(shift(&lame, None) > 0.026);
        assert!(shift(&lame, Some(1)) > 0.026);
        let ffmpeg = tag(&info(b"Lavc58.35", 1_000)).unwrap();
        assert_eq!(shift(&ffmpeg, None), 0.0);
    }

    #[test]
    fn the_first_frame_is_found_behind_an_id3_tag() {
        let path = std::env::temp_dir().join(format!("dj-late-{}.mp3", std::process::id()));
        // 300 bytes of tag, with bytes that look like a frame inside it.
        let mut bytes = b"ID3\x04\x00\x00\x00\x00\x02\x2c".to_vec();
        bytes.extend_from_slice(&[0xff, 0xfb, 0xe0, 0x00]);
        bytes.resize(310, 0);
        bytes.extend_from_slice(&info(b"LAME3.99r", 11_142));
        std::fs::write(&path, bytes).unwrap();
        assert!(late(&path, Some(43_663)) > 0.026);
        assert_eq!(late(&path.with_extension("wav"), None), 0.0);
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_frame_without_a_tag_is_not_late() {
        assert_eq!(tag(&[0xff, 0xfb, 0xe0, 0x00, 0, 0, 0]), None);
        let mut plain = info(b"", 1);
        plain[36..40].copy_from_slice(b"\0\0\0\0");
        assert_eq!(tag(&plain), None);
    }
}
