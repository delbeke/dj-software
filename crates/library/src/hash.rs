//! Hash of the audio payload.
//!
//! Tags live in the same file as the samples. A rewritten artist name has to
//! keep the hash, and a re-encode has to change it, because cues are source
//! frames. The hash therefore covers the audio bytes and the header that says
//! how to play them, and it leaves comment blocks out.
//!
//! WAV contributes `fmt ` and `data`. FLAC contributes the stream info and the
//! frames. MP3 contributes the frames between the ID3 and APE tags. Ogg
//! contributes every packet except a Vorbis comment or an `OpusTags` packet.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use crate::{Error, Result};

pub fn audio_hash(path: &Path) -> Result<[u8; 32]> {
    let mut file = File::open(path)?;
    hash_reader(&mut file)
}

fn hash_reader(file: &mut (impl Read + Seek)) -> Result<[u8; 32]> {
    let mut magic = [0u8; 4];
    read_header(file, &mut magic)?;
    file.seek(SeekFrom::Start(0))?;
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"dj-audio-v1\0");
    if &magic == b"RIFF" {
        hash_wav(file, &mut hasher)?;
    } else if &magic == b"fLaC" {
        hash_flac(file, &mut hasher)?;
    } else if &magic == b"OggS" {
        hash_ogg(file, &mut hasher)?;
    } else {
        hash_mp3(file, &mut hasher)?;
    }
    Ok(*hasher.finalize().as_bytes())
}

fn hash_wav(file: &mut (impl Read + Seek), hasher: &mut blake3::Hasher) -> Result<()> {
    let mut header = [0u8; 12];
    read_header(file, &mut header)?;
    if &header[0..4] != b"RIFF" || &header[8..12] != b"WAVE" {
        return Err(Error::NotAudio);
    }
    hasher.update(b"wav\0");
    let mut saw_fmt = false;
    let mut audio_bytes = 0u64;
    loop {
        let mut chunk = [0u8; 8];
        match file.read(&mut chunk) {
            Ok(0) => break,
            Ok(8) => {}
            Ok(_) => return Err(Error::NotAudio),
            Err(err) => return Err(err.into()),
        }
        let size = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]) as u64;
        let kind = &chunk[0..4];
        if kind == b"fmt " || kind == b"data" {
            hasher.update(kind);
            hasher.update(&size.to_le_bytes());
            copy_exact(file, hasher, size)?;
            if kind == b"fmt " {
                saw_fmt = true;
            }
            if kind == b"data" {
                audio_bytes += size;
            }
        } else {
            skip(file, size)?;
        }
        if size % 2 == 1 {
            skip(file, 1)?;
        }
    }
    if !saw_fmt {
        return Err(Error::NotAudio);
    }
    if audio_bytes == 0 {
        return Err(Error::EmptyAudio);
    }
    Ok(())
}

fn hash_flac(file: &mut (impl Read + Seek), hasher: &mut blake3::Hasher) -> Result<()> {
    let mut magic = [0u8; 4];
    read_header(file, &mut magic)?;
    if &magic != b"fLaC" {
        return Err(Error::NotAudio);
    }
    hasher.update(b"flac\0");
    let mut saw_info = false;
    let mut last = false;
    while !last {
        let mut block = [0u8; 4];
        read_header(file, &mut block)?;
        last = block[0] & 0x80 != 0;
        let kind = block[0] & 0x7f;
        let size = u32::from_be_bytes([0, block[1], block[2], block[3]]) as u64;
        if kind == 127 {
            return Err(Error::NotAudio);
        }
        if kind == 0 {
            saw_info = true;
            hasher.update(b"info");
            copy_exact(file, hasher, size)?;
        } else {
            skip(file, size)?;
        }
    }
    if !saw_info {
        return Err(Error::NotAudio);
    }
    hasher.update(b"frames");
    let frames = copy_rest(file, hasher)?;
    if frames == 0 {
        return Err(Error::EmptyAudio);
    }
    Ok(())
}

