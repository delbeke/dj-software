//! Reads and writes the USB sticks rekordbox prepares for CDJ and XDJ players.
//!
//! A stick holds the audio under `Contents`, the tracks and playlists in
//! `PIONEER/rekordbox/export.pdb`, and the beat grid and the cues of each
//! track in its own analysis files under `PIONEER/USBANLZ`. `rekordcrate`
//! parses those files. This crate turns them into plain values, in seconds on
//! the timeline of our own decoder ([`mp3`] says why that is not always
//! rekordbox's). Reading never changes a stick; [`Export`] is the one part that
//! writes. The catalogue is not opened here.
//!
//! What a stick says is not trusted: a path that leaves the stick is dropped.

mod analysis;
mod anlz;
mod cipher;
mod key;
mod mp3;
mod one_library;
mod pages;
mod phrases;
mod picture;
mod write;

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs::File;
use std::io::BufReader;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Component, Path, PathBuf};

use fallible_iterator::FallibleIterator;
use rekordcrate::device::layout::anlz_folder;
use rekordcrate::device::PlaylistNode;
use rekordcrate::pdb::io::Database;
use rekordcrate::pdb::{self, DatabaseType};
use rekordcrate::util::ColorIndex;
use rekordcrate::DeviceExport;

pub use analysis::{Analysis, Grid, Mark};
pub use anlz::MEMORY_CUES;
pub use phrases::{Phrase, KINDS as PHRASE_KINDS};
pub use picture::Picture;
pub use write::{plays, Export, Sound, Tags};

const LIBRARY: &str = "PIONEER/rekordbox/export.pdb";
const ONE_LIBRARY: &str = "PIONEER/rekordbox/exportLibrary.db";
/// The tags of the Device Library. Every stick of rekordbox has it.
const TAG_LIBRARY: &str = "PIONEER/rekordbox/exportExt.pdb";
/// What rekordbox 7.3 and later remember of the last time they made both
/// libraries the same.
const SYNC_STATE: &str = "PIONEER/rekordbox/exportSyncCore.db";

#[derive(Debug)]
pub enum Error {
    /// No rekordbox library in this folder.
    NotAStick,
    /// Only the library of the newest players is there. An import does not
    /// read it yet.
    OneLibraryOnly,
    Unreadable(String),
    Unwritable(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAStick => f.write_str("there is no rekordbox export here"),
            Self::OneLibraryOnly => f.write_str(
                "this stick only has a OneLibrary, which cannot be read yet. \
                 Export it again with rekordbox 7.2.11 or later, which writes both libraries",
            ),
            Self::Unreadable(why) => write!(f, "the rekordbox library cannot be read: {why}"),
            Self::Unwritable(why) => write!(f, "the drive cannot be written: {why}"),
        }
    }
}

impl std::error::Error for Error {}

/// The eight track colours of rekordbox.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Colour {
    Pink,
    Red,
    Orange,
    Yellow,
    Green,
    Aqua,
    Blue,
    Purple,
}

/// A track as the stick lists it. Empty text means the stick has none.
#[derive(Debug, Clone, PartialEq)]
pub struct Track {
    pub id: u32,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub genre: String,
    pub label: String,
    pub comment: String,
    pub year: Option<i64>,
    /// A note name such as `F#m`, whichever way rekordbox was set to show it.
    pub key: Option<String>,
    /// Stars, 0 to 5.
    pub rating: u8,
    pub colour: Option<Colour>,
    /// The audio file, relative to the stick.
    pub file: PathBuf,
    /// The analysis folders to look in, relative to the stick.
    analysis: Vec<PathBuf>,
}

/// A folder or a playlist. A parent comes before what it holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub id: u32,
    pub parent: Option<u32>,
    pub name: String,
    pub folder: bool,
    /// Track ids in playlist order. A folder has none.
    pub tracks: Vec<u32>,
}

#[derive(Debug)]
pub struct Stick {
    root: PathBuf,
    pub nodes: Vec<Node>,
    tracks: HashMap<u32, Track>,
}

/// Whether rekordbox has prepared this folder or drive.
pub fn is_stick(root: &Path) -> bool {
    root.join(LIBRARY).is_file() || root.join(ONE_LIBRARY).is_file()
}

