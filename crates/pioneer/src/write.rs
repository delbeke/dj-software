//! Tracks and a playlist onto a stick.
//!
//! The library on the stick is edited in a folder of our own and only put in
//! its place when everything else is there. Until then the stick holds a few
//! files more and is otherwise as it was, and those go again when the export
//! does not finish. What the stick already holds stays, apart from the grid
//! and the cues of the exported tracks and a playlist of the same name.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{Cursor, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use fallible_iterator::FallibleIterator;
use rekordcrate::device::layout::anlz_folder;
use rekordcrate::pdb::io::Database;
use rekordcrate::pdb::{self, DatabaseType, PageContent, PageType, PlainPageType};
use rekordcrate::pdb::{PlaylistEntry, PlaylistTreeNodeId, RowGroup, TrackId};
use rekordcrate::util::{ColorIndex, FileType, Rating};
use rekordcrate::DeviceExport;
use sha2::{Digest, Sha512};

use crate::analysis::{Analysis, Mark};
use crate::anlz;
use crate::mp3;
use crate::pages;
use crate::one_library::{self, OneLibrary, Row};
use crate::{analysis_paths, Colour, Error, Origin, Picture, Stick};
use crate::{LIBRARY, ONE_LIBRARY, SYNC_STATE, TAG_LIBRARY};

/// What rekordbox allows in the name of a folder and of a file.
const FOLDER: usize = 48;
const FILE: usize = 44;

/// What a player shows for a track that is new on the stick.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Tags {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub genre: String,
    pub label: String,
    pub comment: String,
    pub year: Option<i64>,
    pub key: Option<String>,
    /// Stars, 0 to 5.
    pub rating: u8,
    pub colour: Option<Colour>,
}

/// An audio file, and what our decoder made of it.
pub struct Sound<'a> {
    pub path: &'a Path,
    pub bytes: &'a [u8],
    pub frames: &'a [[f32; 2]],
    pub sample_rate: u32,
}

/// The collection our tracks are from, which rekordbox has a number for. It
/// only has to be another one than that of a rekordbox: "DJsw".
const COLLECTION: u32 = 0x444a_7377;

pub struct Export {
    root: PathBuf,
    /// Our own folder, for files that are not finished.
    stage: PathBuf,
    device: DeviceExport,
    one: OneLibrary,
    /// What was on the stick. Nothing for an empty one.
    before: Option<Stick>,
    /// Audio paths in use, in lower case as the file system compares them.
    paths: HashSet<String>,
    /// Analysis folders in use. The name is a short hash of the audio path, so
    /// two files can ask for the same one.
    folders: HashSet<String>,
    /// Hundredths of a beat a minute, for tracks whose grid is replaced.
    tempos: HashMap<u32, u32>,
    playlist: (u32, Vec<u32>),
    /// Analysis files of tracks that were there, staged and where they go.
    changed: Vec<(PathBuf, PathBuf)>,
    /// Files this export put on the stick.
    made: Vec<PathBuf>,
}

/// Whether a player can play this kind of file.
pub fn plays(path: &Path) -> bool {
    kind(path).is_some()
}

fn kind(path: &Path) -> Option<FileType> {
    let end = path.extension()?.to_str()?.to_ascii_lowercase();
    Some(match end.as_str() {
        "mp3" => FileType::Mp3,
        "m4a" | "mp4" => FileType::M4a,
        "flac" => FileType::Flac,
        "wav" => FileType::Wav,
        _ => return None,
    })
}

pub(crate) fn failed(err: impl std::fmt::Display) -> Error {
    Error::Unwritable(err.to_string())
}

fn disk(err: std::io::Error) -> Error {
    match err.kind() {
        ErrorKind::StorageFull => Error::Unwritable("the drive is full".into()),
        _ => failed(err),
    }
}

impl Export {
    /// `stage` is a folder that this export may fill and will remove.
    pub fn open(root: &Path, stage: &Path) -> Result<Self, Error> {
        let library = root.join(LIBRARY);
        let _ = fs::remove_dir_all(stage);
        let staged = stage.join(LIBRARY);
        fs::create_dir_all(staged.parent().unwrap_or(stage)).map_err(disk)?;
        let (before, device) = if library.is_file() {
            let stick = Stick::open(root)?;
            fs::copy(&library, &staged).map_err(disk)?;
            (Some(stick), DeviceExport::open(stage).map_err(failed)?)
        } else if root.join(ONE_LIBRARY).is_file() {
            return Err(Error::OneLibraryOnly);
        } else {
            (None, DeviceExport::create(stage).map_err(failed)?)
        };
        // Before anything is copied: when this one cannot be read, nothing is.
        let one = OneLibrary::open(root)?;
        let mut paths = HashSet::new();
        let mut folders = HashSet::new();
        for track in before.iter().flat_map(|stick| stick.tracks.values()) {
            paths.insert(device_path(&track.file).to_lowercase());
            folders.extend(track.analysis.iter().map(|folder| device_path(folder).to_lowercase()));
        }
        Ok(Self {
            root: root.to_path_buf(),
            stage: stage.to_path_buf(),
            device,
            one,
            before,
            paths,
            folders,
            tempos: HashMap::new(),
            playlist: (0, Vec::new()),
            changed: Vec::new(),
            made: Vec::new(),
        })
    }

