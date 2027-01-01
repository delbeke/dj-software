//! The mapping files: the ones that come with the app, and the user's own in
//! `Controllers`, in the folder with the settings.
//!
//! One file is one device. A file of the user goes before one that came with
//! the app, so a copy can be changed and the original stays. The folder is
//! looked at again while the app runs, so a file that is saved there works at
//! once. One that cannot be read keeps its last good version.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use dj_controllers::Map;

const FOLDER: &str = "Controllers";

/// A file as it was last read: when it was written, and how long it is.
type Stamp = (Option<SystemTime>, u64);

struct Own {
    path: PathBuf,
    /// Nothing when the file could not be opened, so it is tried again.
    stamp: Option<Stamp>,
    map: Option<Map>,
}

pub(crate) struct Shelf {
    folder: PathBuf,
    shipped: Map,
    /// By path, so the choice between two files for one device is always the same.
    own: Vec<Own>,
}

impl Shelf {
    /// The folder is beside the file with the settings. It is made, so that a
    /// file can be put in it.
    pub(crate) fn open(settings: &Path) -> Self {
        let folder = settings.with_file_name(FOLDER);
        if let Err(err) = std::fs::create_dir_all(&folder) {
            eprintln!("{}: {err}", folder.display());
        }
        let mut shelf = Self {
            folder,
            shipped: shipped(),
            own: Vec::new(),
        };
        shelf.refresh();
        shelf
    }

    /// The map to wait for while no controller is there.
    pub(crate) fn usual(&self) -> &Map {
        &self.shipped
    }

    /// Read the files that are new or changed since the last time.
    pub(crate) fn refresh(&mut self) {
        let Ok(entries) = std::fs::read_dir(&self.folder) else {
            self.own.clear();
            return;
        };
        let mut before = std::mem::take(&mut self.own);
        let mut paths: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.extension().is_some_and(|end| end.eq_ignore_ascii_case("toml")) && path.is_file()
            })
            .collect();
        paths.sort();
        for path in paths {
            let old = before
                .iter()
                .position(|own| own.path == path)
                .map(|at| before.swap_remove(at));
            self.own.push(read(path, old));
        }
    }

    /// The map for one of these MIDI ports. The user's own goes first, and then
    /// the one that names the port most exactly.
    pub(crate) fn choose(&self, ports: &[String]) -> Option<&Map> {
        let fits = |map: &&Map| ports.iter().any(|port| map.matches_port(port));
        self.own
            .iter()
            .filter_map(|own| own.map.as_ref())
            .filter(fits)
            // The last of equals is taken, and that has to be the first file.
            .rev()
            .max_by_key(|map| map.port.len())
            .or_else(|| Some(&self.shipped).filter(fits))
    }
}

fn read(path: PathBuf, old: Option<Own>) -> Own {
    let stamp = std::fs::metadata(&path)
        .ok()
        .map(|data| (data.modified().ok(), data.len()));
    let old = match old {
        Some(old) if stamp.is_some() && old.stamp == stamp => return old,
        old => old,
    };
    let (known, before, last) = match old {
        Some(old) => (true, old.stamp, old.map),
        None => (false, None, None),
    };
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            let map = match Map::parse(text.trim_start_matches('\u{feff}')) {
                Ok(map) => {
                    println!("mapping: {}", path.display());
                    Some(map)
                }
                Err(err) => {
                    eprintln!("{}: {err}", path.display());
                    last
                }
            };
            Own { path, stamp, map }
        }
        Err(err) => {
            // An editor can hold the file for a moment. Said once.
            if !known || before.is_some() {
                eprintln!("{}: {err}", path.display());
            }
            Own { path, stamp: None, map: last }
        }
    }
}

/// The map that came with the app. In the source folder the file there is used,
/// unless it has a mistake.
fn shipped() -> Map {
    Map::parse(&crate::default_map()).unwrap_or_else(|err| {
        eprintln!("{}: {err}", crate::DEFAULT_MAP);
        Map::parse(crate::BUILT_IN_MAP).expect("the built-in mapping is tested")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("dj-maps-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn shelf(&self) -> Shelf {
            Shelf::open(&self.0.join("dj.toml"))
        }

        fn write(&self, file: &str, text: &str) {
            std::fs::write(self.0.join(FOLDER).join(file), text).unwrap();
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn map(name: &str, port: &str) -> String {
        format!("name = \"{name}\"\nmatch = \"{port}\"\n")
    }

    fn chosen(shelf: &Shelf, ports: &[&str]) -> Option<String> {
        let ports: Vec<String> = ports.iter().map(|port| port.to_string()).collect();
        shelf.choose(&ports).map(|map| map.name.clone())
    }

    #[test]
    fn the_map_follows_the_port() {
        let folder = Folder::new("port");
        let mut shelf = folder.shelf();
        folder.write("b.toml", &map("Mine", "Mixtour"));
        folder.write("notes.txt", "not a mapping");
        shelf.refresh();
        assert_eq!(chosen(&shelf, &["DDJ-FLX4"]).as_deref(), Some("DDJ-FLX4"));
        assert_eq!(chosen(&shelf, &["Synth", "RELOOP MIXTOUR"]).as_deref(), Some("Mine"));
        assert_eq!(chosen(&shelf, &["Synth"]), None);
        assert_eq!(chosen(&shelf, &[]), None);
    }

    #[test]
    fn an_own_map_goes_first_then_the_closest_name_then_the_first_file() {
        let folder = Folder::new("order");
        let mut shelf = folder.shelf();
        folder.write("a.toml", &map("Short", "DDJ"));
        shelf.refresh();
        assert_eq!(chosen(&shelf, &["DDJ-FLX4"]).as_deref(), Some("Short"));
        folder.write("b.toml", &map("Close", "FLX4"));
        folder.write("c.toml", &map("Later", "flx4"));
        shelf.refresh();
        assert_eq!(chosen(&shelf, &["DDJ-FLX4"]).as_deref(), Some("Close"));
    }

    #[test]
    fn a_mistake_keeps_the_last_good_version_and_a_removed_file_is_gone() {
        let folder = Folder::new("mistake");
        let mut shelf = folder.shelf();
        folder.write("a.toml", &format!("\u{feff}{}", map("Good", "FLX4")));
        shelf.refresh();
        assert_eq!(chosen(&shelf, &["DDJ-FLX4"]).as_deref(), Some("Good"));
        folder.write("a.toml", "name = ");
        shelf.refresh();
        assert_eq!(chosen(&shelf, &["DDJ-FLX4"]).as_deref(), Some("Good"));
        folder.write("a.toml", &map("Better", "FLX4"));
        shelf.refresh();
        assert_eq!(chosen(&shelf, &["DDJ-FLX4"]).as_deref(), Some("Better"));
        std::fs::remove_file(folder.0.join(FOLDER).join("a.toml")).unwrap();
        shelf.refresh();
        assert_eq!(chosen(&shelf, &["DDJ-FLX4"]).as_deref(), Some("DDJ-FLX4"));
    }

    #[test]
    fn a_file_that_was_wrong_from_the_start_leaves_the_shipped_map() {
        let folder = Folder::new("wrong");
        let mut shelf = folder.shelf();
        folder.write("a.toml", "match = \"FLX4\"");
        shelf.refresh();
        assert_eq!(chosen(&shelf, &["DDJ-FLX4"]).as_deref(), Some("DDJ-FLX4"));
    }

    #[test]
    fn the_built_in_map_is_read() {
        Map::parse(crate::BUILT_IN_MAP).unwrap();
    }
}