impl Stick {
    pub fn open(root: &Path) -> Result<Self, Error> {
        if !root.join(LIBRARY).is_file() {
            return Err(if root.join(ONE_LIBRARY).is_file() {
                Error::OneLibraryOnly
            } else {
                Error::NotAStick
            });
        }
        // A damaged file must not take the host down with it.
        catch_unwind(AssertUnwindSafe(|| Self::read(root)))
            .unwrap_or_else(|_| Err(Error::Unreadable("it is damaged".into())))
    }

    fn read(root: &Path) -> Result<Self, Error> {
        let unreadable = |err: rekordcrate::Error| Error::Unreadable(err.to_string());
        let analysis = analysis_paths(&root.join(LIBRARY))?;
        let mut export = DeviceExport::open(root).map_err(unreadable)?;
        let mut tracks = HashMap::new();
        for (id, track) in export.tracks().map_err(unreadable)? {
            let Some(file) = inside(&track.file_path) else {
                continue;
            };
            // The stored path first. Some players work the folder out from
            // the audio path instead, so that is the second place to look.
            let mut folders: Vec<PathBuf> = analysis
                .get(&id.0)
                .and_then(|(path, _)| inside(path))
                .and_then(|path| path.parent().map(Path::to_path_buf))
                .into_iter()
                .collect();
            let derived = Path::new("PIONEER/USBANLZ").join(anlz_folder(&track.file_path));
            if !folders.contains(&derived) {
                folders.push(derived);
            }
            tracks.insert(
                id.0,
                Track {
                    id: id.0,
                    title: track.title,
                    artist: track.artist,
                    album: track.album,
                    genre: track.genre,
                    label: track.label,
                    comment: track.comment,
                    year: (track.year > 0).then_some(i64::from(track.year)),
                    key: key::note_name(&track.key),
                    rating: track.rating.to_byte().min(5),
                    colour: colour(&track.color),
                    file,
                    analysis: folders,
                },
            );
        }
        let tree = export.playlists().map_err(unreadable)?;
        let mut nodes = Vec::new();
        let mut seen = HashSet::new();
        flatten(&mut export, &tree, None, &mut seen, &mut nodes).map_err(unreadable)?;
        Ok(Self {
            root: root.to_path_buf(),
            nodes,
            tracks,
        })
    }

    pub fn track(&self, id: u32) -> Option<&Track> {
        self.tracks.get(&id)
    }

    /// Where the track's audio is on the stick.
    pub fn path(&self, track: &Track) -> PathBuf {
        self.root.join(&track.file)
    }

    /// The grid, the cues, and the phrases rekordbox or a player stored for this track.
    /// Nothing when the stick has no analysis for it.
    pub fn analysis(&self, track: &Track) -> Option<Analysis> {
        let folder = track
            .analysis
            .iter()
            .map(|folder| self.root.join(folder))
            .find(|folder| folder.join("ANLZ0000.DAT").is_file())?;
        let audio = self.path(track);
        catch_unwind(AssertUnwindSafe(|| analysis::read(&folder, &audio)))
            .ok()
            .flatten()
    }
}

/// The collection a track came from, and its number there. rekordbox knows a
/// track in both libraries by these.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
struct Origin {
    collection: u32,
    number: u32,
}

impl Origin {
    fn of(row: &pdb::Track) -> Self {
        Self {
            collection: u32::from(row.unknown3) | u32::from(row.unknown4) << 16,
            number: row.unknown2,
        }
    }
}

/// The analysis file of each track, and where it came from. The friendlier
/// rows leave these out.
fn analysis_paths(library: &Path) -> Result<HashMap<u32, (String, Origin)>, Error> {
    let unreadable = |err: rekordcrate::Error| Error::Unreadable(err.to_string());
    let file = File::open(library).map_err(|err| Error::Unreadable(err.to_string()))?;
    let mut db = Database::open_non_persistent(BufReader::new(file), DatabaseType::Plain)
        .map_err(unreadable)?;
    let rows = db.iter_rows::<pdb::Track>().map_err(unreadable)?;
    rows.map(|row| {
        let path = row.offsets.inner.analyze_path.clone();
        Ok((row.id.0, (path.into_string().unwrap_or_default(), Origin::of(row))))
    })
    .collect()
    .map_err(unreadable)
}