    /// Tracks on the stick that can be this file: as many bytes, or the name
    /// it would get. Only the audio can tell.
    pub fn alike(&self, tags: &Tags, source: &Path) -> Vec<(u32, PathBuf)> {
        let size = fs::metadata(source).map(|data| data.len()).ok();
        let wanted = shelf(tags, source, 1);
        let mut found: Vec<_> = self
            .before
            .iter()
            .flat_map(|stick| stick.tracks.values().map(move |track| (track, stick.path(track))))
            .filter(|(track, path)| {
                let there = fs::metadata(path).map(|data| data.len()).ok();
                there.is_some() && (there == size || track.file == wanted)
            })
            .map(|(track, path)| (track.id, path))
            .collect();
        found.sort();
        found
    }

    /// Where a new file goes on the stick. `turn` counts from 1. Nothing when
    /// that place is taken by another track, so the next one has to be asked.
    pub fn place(&self, tags: &Tags, source: &Path, turn: usize) -> Option<PathBuf> {
        let file = shelf(tags, source, turn);
        let path = device_path(&file);
        let folder = format!("/pioneer/usbanlz/{}", anlz_folder(&path).to_lowercase());
        let free = !self.paths.contains(&path.to_lowercase()) && !self.folders.contains(&folder);
        free.then(|| self.root.join(file))
    }

    /// Say that this file is ours, so it goes when the export does not finish.
    pub fn made(&mut self, path: &Path) {
        self.made.push(path.to_path_buf());
    }

    /// A track whose audio is at `target`, a path [`Self::place`] gave.
    pub fn add(
        &mut self,
        tags: &Tags,
        target: &Path,
        sound: &Sound,
        analysis: &Analysis,
    ) -> Result<u32, Error> {
        let file = target.strip_prefix(&self.root).map_err(failed)?;
        let path = device_path(file);
        let kind = kind(file).ok_or_else(|| failed("players do not play this kind of file"))?;
        let seconds = sound.seconds();
        let seek = seek(&kind, sound);
        let average = sound.bytes.len() as f64 * 8.0 / seconds.max(1.0) / 1_000.0;
        let bitrate = match kind {
            FileType::Mp3 => mp3::steady_rate(sound.bytes, &seek),
            _ => None,
        };
        let tempo = self.draw(&path, &seek, sound, analysis)?;
        let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let track = rekordcrate::Track {
            title: tags.title.clone(),
            artist: tags.artist.clone(),
            album: tags.album.clone(),
            genre: tags.genre.clone(),
            label: tags.label.clone(),
            comment: tags.comment.clone(),
            key: tags.key.clone().unwrap_or_default(),
            year: tags.year.and_then(|year| u16::try_from(year).ok()).unwrap_or(0),
            rating: Rating::from_stars(tags.rating),
            color: tags.colour.map_or(ColorIndex::None, index),
            tempo: tempo.unwrap_or(0) as f32 / 100.0,
            bitrate: bitrate.unwrap_or(average.round() as u32),
            sample_rate: sound.sample_rate,
            sample_depth: depth(sound.bytes),
            duration_secs: seconds as u16,
            file_size: u32::try_from(sound.bytes.len()).unwrap_or(u32::MAX),
            date_added: today(),
            file_type: kind,
            filename: name,
            file_path: path.clone(),
            autoload_hotcues: true,
            ..Default::default()
        };
        let id = self.device.add_track(&track).map_err(failed)?.id;
        self.paths.insert(path.to_lowercase());
        self.folders
            .insert(format!("/pioneer/usbanlz/{}", anlz_folder(&path).to_lowercase()));
        Ok(id.0)
    }

    /// Give a track that was on the stick our grid and cues. `false` when it
    /// has no analysis to change, and [`Self::redraw`] has to make one.
    pub fn update(&mut self, id: u32, analysis: &Analysis, seconds: f64) -> Result<bool, Error> {
        let Some((folder, audio)) = self.before.as_ref().and_then(|stick| {
            let track = stick.track(id)?;
            let mut folders = track.analysis.iter().map(|folder| self.root.join(folder));
            let folder = folders.find(|folder| folder.join("ANLZ0000.DAT").is_file())?;
            Some((folder, stick.path(track)))
        }) else {
            return Ok(false);
        };
        let (dat, ext) = (folder.join("ANLZ0000.DAT"), folder.join("ANLZ0000.EXT"));
        let old_dat = fs::read(&dat).map_err(disk)?;
        let old_ext = fs::read(&ext).ok();
        let columns = old_ext.as_deref().and_then(anlz::columns);
        let late = mp3::late(&audio, columns);
        let ours = shift(analysis, late);
        let beats = analysis
            .grid
            .as_ref()
            .map_or_else(Vec::new, |grid| anlz::beats(grid, seconds, late));
        let Some((new_dat, moved)) = anlz::replace(&old_dat, &ours, &beats, false) else {
            return Ok(false);
        };
        let new_ext = match &old_ext {
            None => None,
            Some(old) => match anlz::replace(old, &ours, &beats, true) {
                None => return Ok(false),
                Some((new, _)) if moved => anlz::without_fine_grid(&new),
                Some((new, _)) => Some(new),
            },
        };
        if new_dat != old_dat {
            self.stage(&dat, &new_dat)?;
        }
        if let Some(new) = new_ext.filter(|new| Some(new) != old_ext.as_ref()) {
            self.stage(&ext, &new)?;
        }
        if let Some(beat) = beats.first().filter(|_| moved) {
            self.tempos.insert(id, u32::from(beat.tempo));
        }
        Ok(true)
    }