fn hash_mp3(file: &mut (impl Read + Seek), hasher: &mut blake3::Hasher) -> Result<()> {
    let len = file.seek(SeekFrom::End(0))?;
    file.seek(SeekFrom::Start(0))?;
    let mut head = [0u8; 10];
    if len < 2 {
        return Err(Error::NotAudio);
    }
    let head_n = usize::try_from(len.min(10)).unwrap_or(10);
    file.read_exact(&mut head[..head_n])?;
    let start = if head.starts_with(b"ID3") {
        if head_n < 10 {
            return Err(Error::NotAudio);
        }
        let mut size = synchsafe(&head[6..10]);
        if head[5] & 0x10 != 0 {
            size += 10;
        }
        10 + size
    } else if is_frame_sync(head[0], head[1]) {
        0
    } else {
        return Err(Error::NotAudio);
    };
    let mut end = len;
    if len >= 128 {
        file.seek(SeekFrom::End(-128))?;
        let mut tag = [0u8; 3];
        file.read_exact(&mut tag)?;
        if &tag == b"TAG" {
            end = len - 128;
        }
    }
    end = ape_start(file, end)?;
    if end < start {
        return Err(Error::NotAudio);
    }
    if end == start {
        return Err(Error::EmptyAudio);
    }
    hasher.update(b"mp3\0");
    file.seek(SeekFrom::Start(start))?;
    copy_exact(file, hasher, end - start)?;
    Ok(())
}

/// APE footer size excludes itself. The tag sits just before ID3v1, or at the
/// end when there is no ID3v1.
fn ape_start(file: &mut (impl Read + Seek), end: u64) -> Result<u64> {
    if end < 32 {
        return Ok(end);
    }
    file.seek(SeekFrom::Start(end - 32))?;
    let mut footer = [0u8; 32];
    file.read_exact(&mut footer)?;
    if &footer[0..8] != b"APETAGEX" {
        return Ok(end);
    }
    let tag_size = u32::from_le_bytes([footer[12], footer[13], footer[14], footer[15]]) as u64;
    let total = tag_size + 32;
    if total > end {
        return Ok(end);
    }
    Ok(end - total)
}

fn hash_ogg(file: &mut (impl Read + Seek), hasher: &mut blake3::Hasher) -> Result<()> {
    hasher.update(b"ogg\0");
    let mut gate = PacketGate::default();
    loop {
        let mut capture = [0u8; 4];
        match file.read(&mut capture) {
            Ok(0) => break,
            Ok(4) if &capture == b"OggS" => {}
            Ok(_) => return Err(Error::NotAudio),
            Err(err) => return Err(err.into()),
        }
        let mut fixed = [0u8; 23];
        read_header(file, &mut fixed)?;
        let segments = fixed[22] as usize;
        let mut lacing = vec![0u8; segments];
        file.read_exact(&mut lacing)?;
        for lace in lacing {
            let mut data = vec![0u8; lace as usize];
            if lace > 0 {
                file.read_exact(&mut data)?;
            }
            gate.push(&data, lace, hasher);
        }
    }
    if !gate.saw_audio {
        return Err(Error::EmptyAudio);
    }
    Ok(())
}

#[derive(Default)]
struct PacketGate {
    head: Vec<u8>,
    skipping: Option<bool>,
    saw_audio: bool,
}

impl PacketGate {
    fn push(&mut self, data: &[u8], lace: u8, hasher: &mut blake3::Hasher) {
        for &byte in data {
            match self.skipping {
                Some(true) => {}
                Some(false) => {
                    hasher.update(&[byte]);
                }
                None => {
                    self.head.push(byte);
                    if let Some(skip) = classify(&self.head) {
                        self.commit(skip, hasher);
                    }
                }
            }
        }
        if lace < 255 {
            if self.skipping.is_none() && !self.head.is_empty() {
                let skip = classify(&self.head).unwrap_or(true);
                self.commit(skip, hasher);
            }
            self.head.clear();
            self.skipping = None;
        }
    }

    fn commit(&mut self, skip: bool, hasher: &mut blake3::Hasher) {
        if !skip {
            if self.head.first() == Some(&0) {
                self.saw_audio = true;
            }
            hasher.update(&self.head);
        }
        self.head.clear();
        self.skipping = Some(skip);
    }
}

/// `Some(true)` skips the packet. `None` means the header is still short.
fn classify(head: &[u8]) -> Option<bool> {
    if head.is_empty() {
        return None;
    }
    if head[0] == 3 {
        if head.len() < 7 {
            return None;
        }
        return Some(&head[1..7] == b"vorbis");
    }
    if b"OpusTags".starts_with(head) {
        if head.len() < 8 {
            return None;
        }
        return Some(head.starts_with(b"OpusTags"));
    }
    Some(false)
}