fn flatten(
    export: &mut DeviceExport,
    level: &[PlaylistNode],
    parent: Option<u32>,
    seen: &mut HashSet<u32>,
    out: &mut Vec<Node>,
) -> rekordcrate::Result<()> {
    for node in level {
        let (id, name, children) = match node {
            PlaylistNode::Folder(folder) => (folder.id, &folder.name, Some(&folder.children)),
            PlaylistNode::Playlist(playlist) => (playlist.id, &playlist.name, None),
        };
        if !seen.insert(id.0) {
            continue;
        }
        let tracks = if children.is_some() {
            Vec::new()
        } else {
            export.playlist_tracks(id)?.into_iter().map(|id| id.0).collect()
        };
        out.push(Node {
            id: id.0,
            parent,
            name: name.clone(),
            folder: children.is_some(),
            tracks,
        });
        if let Some(children) = children {
            flatten(export, children, Some(id.0), seen, out)?;
        }
    }
    Ok(())
}

/// A path from the stick, relative to it. Nothing when it is empty or climbs
/// out of the stick.
fn inside(path: &str) -> Option<PathBuf> {
    let relative = path.trim_start_matches('/');
    let mut out = PathBuf::new();
    for part in Path::new(relative).components() {
        match part {
            // A colon would name another drive or a hidden stream on Windows.
            Component::Normal(name) if !name.to_string_lossy().contains(':') => out.push(name),
            _ => return None,
        }
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

fn colour(index: &ColorIndex) -> Option<Colour> {
    Some(match index {
        ColorIndex::None => return None,
        ColorIndex::Pink => Colour::Pink,
        ColorIndex::Red => Colour::Red,
        ColorIndex::Orange => Colour::Orange,
        ColorIndex::Yellow => Colour::Yellow,
        ColorIndex::Green => Colour::Green,
        ColorIndex::Aqua => Colour::Aqua,
        ColorIndex::Blue => Colour::Blue,
        ColorIndex::Purple => Colour::Purple,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_from_the_stick_stays_on_the_stick() {
        assert_eq!(inside("/Contents/A/b.mp3"), Some(PathBuf::from("Contents/A/b.mp3")));
        for bad in ["", "/", "/../x.mp3", "/Contents/../../x.mp3", "C:/x.mp3", "/a/b.mp3:c"] {
            assert_eq!(inside(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_folder_without_an_export_is_refused() {
        let dir = std::env::temp_dir().join(format!("dj-no-stick-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("PIONEER/rekordbox")).unwrap();
        assert!(matches!(Stick::open(&dir), Err(Error::NotAStick)));
        std::fs::write(dir.join(ONE_LIBRARY), b"x").unwrap();
        assert!(matches!(Stick::open(&dir), Err(Error::OneLibraryOnly)));
        std::fs::write(dir.join(LIBRARY), b"not a database").unwrap();
        assert!(matches!(Stick::open(&dir), Err(Error::Unreadable(_))));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn playlists_keep_their_folders_and_their_order() {
        let dir = std::env::temp_dir().join(format!("dj-stick-{}", std::process::id()));
        let mut export = DeviceExport::create(&dir).unwrap();
        let mut add = |title: &str| {
            let track = rekordcrate::Track {
                title: title.into(),
                artist: "Someone".into(),
                key: "11A".into(),
                year: 1999,
                file_path: format!("/Contents/{title}.mp3"),
                ..Default::default()
            };
            export.add_track(&track).unwrap().id
        };
        let (one, two) = (add("One"), add("Two"));
        let root = rekordcrate::PlaylistTreeNodeId::root();
        let folder = export.create_playlist_folder("Sets", root).unwrap();
        let list = export.create_playlist("Friday", folder).unwrap();
        for id in [two, one, two] {
            export.add_track_to_playlist(list, id).unwrap();
        }
        export.save().unwrap();

        assert!(is_stick(&dir));
        let stick = Stick::open(&dir).unwrap();
        assert_eq!(stick.nodes.len(), 2);
        assert!(stick.nodes[0].folder);
        assert_eq!(stick.nodes[1].parent, Some(stick.nodes[0].id));
        assert_eq!(stick.nodes[1].tracks, [two.0, one.0, two.0]);
        let track = stick.track(one.0).unwrap();
        assert_eq!((track.title.as_str(), track.year), ("One", Some(1999)));
        assert_eq!(track.key.as_deref(), Some("F#m"));
        assert_eq!(stick.analysis(track), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