    /// Measure a track that was on the stick without an analysis.
    pub fn redraw(&mut self, id: u32, sound: &Sound, analysis: &Analysis) -> Result<(), Error> {
        let Some(file) = self
            .before
            .as_ref()
            .and_then(|stick| stick.track(id))
            .map(|track| track.file.clone())
        else {
            return Err(failed("the track is not on the drive"));
        };
        let seek = kind(&file).map_or([0; 401], |kind| seek(&kind, sound));
        if let Some(tempo) = self.draw(&device_path(&file), &seek, sound, analysis)? {
            self.tempos.insert(id, tempo);
        }
        Ok(())
    }

    /// Hold a file back until the export finishes.
    fn stage(&mut self, target: &Path, bytes: &[u8]) -> Result<(), Error> {
        let staged = self.stage.join(format!("{}.anlz", self.changed.len()));
        fs::write(&staged, bytes).map_err(disk)?;
        self.changed.push((staged, target.to_path_buf()));
        Ok(())
    }

    /// Write the analysis files of a new track. Returns its tempo.
    fn draw(
        &mut self,
        path: &str,
        seek: &[u32; 401],
        sound: &Sound,
        analysis: &Analysis,
    ) -> Result<Option<u32>, Error> {
        let late = mp3::late(sound.path, None);
        let beats = analysis
            .grid
            .as_ref()
            .map_or_else(Vec::new, |grid| anlz::beats(grid, sound.seconds(), late));
        let picture = Picture::measure(sound.frames, sound.sample_rate, late);
        let files = anlz::fresh(path, &shift(analysis, late), &beats, &picture, seek);
        let folder = self.root.join("PIONEER/USBANLZ").join(anlz_folder(path));
        fs::create_dir_all(&folder).map_err(disk)?;
        for (bytes, end) in files.iter().zip(["DAT", "EXT", "2EX"]) {
            let target = folder.join(format!("ANLZ0000.{end}"));
            self.made(&target);
            put(&target, bytes)?;
        }
        Ok(beats.first().map(|beat| u32::from(beat.tempo)))
    }

    /// The playlist these tracks go in. One on the stick with this name gets
    /// them in place of its own.
    pub fn playlist(&mut self, name: &str, tracks: &[u32]) -> Result<(), Error> {
        let there = self.before.as_ref().and_then(|stick| same_name(stick, name));
        let id = match there {
            Some(id) => id,
            None => {
                let root = PlaylistTreeNodeId::root();
                self.device.create_playlist(name, root).map_err(failed)?.0
            }
        };
        self.playlist = (id, tracks.to_vec());
        Ok(())
    }

    /// Put both libraries in their place. After this the stick can be used.
    pub fn save(mut self) -> Result<(), Error> {
        self.device.save().map_err(failed)?;
        let staged = self.stage.join(LIBRARY);
        self.finish(&staged)?;
        // Read it back before it replaces one that works.
        let written = Stick::open(&self.stage)?;
        let (id, tracks) = &self.playlist;
        let list = written.nodes.iter().find(|node| node.id == *id);
        if list.map(|list| &list.tracks) != Some(tracks) {
            return Err(failed("the new library does not hold the playlist"));
        }
        let rows = rows(&self.stage, &self.root)?;
        let one = self.one.update(&self.stage, &rows, &written.nodes, *id)?;

        let (target, other) = (self.root.join(LIBRARY), self.root.join(ONE_LIBRARY));
        fs::create_dir_all(target.parent().unwrap_or(&self.root)).map_err(disk)?;
        if target.is_file() {
            put(&target.with_extension("pdb.bak"), &fs::read(&target).map_err(disk)?)?;
        }
        if let Some(before) = &one.before {
            put(&other.with_extension("db.bak"), before)?;
            let log = one_library::log(&self.root);
            if log.is_file() {
                // The log belongs to the old file. Once that file holds all of
                // it the log can go, and the drive has a whole library at every
                // moment in between.
                put(&other, before)?;
                fs::remove_file(&log).map_err(disk)?;
            }
            let _ = fs::remove_file(self.root.join(format!("{ONE_LIBRARY}-shm")));
        }
        for (staged, target) in &self.changed {
            put(target, &fs::read(staged).map_err(disk)?)?;
        }
        let tags = self.root.join(TAG_LIBRARY);
        if !tags.is_file() {
            put(&tags, &pages::no_tags()?)?;
        }
        // It is about the libraries that go now. Without it rekordbox compares
        // the two again, as on a stick it sees for the first time.
        let state = self.root.join(SYNC_STATE);
        if state.is_file() {
            put(&state.with_extension("db.bak"), &fs::read(&state).map_err(disk)?)?;
            fs::remove_file(&state).map_err(disk)?;
        }
        put(&other, &one.after)?;
        // From here on a library names the new files, so they stay.
        self.made.clear();
        put(&target, &fs::read(&staged).map_err(disk)?)
    }