fn synchsafe(bytes: &[u8]) -> u64 {
    ((u64::from(bytes[0] & 0x7f)) << 21)
        | ((u64::from(bytes[1] & 0x7f)) << 14)
        | ((u64::from(bytes[2] & 0x7f)) << 7)
        | u64::from(bytes[3] & 0x7f)
}

fn is_frame_sync(first: u8, second: u8) -> bool {
    first == 0xff && second & 0xe0 == 0xe0
}

fn read_header(file: &mut impl Read, buf: &mut [u8]) -> Result<()> {
    match file.read_exact(buf) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::UnexpectedEof => Err(Error::NotAudio),
        Err(err) => Err(err.into()),
    }
}

fn copy_exact(file: &mut impl Read, hasher: &mut blake3::Hasher, mut remaining: u64) -> Result<()> {
    let mut buf = [0u8; 64 * 1024];
    while remaining > 0 {
        let n = usize::try_from(remaining.min(buf.len() as u64)).unwrap_or(buf.len());
        match file.read_exact(&mut buf[..n]) {
            Ok(()) => {
                hasher.update(&buf[..n]);
            }
            Err(err) if err.kind() == std::io::ErrorKind::UnexpectedEof => {
                return Err(Error::NotAudio);
            }
            Err(err) => return Err(err.into()),
        }
        remaining -= n as u64;
    }
    Ok(())
}

fn copy_rest(file: &mut impl Read, hasher: &mut blake3::Hasher) -> Result<u64> {
    let mut buf = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            return Ok(total);
        }
        hasher.update(&buf[..n]);
        total += n as u64;
    }
}

fn skip(file: &mut (impl Read + Seek), remaining: u64) -> Result<()> {
    if remaining == 0 {
        return Ok(());
    }
    file.seek(SeekFrom::Current(
        i64::try_from(remaining).map_err(|_| Error::NotAudio)?,
    ))?;
    Ok(())
}

#[cfg(test)]
fn push_chunk(out: &mut Vec<u8>, id: &[u8; 4], payload: &[u8]) {
    out.extend(id);
    out.extend((payload.len() as u32).to_le_bytes());
    out.extend(payload);
    if payload.len() % 2 == 1 {
        out.push(0);
    }
}

