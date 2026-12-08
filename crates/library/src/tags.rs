//! Title, artist, and album from the file itself. The audio hash ignores these
//! bytes; this reader is how a scan learns them without being told.

use std::fs::File;
use std::path::Path;

use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::{Metadata, MetadataRevision, StandardTagKey, Value};
use symphonia::core::probe::Hint;

use crate::{Error, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileFacts {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_frames: Option<i64>,
    pub sample_rate: Option<u32>,
}

pub fn read_tags(path: &Path) -> Result<FileFacts> {
    let file = File::open(path)?;
    let source = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(extension) = path.extension().and_then(|text| text.to_str()) {
        hint.with_extension(extension);
    }
    let mut probed = symphonia::default::get_probe()
        .format(
            &hint,
            source,
            &FormatOptions::default(),
            &Default::default(),
        )
        .map_err(|err| match err {
            symphonia::core::errors::Error::IoError(err) => Error::Io(err),
            _ => Error::NotAudio,
        })?;

    let mut facts = FileFacts {
        title: String::new(),
        artist: String::new(),
        album: String::new(),
        duration_frames: None,
        sample_rate: None,
    };
    if let Some(track) = probed.format.default_track() {
        facts.sample_rate = track.codec_params.sample_rate;
        facts.duration_frames = track
            .codec_params
            .n_frames
            .and_then(|frames| i64::try_from(frames).ok());
    }
    take_tags(&mut probed.format.metadata(), &mut facts);
    if let Some(mut preamble) = probed.metadata.get() {
        take_tags(&mut preamble, &mut facts);
    }
    Ok(facts)
}

fn take_tags(view: &mut Metadata<'_>, facts: &mut FileFacts) {
    if let Some(revision) = view.skip_to_latest() {
        apply_revision(revision, facts);
    }
}

fn apply_revision(revision: &MetadataRevision, facts: &mut FileFacts) {
    let mut artist = None;
    let mut album_artist = None;
    for tag in revision.tags() {
        let text = match &tag.value {
            Value::String(value) => clean(value),
            other => clean(&other.to_string()),
        };
        if text.is_empty() {
            continue;
        }
        match tag.std_key {
            Some(StandardTagKey::TrackTitle) if facts.title.is_empty() => facts.title = text,
            Some(StandardTagKey::Artist) if artist.is_none() => artist = Some(text),
            Some(StandardTagKey::AlbumArtist) if album_artist.is_none() => {
                album_artist = Some(text);
            }
            Some(StandardTagKey::Album) if facts.album.is_empty() => facts.album = text,
            _ => {}
        }
    }
    if facts.artist.is_empty() {
        if let Some(name) = artist.or(album_artist) {
            facts.artist = name;
        }
    }
}

fn clean(value: &str) -> String {
    value.trim_matches('\0').trim().to_string()
}