    /// The edits that `DeviceExport` cannot make: other tracks in a playlist
    /// that was there, and another tempo for a track that was.
    fn finish(&self, library: &Path) -> Result<(), Error> {
        let bytes = fs::read(library).map_err(disk)?;
        let mut db = Database::open(Cursor::new(bytes), DatabaseType::Plain).map_err(failed)?;
        db.iter_rows::<pdb::Track>()
            .and_then(|rows| {
                rows.for_each(|row| {
                    if let Some(tempo) = self.tempos.get(&row.id.0) {
                        row.tempo = *tempo;
                    }
                    Ok(())
                })
            })
            .map_err(failed)?;
        number(&mut db).map_err(failed)?;
        fill(&mut db, self.playlist.0, &self.playlist.1).map_err(failed)?;
        db.flush().map_err(failed)?;
        let before = fs::read(self.root.join(LIBRARY)).ok();
        let bytes = pages::tidy(db.get_ref().get_ref().clone(), before.as_deref(), &today())?;
        fs::write(library, bytes).map_err(disk)
    }
}

impl Drop for Export {
    fn drop(&mut self) {
        for path in &self.made {
            let _ = fs::remove_file(path);
            // Folders that are empty now. This fails at the first that is not.
            let mut folder = path.parent();
            while let Some(empty) = folder.filter(|folder| *folder != self.root) {
                if fs::remove_dir(empty).is_err() {
                    break;
                }
                folder = empty.parent();
            }
        }
        let _ = fs::remove_dir_all(&self.stage);
    }
}

impl Sound<'_> {
    fn seconds(&self) -> f64 {
        self.frames.len() as f64 / f64::from(self.sample_rate.max(1))
    }
}

/// Where a player finds its way in the file, and its length in samples. For a
/// WAV or a FLAC it needs neither.
fn seek(kind: &FileType, sound: &Sound) -> [u32; 401] {
    let mut out = [0; 401];
    match kind {
        FileType::Mp3 => out = mp3::seek_table(sound.bytes),
        FileType::M4a => out[400] = u32::try_from(sound.frames.len()).unwrap_or(0),
        _ => {}
    }
    out
}

/// The tracks of the finished Device Library. The other library points at
/// pictures of its own, which rekordbox writes beside those of this one.
fn rows(library: &Path, stick: &Path) -> Result<HashMap<u32, Row>, Error> {
    let analysis = analysis_paths(&library.join(LIBRARY))?;
    let mut device = DeviceExport::open(library).map_err(failed)?;
    let tracks = device.tracks().map_err(failed)?;
    Ok(tracks
        .into_iter()
        .map(|(id, mut track)| {
            let other = track.artwork_path.replacen("/a", "/b", 1);
            if stick.join(other.trim_start_matches('/')).is_file() {
                track.artwork_path = other;
            }
            let (path, origin) = analysis.get(&id.0).cloned().unwrap_or_default();
            (id.0, Row { track, analysis: path, origin })
        })
        .collect())
}

/// Say of every track that has no origin that it is from here, each with a
/// number of its own, because rekordbox never lets two tracks share one. The
/// number comes from the path, so the next export gives the same.
fn number(db: &mut Database<Cursor<Vec<u8>>>) -> rekordcrate::Result<()> {
    let mut taken: HashSet<Origin> =
        db.iter_rows::<pdb::Track>()?.map(|row| Ok(Origin::of(row))).collect()?;
    db.iter_rows::<pdb::Track>()?.filter(|row| Ok(row.unknown2 == 0)).for_each(|row| {
        let path = row.offsets.inner.file_path.clone().into_string().unwrap_or_default();
        let hash = Sha512::digest(path.to_lowercase());
        // As large as the numbers of rekordbox get, and never 0.
        let start = u32::from_le_bytes([hash[0], hash[1], hash[2], hash[3]]) & 0x0fff_ffff;
        let mut origin = Origin { collection: COLLECTION, number: start.max(1) };
        while !taken.insert(origin) {
            origin.number = origin.number % 0x0fff_ffff + 1;
        }
        row.unknown2 = origin.number;
        row.unknown3 = origin.collection as u16;
        row.unknown4 = (origin.collection >> 16) as u16;
        Ok(())
    })
}

/// The playlist with this name, one that is in no folder first.
pub(crate) fn same_name(stick: &Stick, name: &str) -> Option<u32> {
    let mut same: Vec<_> = stick
        .nodes
        .iter()
        .filter(|node| !node.folder && node.name.trim() == name.trim())
        .collect();
    same.sort_by_key(|node| node.parent.is_some());
    same.first().map(|node| node.id)
}