#[cfg(test)]
pub(crate) fn pcm_wav(samples: &[i16], comment: &str) -> Vec<u8> {
    let mut data = Vec::new();
    for sample in samples {
        data.extend(sample.to_le_bytes());
    }
    let mut fmt = Vec::new();
    fmt.extend(1u16.to_le_bytes());
    fmt.extend(1u16.to_le_bytes());
    fmt.extend(48_000u32.to_le_bytes());
    fmt.extend((48_000u32 * 2).to_le_bytes());
    fmt.extend(2u16.to_le_bytes());
    fmt.extend(16u16.to_le_bytes());
    let mut body = Vec::new();
    push_chunk(&mut body, b"fmt ", &fmt);
    push_chunk(&mut body, b"data", &data);
    if !comment.is_empty() {
        let mut list = Vec::new();
        list.extend(b"INFO");
        push_chunk(&mut list, b"ICMT", comment.as_bytes());
        push_chunk(&mut body, b"LIST", &list);
    }
    let mut file = Vec::new();
    file.extend(b"RIFF");
    file.extend((body.len() as u32).to_le_bytes());
    file.extend(b"WAVE");
    file.extend(body);
    file
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    fn hash_bytes(bytes: &[u8]) -> Result<[u8; 32]> {
        hash_reader(&mut Cursor::new(bytes.to_vec()))
    }

    fn flac(info_byte: u8, comment: &[u8], frames: &[u8]) -> Vec<u8> {
        let mut info = vec![0u8; 34];
        info[0] = info_byte;
        let mut file = Vec::new();
        file.extend(b"fLaC");
        write_block(&mut file, 0, false, &info);
        write_block(&mut file, 4, true, comment);
        file.extend(frames);
        file
    }

    fn write_block(out: &mut Vec<u8>, kind: u8, last: bool, payload: &[u8]) {
        let flag = if last { 0x80 } else { 0 };
        out.push(flag | kind);
        let size = payload.len() as u32;
        out.push((size >> 16) as u8);
        out.push((size >> 8) as u8);
        out.push((size & 0xff) as u8);
        out.extend(payload);
    }

    fn mp3(tag: &[u8], audio: &[u8], id3v1: bool) -> Vec<u8> {
        let size = tag.len() as u32;
        let mut file = vec![b'I', b'D', b'3', 3, 0, 0];
        file.push(((size >> 21) & 0x7f) as u8);
        file.push(((size >> 14) & 0x7f) as u8);
        file.push(((size >> 7) & 0x7f) as u8);
        file.push((size & 0x7f) as u8);
        file.extend(tag);
        file.extend(audio);
        if id3v1 {
            file.extend(b"TAG");
            file.extend(std::iter::repeat_n(b'x', 125));
        }
        file
    }

    fn ogg_page(serial: u32, packets: &[Vec<u8>]) -> Vec<u8> {
        let mut lacing = Vec::new();
        let mut payload = Vec::<u8>::new();
        for packet in packets {
            let mut rest = packet.len();
            let mut offset = 0;
            if rest == 0 {
                lacing.push(0);
                continue;
            }
            while rest >= 255 {
                lacing.push(255);
                payload.extend(&packet[offset..offset + 255]);
                offset += 255;
                rest -= 255;
            }
            lacing.push(u8::try_from(rest).unwrap_or(0));
            payload.extend(&packet[offset..]);
        }
        let mut page = Vec::new();
        page.extend(b"OggS");
        page.push(0);
        page.push(0);
        page.extend([0u8; 8]);
        page.extend(serial.to_le_bytes());
        page.extend([0u8; 4]);
        page.extend([0u8; 4]);
        page.push(u8::try_from(lacing.len()).unwrap_or(0));
        page.extend(lacing);
        page.extend(payload);
        page
    }

    #[test]
    fn a_rewritten_wav_comment_keeps_the_hash() {
        let samples = [1, 2, 3, 4];
        let first = hash_bytes(&pcm_wav(&samples, "Ada")).unwrap();
        let second = hash_bytes(&pcm_wav(&samples, "Bea")).unwrap();
        assert_eq!(first, second);
        let changed = hash_bytes(&pcm_wav(&[1, 2, 3, 5], "Ada")).unwrap();
        assert_ne!(first, changed);
    }

    #[test]
    fn a_flac_comment_is_outside_the_hash_and_the_frames_are_inside() {
        let first = hash_bytes(&flac(1, b"artist=Ada", b"frames")).unwrap();
        let retagged = hash_bytes(&flac(1, b"artist=Bea", b"frames")).unwrap();
        assert_eq!(first, retagged);
        let other_audio = hash_bytes(&flac(1, b"artist=Ada", b"framez")).unwrap();
        let other_rate = hash_bytes(&flac(2, b"artist=Ada", b"frames")).unwrap();
        assert_ne!(first, other_audio);
        assert_ne!(first, other_rate);
    }

    #[test]
    fn id3_and_ape_tags_sit_outside_the_mp3_hash() {
        let audio = [0xff, 0xfb, 0x10, 0x00];
        let tagged = hash_bytes(&mp3(b"title", &audio, true)).unwrap();
        let retagged = hash_bytes(&mp3(b"other-title", &audio, true)).unwrap();
        assert_eq!(tagged, retagged);
        let mut with_ape = audio.to_vec();
        let mut footer = vec![0u8; 32];
        footer[0..8].copy_from_slice(b"APETAGEX");
        footer[12..16].copy_from_slice(&8u32.to_le_bytes());
        with_ape.extend(b"ape-item");
        with_ape.extend(footer);
        assert_eq!(hash_bytes(&with_ape).unwrap(), tagged);
        let other = hash_bytes(&mp3(b"title", &[0xff, 0xfb, 0x10, 0x01], true)).unwrap();
        assert_ne!(tagged, other);
    }

    #[test]
    fn an_ogg_comment_packet_is_outside_the_hash() {
        let audio = vec![0, 9, 9, 9];
        let mut comment = vec![3];
        comment.extend(b"vorbis");
        comment.extend(std::iter::repeat_n(b'a', 300));
        let mut other = vec![3];
        other.extend(b"vorbis");
        other.extend(std::iter::repeat_n(b'b', 300));
        let first = hash_bytes(&ogg_page(1, &[comment, audio.clone()])).unwrap();
        let second = hash_bytes(&ogg_page(99, &[other, audio])).unwrap();
        assert_eq!(first, second);
    }

    #[test]
    fn a_text_file_is_not_audio() {
        assert!(matches!(hash_bytes(b"hello"), Err(Error::NotAudio)));
    }
}