/// The rows of a playlist: those that are there are used again, then new ones
/// are added or those left over are taken out.
fn fill(db: &mut Database<Cursor<Vec<u8>>>, id: u32, tracks: &[u32]) -> rekordcrate::Result<()> {
    let mut count = 0;
    db.iter_rows::<PlaylistEntry>()?
        .filter(|row| Ok(row.playlist_id.0 == id))
        .for_each(|row| {
            // One past the end marks the row for the pass below.
            row.entry_index = count as u32 + 1;
            row.track_id = TrackId(tracks.get(count).copied().unwrap_or(0));
            count += 1;
            Ok(())
        })?;
    for (index, track) in tracks.iter().enumerate().skip(count) {
        db.add_row(PlaylistEntry {
            entry_index: index as u32 + 1,
            track_id: TrackId(*track),
            playlist_id: PlaylistTreeNodeId(id),
        })?;
    }
    if count <= tracks.len() {
        return Ok(());
    }
    let mut pages = db.iter_pages(PageType::Plain(PlainPageType::PlaylistEntries))?;
    while let Some(page) = pages.next()? {
        let PageContent::Data(content) = &mut page.content else {
            continue;
        };
        for group in &mut content.row_groups {
            for bit in 0..RowGroup::MAX_ROW_COUNT {
                let offset = group.row_offsets[RowGroup::MAX_ROW_COUNT - 1 - bit];
                let extra = group.row_presence_flags & 1 << bit != 0
                    && content
                        .rows
                        .get(&offset)
                        .and_then(pdb::RowVariant::from_row)
                        .is_some_and(|row: &PlaylistEntry| {
                            row.playlist_id.0 == id && row.entry_index as usize > tracks.len()
                        });
                if extra {
                    group.row_presence_flags &= !(1 << bit);
                    content.rows.remove(&offset);
                }
            }
        }
        let left = content.rows.len() as u16;
        page.header.packed_row_counts.set_num_rows_valid(left);
    }
    Ok(())
}

/// Our times as the player counts them.
fn shift(analysis: &Analysis, late: f64) -> Analysis {
    let mark = |mark: &Mark| Mark {
        start: mark.start + late,
        end: mark.end.map(|end| end + late),
    };
    Analysis {
        grid: analysis.grid.clone(),
        hot: analysis.hot.iter().map(|(pad, at)| (*pad, mark(at))).collect(),
        memory: analysis.memory.iter().map(mark).collect(),
        // An export does not write them.
        phrases: Vec::new(),
    }
}

/// `Contents`, the artist, the album, and the name of the file, as rekordbox
/// files a track.
fn shelf(tags: &Tags, source: &Path, turn: usize) -> PathBuf {
    let or = |name: String, other: &str| if name.is_empty() { other.to_string() } else { name };
    let stem = source.file_stem().unwrap_or_default().to_string_lossy();
    let end = source.extension().unwrap_or_default().to_string_lossy();
    let end = clean(&end, FILE).to_lowercase();
    let stem = or(clean(&stem, FILE), "Track");
    let name = if turn == 1 { format!("{stem}.{end}") } else { format!("{stem} ({turn}).{end}") };
    Path::new("Contents")
        .join(or(clean(&tags.artist, FOLDER), "UnknownArtist"))
        .join(or(clean(&tags.album, FOLDER), "UnknownAlbum"))
        .join(name)
}

/// A name every file system on a stick can hold.
fn clean(name: &str, most: usize) -> String {
    let name: String = name
        .trim()
        .chars()
        .map(|letter| match letter {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            letter if letter.is_control() => '_',
            letter => letter,
        })
        .take(most)
        .collect();
    let name = name.trim_end_matches(['.', ' ']);
    // Windows keeps these for itself, whatever follows the first dot.
    let first = name.split('.').next().unwrap_or_default().to_ascii_uppercase();
    let device = matches!(first.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (first.len() == 4
            && (first.starts_with("COM") || first.starts_with("LPT"))
            && first.ends_with(|letter: char| letter.is_ascii_digit()));
    if device { format!("_{name}") } else { name.into() }
}

fn device_path(file: &Path) -> String {
    file.components().fold(String::new(), |path, part| {
        path + "/" + &part.as_os_str().to_string_lossy()
    })
}

/// Bits in a sample. A compressed file has none of its own and counts as 16.
fn depth(bytes: &[u8]) -> u16 {
    if bytes.starts_with(b"fLaC") {
        return bytes
            .get(20..22)
            .map_or(16, |two| ((u16::from(two[0]) & 1) << 4 | u16::from(two[1]) >> 4) + 1);
    }
    if !bytes.starts_with(b"RIFF") {
        return 16;
    }
    let mut at = 12;
    while let Some(head) = bytes.get(at..at + 8) {
        if &head[..4] == b"fmt " {
            return bytes
                .get(at + 22..at + 24)
                .map_or(16, |two| u16::from_le_bytes([two[0], two[1]]));
        }
        let length = u32::from_le_bytes([head[4], head[5], head[6], head[7]]) as usize;
        at += 8 + length + length % 2;
    }
    16
}

fn index(colour: Colour) -> ColorIndex {
    match colour {
        Colour::Pink => ColorIndex::Pink,
        Colour::Red => ColorIndex::Red,
        Colour::Orange => ColorIndex::Orange,
        Colour::Yellow => ColorIndex::Yellow,
        Colour::Green => ColorIndex::Green,
        Colour::Aqua => ColorIndex::Aqua,
        Colour::Blue => ColorIndex::Blue,
        Colour::Purple => ColorIndex::Purple,
    }
}

/// `2026-12-26`, by the clock of Greenwich.
pub(crate) fn today() -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    date((now.as_secs() / 86_400) as i64)
}

/// The date this many days after 1 January 1970. Years are counted from March,
/// so the leap day is the last one.
fn date(days: i64) -> String {
    let days = days + 719_468;
    let era = days / 146_097;
    let day = days % 146_097;
    let year = (day - day / 1_460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let month = (5 * day + 2) / 153;
    let date = day - (153 * month + 2) / 5 + 1;
    let (month, next) = if month < 10 { (month + 3, 0) } else { (month - 9, 1) };
    format!("{:04}-{month:02}-{date:02}", year + era * 400 + next)
}

/// Write a file so that its real name always holds a whole one.
pub(crate) fn put(target: &Path, bytes: &[u8]) -> Result<(), Error> {
    let mut part = target.as_os_str().to_os_string();
    part.push(".part");
    let part = PathBuf::from(part);
    let written = fs::File::create(&part).and_then(|mut file| {
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&part, target)
    });
    if written.is_err() {
        let _ = fs::remove_file(&part);
    }
    written.map_err(disk)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Grid;

    const RATE: u32 = 44_100;

    struct Bench(PathBuf);

    impl Bench {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("dj-export-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(dir.join("music")).unwrap();
            Self(dir)
        }

        fn root(&self) -> PathBuf {
            self.0.join("stick")
        }

        fn open(&self) -> Export {
            fs::create_dir_all(self.root()).unwrap();
            Export::open(&self.root(), &self.0.join("stage")).unwrap()
        }

        /// Put a track on the stick, the way the host does it.
        fn add(&self, export: &mut Export, tags: &Tags, name: &str) -> u32 {
            let source = self.0.join("music").join(name);
            let bytes = format!("audio of {name}").into_bytes();
            fs::write(&source, &bytes).unwrap();
            let mut turns = 1..;
            let target = turns.find_map(|turn| export.place(tags, &source, turn)).unwrap();
            fs::create_dir_all(target.parent().unwrap()).unwrap();
            export.made(&target);
            fs::copy(&source, &target).unwrap();
            let frames = vec![[0.5; 2]; RATE as usize * 10];
            let sound = Sound { path: &source, bytes: &bytes, frames: &frames, sample_rate: RATE };
            export.add(tags, &target, &sound, &marks(120.0)).unwrap()
        }

        fn files(&self) -> Vec<PathBuf> {
            fn walk(folder: &Path, out: &mut Vec<PathBuf>) {
                for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
                    if entry.path().is_dir() {
                        walk(&entry.path(), out);
                    } else {
                        out.push(entry.path());
                    }
                }
            }
            let mut out = Vec::new();
            walk(&self.root(), &mut out);
            out.sort();
            out
        }
    }

    impl Drop for Bench {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn marks(bpm: f64) -> Analysis {
        Analysis {
            grid: Some(Grid::Fixed { bpm, first: 0.25 }),
            hot: vec![(0, Mark { start: 1.0, end: None })],
            memory: vec![Mark { start: 2.0, end: Some(4.0) }],
            phrases: Vec::new(),
        }
    }

    fn tags(title: &str) -> Tags {
        Tags {
            title: title.into(),
            artist: "AC/DC".into(),
            key: Some("F#m".into()),
            year: Some(1999),
            rating: 4,
            colour: Some(Colour::Aqua),
            ..Tags::default()
        }
    }

    #[test]
    fn a_playlist_on_an_empty_stick_reads_back() {
        let bench = Bench::new("empty");
        let mut export = bench.open();
        let one = bench.add(&mut export, &tags("One"), "one.wav");
        let two = bench.add(&mut export, &tags("Two"), "two.flac");
        export.playlist("Friday", &[two, one, two]).unwrap();
        export.save().unwrap();

        let stick = Stick::open(&bench.root()).unwrap();
        assert_eq!(stick.nodes.len(), 1);
        assert_eq!((stick.nodes[0].name.as_str(), &stick.nodes[0].tracks), ("Friday", &vec![two, one, two]));
        let track = stick.track(one).unwrap();
        assert_eq!(track.file, Path::new("Contents/AC_DC/UnknownAlbum/one.wav"));
        assert_eq!((track.title.as_str(), track.artist.as_str()), ("One", "AC/DC"));
        assert_eq!((track.key.as_deref(), track.year), (Some("F#m"), Some(1999)));
        assert_eq!((track.rating, track.colour), (4, Some(Colour::Aqua)));
        assert_eq!(stick.analysis(track), Some(marks(120.0)));
        assert!(!bench.0.join("stage").exists());
        let mut db = Database::open(
            Cursor::new(fs::read(bench.root().join(LIBRARY)).unwrap()),
            DatabaseType::Plain,
        )
        .unwrap();
        let events: Vec<u32> =
            db.iter_rows::<pdb::History>().unwrap().map(|row| Ok(row.num_tracks)).collect().unwrap();
        assert_eq!(events, [2], "one event, with the number of tracks");
        assert!(bench.root().join(TAG_LIBRARY).is_file(), "as on every stick of rekordbox");
        // The settings of the player are the DJ's own.
        assert!(!bench.root().join("PIONEER/MYSETTING.DAT").exists());
    }

    #[test]
    fn a_playlist_with_the_same_name_takes_the_new_tracks() {
        let bench = Bench::new("same");
        let mut export = bench.open();
        let ids: Vec<u32> = (0..40)
            .map(|index| bench.add(&mut export, &tags("T"), &format!("{index}.wav")))
            .collect();
        export.playlist("Friday", &ids).unwrap();
        export.save().unwrap();
        let list = |name: &str| {
            let stick = Stick::open(&bench.root()).unwrap();
            let node = stick.nodes.iter().find(|node| node.name == name).cloned();
            node.unwrap().tracks
        };
        let mut export = bench.open();
        export.playlist("Saturday", &ids[5..9]).unwrap();
        export.save().unwrap();
        for wanted in [ids[30..33].to_vec(), ids.repeat(3), vec![], vec![ids[7]]] {
            let mut export = bench.open();
            export.playlist("Friday", &wanted).unwrap();
            export.save().unwrap();
            assert_eq!(list("Friday"), wanted);
            assert_eq!(list("Saturday"), ids[5..9], "the other playlist is untouched");
        }
        assert!(bench.root().join("PIONEER/rekordbox/export.pdb.bak").is_file());
    }

    #[test]
    fn a_track_that_is_there_gets_new_marks_and_no_second_file() {
        let bench = Bench::new("known");
        let mut export = bench.open();
        let id = bench.add(&mut export, &tags("One"), "one.wav");
        export.playlist("Friday", &[id]).unwrap();
        export.save().unwrap();
        let before = bench.files();

        let mut export = bench.open();
        let source = bench.0.join("music/one.wav");
        let alike = export.alike(&tags("One"), &source);
        assert_eq!(alike, [(id, bench.root().join("Contents/AC_DC/UnknownAlbum/one.wav"))]);
        assert!(export.place(&tags("One"), &source, 1).is_none());
        assert!(export.update(id, &marks(125.0), 10.0).unwrap());
        // What rekordbox left there.
        let mut theirs = pages::no_tags().unwrap();
        theirs[20] = 9;
        fs::write(bench.root().join(TAG_LIBRARY), &theirs).unwrap();
        fs::write(bench.root().join(SYNC_STATE), b"state").unwrap();
        assert_eq!(Stick::open(&bench.root()).unwrap().analysis(
            Stick::open(&bench.root()).unwrap().track(id).unwrap()
        ), Some(marks(120.0)), "nothing changes before it is saved");
        export.playlist("Friday", &[id]).unwrap();
        export.save().unwrap();
        let stick = Stick::open(&bench.root()).unwrap();
        assert_eq!(stick.analysis(stick.track(id).unwrap()), Some(marks(125.0)));
        let backups = bench.files().len() - before.len();
        assert_eq!(backups, 3, "each library and the state, {:?}", bench.files());
        assert_eq!(fs::read(bench.root().join(TAG_LIBRARY)).unwrap(), theirs);
        assert!(!bench.root().join(SYNC_STATE).exists());
    }

    #[test]
    fn an_export_that_stops_leaves_the_stick_as_it_was() {
        let bench = Bench::new("stop");
        let mut export = bench.open();
        bench.add(&mut export, &tags("One"), "one.wav");
        drop(export);
        assert_eq!(fs::read_dir(bench.root()).unwrap().count(), 0);

        let mut export = bench.open();
        let id = bench.add(&mut export, &tags("One"), "one.wav");
        export.playlist("Friday", &[id]).unwrap();
        export.save().unwrap();
        let before = bench.files();
        let library = fs::read(bench.root().join(LIBRARY)).unwrap();
        let mut export = bench.open();
        bench.add(&mut export, &tags("Two"), "two.wav");
        export.update(id, &marks(99.0), 10.0).unwrap();
        drop(export);
        assert_eq!(bench.files(), before);
        assert_eq!(fs::read(bench.root().join(LIBRARY)).unwrap(), library);
    }

    /// The OneLibrary on the stick, in the clear.
    fn one(bench: &Bench) -> rusqlite::Connection {
        let file = fs::read(bench.root().join(ONE_LIBRARY)).unwrap();
        let (_, mut plain) = crate::cipher::Cipher::open(&file, b"").unwrap();
        plain[18..20].fill(1);
        let path = bench.0.join(format!("plain-{}.db", plain.len()));
        fs::write(&path, plain).unwrap();
        rusqlite::Connection::open(path).unwrap()
    }

    fn lists(bench: &Bench) -> Vec<(String, String)> {
        let db = one(bench);
        let mut rows = db
            .prepare(
                "SELECT p.name, ifnull(group_concat(c.title, ' ' ORDER BY n.sequenceNo), '') FROM playlist p
                 LEFT JOIN playlist_content n USING (playlist_id)
                 LEFT JOIN content c USING (content_id) GROUP BY playlist_id",
            )
            .unwrap();
        let rows = rows.query_map([], |row| Ok((row.get(0)?, row.get(1)?))).unwrap();
        rows.map(Result::unwrap).collect()
    }

    #[test]
    fn both_libraries_hold_the_same() {
        let bench = Bench::new("both");
        let text = |name: &str, tracks: &str| (name.to_string(), tracks.to_string());
        let mut export = bench.open();
        let one_id = bench.add(&mut export, &tags("One"), "one.wav");
        let two = bench.add(&mut export, &tags("Two"), "two.wav");
        export.playlist("Friday", &[two, one_id, two]).unwrap();
        export.save().unwrap();
        assert_eq!(lists(&bench), [text("Friday", "Two One Two")]);
        let row: (String, String, i64, i64, String) = one(&bench)
            .query_row(
                "SELECT a.name, k.name, bpmx100, color_id, analysisDataFilePath FROM content
                 JOIN artist a ON a.artist_id = artist_id_artist JOIN key k USING (key_id)
                 WHERE title = 'One'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
            )
            .unwrap();
        let folder = anlz_folder("/Contents/AC_DC/UnknownAlbum/one.wav");
        let analysis = format!("/PIONEER/USBANLZ/{folder}/ANLZ0000.DAT");
        assert_eq!(row, ("AC/DC".into(), "F#m".into(), 12_000, 6, analysis));

        // A stick from before there was a OneLibrary gets all its playlists,
        // or the newest players would not see the older ones.
        fs::remove_file(bench.root().join(ONE_LIBRARY)).unwrap();
        let mut export = bench.open();
        let three = bench.add(&mut export, &tags("Three"), "three.wav");
        export.playlist("Saturday", &[three]).unwrap();
        export.save().unwrap();
        assert_eq!(lists(&bench), [text("Friday", "Two One Two"), text("Saturday", "Three")]);

        // The same origin in both, and no two tracks with the same.
        let device = |bench: &Bench| {
            let mut out: Vec<Origin> = analysis_paths(&bench.root().join(LIBRARY))
                .unwrap()
                .into_values()
                .map(|(_, origin)| origin)
                .collect();
            out.sort_by_key(|origin| origin.number);
            out
        };
        let newest = |bench: &Bench| -> Vec<Origin> {
            one(bench)
                .prepare("SELECT masterDbId, masterContentId FROM content ORDER BY masterContentId")
                .unwrap()
                .query_map([], |row| Ok(Origin { collection: row.get(0)?, number: row.get(1)? }))
                .unwrap()
                .map(Result::unwrap)
                .collect()
        };
        let origins = device(&bench);
        assert_eq!(origins, newest(&bench));
        assert_eq!(origins.iter().collect::<HashSet<_>>().len(), 3);
        assert!(origins.iter().all(|origin| origin.collection == COLLECTION && origin.number > 0));

        // One that is there keeps what an export does not touch.
        let mut export = bench.open();
        export.playlist("Friday", &[three]).unwrap();
        export.save().unwrap();
        assert_eq!(lists(&bench), [text("Friday", "Three"), text("Saturday", "Three")]);
        assert_eq!((device(&bench), newest(&bench)), (origins.clone(), origins));
        let count: i64 = one(&bench)
            .query_row("SELECT numberOfContents FROM property", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 3);
    }

    #[test]
    fn a_damaged_library_is_not_replaced() {
        let bench = Bench::new("damaged-one");
        let mut export = bench.open();
        let id = bench.add(&mut export, &tags("One"), "one.wav");
        export.playlist("Friday", &[id]).unwrap();
        export.save().unwrap();
        let path = bench.root().join(ONE_LIBRARY);
        let mut file = fs::read(&path).unwrap();
        file[5_000] ^= 1;
        fs::write(&path, &file).unwrap();
        assert!(Export::open(&bench.root(), &bench.0.join("stage")).is_err());
        assert_eq!(fs::read(&path).unwrap(), file);

        let bench = Bench::new("damaged");
        let library = bench.root().join(LIBRARY);
        fs::create_dir_all(library.parent().unwrap()).unwrap();
        fs::write(&library, b"not a database").unwrap();
        assert!(Export::open(&bench.root(), &bench.0.join("stage")).is_err());
        assert_eq!(fs::read(&library).unwrap(), b"not a database");
    }

    #[test]
    fn names_fit_the_drive() {
        let path = |artist: &str, name: &str| {
            let tags = Tags { artist: artist.into(), ..Tags::default() };
            device_path(&shelf(&tags, Path::new(name), 1))
        };
        assert_eq!(path("a: b?", "x.MP3"), "/Contents/a_ b_/UnknownAlbum/x.mp3");
        assert_eq!(path("..", "x.mp3"), "/Contents/UnknownArtist/UnknownAlbum/x.mp3");
        assert_eq!(path("Con.", "nul.mp3"), "/Contents/_Con/UnknownAlbum/_nul.mp3");
        let long = path("Someone", &format!("{}.mp3", "é".repeat(60)));
        assert_eq!(long.chars().filter(|letter| *letter == 'é').count(), FILE);
        assert!(plays(Path::new("a.WAV")) && !plays(Path::new("a.ogg")));
    }

    #[test]
    fn dates_and_sample_sizes() {
        assert_eq!(date(0), "1970-01-01");
        assert_eq!(date(11_016), "2000-02-29");
        assert_eq!(date(20_813), "2026-12-26");
        let mut wav = b"RIFF\0\0\0\0WAVELIST\x03\0\0\0abc\0fmt \x10\0\0\0".to_vec();
        wav.extend([1, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 24, 0]);
        assert_eq!(depth(&wav), 24);
        assert_eq!(depth(b"ID3"), 16);
    }
}
