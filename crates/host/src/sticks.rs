//! Playlists from a rekordbox stick into the catalogue. [`export`] is the way
//! back.
//!
//! For an import the stick is only read. Its audio is copied into the imports folder, one
//! folder per stick, so nothing in the catalogue points at a drive that can be
//! pulled out. A track the catalogue already has, by its audio, is not copied.
//!
//! What the DJ has here wins. An imported cue takes an empty pad, and an
//! imported grid takes the place of one the analyser measured, never of one
//! set by hand. The names and the rating are only taken for a new track.
//! Phrases always come over, because nobody edits them here. An import can also
//! bring the phrases alone, for the tracks the catalogue already has.
//!
//! A run works on its own thread. It takes the catalogue for one track at a
//! time and never while it copies, so a LOAD does not wait for a stick.

mod export;
mod pace;

use std::collections::HashMap;
use std::fs::File;
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Instant;

use dj_library::{audio_hash, read_tags, Beat, CueKind, Grid, Library, NodeKind, Phrase, Query, TrackEdit};
use dj_pioneer::{Analysis, Colour, Mark, Stick};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::analysis::Batch;
use crate::pane::catalogue_changed;
use crate::screen::{json_body, Reply};

/// Two marks closer than this are the same one. rekordbox rounds to 1 ms.
const SAME_MARK: f64 = 0.002;
/// Windows takes a file for a stick faster than the stick does, and catches up
/// when it is closed. Waiting for the stick this often keeps the progress and
/// a cancel honest.
const SETTLE: usize = 4 << 20;

type OnDeck = dyn Fn(i64) -> bool + Send + Sync;

pub(crate) struct Sticks {
    shared: Arc<Shared>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

struct Shared {
    imports: Option<PathBuf>,
    library: Arc<Mutex<Library>>,
    batch: Batch,
    /// A deck writes its own cues back when it lets go of a track, over
    /// anything written meanwhile.
    on_deck: Box<OnDeck>,
    run: Mutex<Run>,
    cancel: AtomicBool,
}

/// The current run, or how the last one ended.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Run {
    running: bool,
    /// The run writes a stick instead of reading one.
    export: bool,
    cancelled: bool,
    /// The playlist that goes over, or how many when there are more.
    what: String,
    /// The name of the stick.
    drive: String,
    done: usize,
    total: usize,
    title: String,
    /// Copied into the imports folder, or onto the stick.
    added: usize,
    /// Already there.
    known: usize,
    /// Nothing but phrases comes over: no audio, cues, grids, or playlists.
    phrases_only: bool,
    /// Tracks whose phrases came over.
    phrases: usize,
    /// The playlists that were made, or were already there with these tracks.
    playlists: Vec<i64>,
    /// Tracks that did not come over, or not completely.
    notes: Vec<Note>,
    /// Why the whole run stopped.
    error: Option<String>,
    /// How much of the work is done, from 0 to 1.
    part: f64,
    /// Seconds. Nothing while the speed is not known.
    left_seconds: Option<u64>,
    #[serde(skip)]
    pace: pace::Pace,
    /// When the first track started.
    #[serde(skip)]
    began: Option<Instant>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
struct Note {
    title: String,
    reason: String,
}

#[derive(Deserialize)]
struct Open {
    path: PathBuf,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Import {
    path: PathBuf,
    playlists: Vec<u32>,
    #[serde(default)]
    phrases_only: bool,
}

impl Sticks {
    pub(crate) fn new(
        imports: Option<PathBuf>,
        library: Arc<Mutex<Library>>,
        batch: Batch,
        on_deck: impl Fn(i64) -> bool + Send + Sync + 'static,
    ) -> Self {
        Self {
            shared: Arc::new(Shared {
                imports,
                library,
                batch,
                on_deck: Box::new(on_deck),
                run: Mutex::new(Run::default()),
                cancel: AtomicBool::new(false),
            }),
            worker: Mutex::new(None),
        }
    }

    /// | Request | Body | Effect |
    /// |---|---|---|
    /// | `POST /api/sticks` | | The drives rekordbox has prepared |
    /// | `POST /api/sticks/open` | `path` | The playlists on one |
    /// | `POST /api/sticks/import` | `path, playlists, phrasesOnly` | Start a run |
    /// | `POST /api/sticks/targets` | | The drives a playlist can go to |
    /// | `POST /api/sticks/export` | `path, node` | Start a run the other way |
    /// | `POST /api/sticks/run` | | How far the run is |
    /// | `POST /api/sticks/cancel` | | Stop it. What is copied stays |
    pub(crate) fn answer(&self, method: &str, path: &str, body: &[u8]) -> Option<Reply> {
        let route = path.strip_prefix("/api/sticks")?;
        if method != "POST" {
            return None;
        }
        let bad = |err: serde_json::Error| Reply::text(400, "Bad Request", &err.to_string());
        Some(match route {
            "" => {
                let found: Vec<_> = drives()
                    .into_iter()
                    .map(|(root, _)| root)
                    .filter(|root| dj_pioneer::is_stick(root))
                    .map(|root| json!({ "name": stick_name(&root), "path": root }))
                    .collect();
                json_body(200, "OK", &json!(found))
            }
            "/open" => match serde_json::from_slice::<Open>(body) {
                Ok(asked) => self.open(&asked.path),
                Err(err) => bad(err),
            },
            "/import" => match serde_json::from_slice::<Import>(body) {
                Ok(asked) => self.start(false, move |shared| shared.import(&asked)),
                Err(err) => bad(err),
            },
            "/targets" => json_body(200, "OK", &json!(export::targets())),
            "/export" => match serde_json::from_slice::<export::Asked>(body) {
                Ok(asked) => self.start(true, move |shared| shared.export(&asked)),
                Err(err) => bad(err),
            },
            "/run" => json_body(200, "OK", &json!(self.shared.look())),
            "/cancel" => {
                self.shared.cancel.store(true, Ordering::Release);
                json_body(200, "OK", &json!({}))
            }
            _ => return None,
        })
    }

    fn open(&self, root: &Path) -> Reply {
        let stick = match Stick::open(root) {
            Ok(stick) => stick,
            Err(err) => return Reply::text(422, "Unprocessable Content", &err.to_string()),
        };
        let nodes: Vec<_> = stick
            .nodes
            .iter()
            .map(|node| {
                json!({
                    "id": node.id,
                    "parentId": node.parent,
                    "name": node.name,
                    "folder": node.folder,
                    "tracks": node.tracks.len(),
                })
            })
            .collect();
        let name = stick_name(root);
        let folder = self.shared.imports.as_ref().map(|imports| imports.join(&name));
        json_body(200, "OK", &json!({ "name": name, "nodes": nodes, "folder": folder }))
    }

    fn start(
        &self,
        export: bool,
        work: impl FnOnce(&Shared) -> Result<(), String> + Send + 'static,
    ) -> Reply {
        let Ok(mut worker) = self.worker.lock() else {
            return Reply::text(500, "Internal Server Error", "stick lock");
        };
        if worker.as_ref().is_some_and(|worker| !worker.is_finished()) {
            return Reply::text(409, "Conflict", "an import or export is already running");
        }
        self.shared.cancel.store(false, Ordering::Release);
        self.shared.note(|run| {
            *run = Run {
                running: true,
                export,
                ..Run::default()
            };
        });
        let shared = Arc::clone(&self.shared);
        let spawned = std::thread::Builder::new()
            .name("stick".into())
            .spawn(move || {
                let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    work(&shared)
                }))
                .unwrap_or_else(|_| {
                    let run = if export { "export" } else { "import" };
                    Err(format!("the {run} stopped unexpectedly"))
                });
                shared.note(|run| {
                    run.running = false;
                    run.title.clear();
                    run.error = ended.err();
                });
                catalogue_changed();
            });
        match spawned {
            Ok(handle) => {
                *worker = Some(handle);
                json_body(202, "Accepted", &json!({}))
            }
            Err(err) => {
                self.shared.note(|run| *run = Run::default());
                Reply::text(500, "Internal Server Error", &err.to_string())
            }
        }
    }

    /// Stop a run and wait until its file is closed.
    pub(crate) fn shutdown(&self) {
        self.shared.cancel.store(true, Ordering::Release);
        let handle = self.worker.lock().ok().and_then(|mut worker| worker.take());
        if let Some(handle) = handle {
            let _ = handle.join();
        }
    }
}

impl Shared {
    fn look(&self) -> Run {
        let mut run = self.run.lock().map(|run| run.clone()).unwrap_or_default();
        run.part = run.pace.part();
        run.left_seconds = run
            .began
            .filter(|_| run.running)
            .and_then(|began| run.pace.left(began.elapsed()));
        run
    }

    fn note(&self, change: impl FnOnce(&mut Run)) {
        if let Ok(mut run) = self.run.lock() {
            change(&mut run);
        }
    }

    fn stopped(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }

    fn library(&self) -> Result<std::sync::MutexGuard<'_, Library>, String> {
        self.library.lock().map_err(|_| "catalogue lock".to_string())
    }

    fn import(&self, asked: &Import) -> Result<(), String> {
        let imports = self
            .imports
            .as_ref()
            .ok_or("set library.imports in dj.toml to the folder for imported music")?;
        let stick = Stick::open(&asked.path).map_err(|err| err.to_string())?;
        let name = stick_name(&asked.path);
        let folder = imports.join(&name);
        self.note(|run| run.phrases_only = asked.phrases_only);
        if !asked.phrases_only {
            std::fs::create_dir_all(&folder)
                .map_err(|err| format!("{} cannot be made: {err}", folder.display()))?;
        }

        let chosen: Vec<&dj_pioneer::Node> = stick
            .nodes
            .iter()
            .filter(|node| !node.folder && asked.playlists.contains(&node.id))
            .collect();
        let mut wanted: Vec<u32> = Vec::new();
        for id in chosen.iter().flat_map(|node| &node.tracks) {
            if !wanted.contains(id) {
                wanted.push(*id);
            }
        }
        let sizes: Vec<_> = wanted
            .iter()
            .map(|id| {
                let track = stick.track(*id);
                let size = track.map_or(0, |track| size(&stick.path(track)));
                let there = asked.phrases_only
                    || track.is_some_and(|track| folder.join(shelf(&track.file)).is_file());
                (size, there)
            })
            .collect();
        let what = match chosen[..] {
            [node] => node.name.clone(),
            _ => format!("{} playlists", chosen.len()),
        };
        self.begin(what, &asked.path, sizes);

        let mut placed: HashMap<u32, i64> = HashMap::new();
        for id in wanted {
            if self.stopped() {
                break;
            }
            let Some(track) = stick.track(id) else {
                self.refuse("A track", "the stick lists it without a file");
                self.stepped();
                continue;
            };
            let title = if track.title.is_empty() {
                track.file.file_stem().unwrap_or_default().to_string_lossy().into_owned()
            } else {
                track.title.clone()
            };
            self.note(|run| run.title = title.clone());
            let brought = if asked.phrases_only {
                self.bring_phrases(&stick, track).map(Some)
            } else {
                self.bring(&stick, track, imports, &folder, &title)
            };
            match brought {
                Ok(Some(ours)) => {
                    placed.insert(id, ours);
                }
                // Cancelled halfway a file.
                Ok(None) => break,
                Err(reason) => self.refuse(&title, &reason),
            }
            self.stepped();
            catalogue_changed();
        }
        if self.stopped() {
            // A playlist with a part of its tracks looks like a whole one.
            self.note(|run| run.cancelled = true);
            return Ok(());
        }
        self.note(|run| run.title.clear());
        if asked.phrases_only {
            return Ok(());
        }
        for node in chosen {
            let tracks: Vec<i64> = node
                .tracks
                .iter()
                .filter_map(|id| placed.get(id).copied())
                .collect();
            if tracks.is_empty() && !node.tracks.is_empty() {
                continue;
            }
            let made = place(&mut *self.library()?, &stick, &name, node, &tracks)
                .map_err(|err| err.to_string())?;
            self.note(|run| run.playlists.push(made));
        }
        Ok(())
    }

    /// What the run is about to do, once that is known.
    fn begin(&self, what: String, root: &Path, sizes: Vec<(u64, bool)>) {
        let drive = stick_name(root);
        self.note(|run| {
            run.what = what;
            run.drive = drive;
            run.total = sizes.len();
            run.pace = pace::Pace::new(sizes);
            run.began = Some(Instant::now());
        });
    }

    /// A track is finished, or left out.
    fn stepped(&self) {
        self.note(|run| {
            run.done += 1;
            run.pace.next();
        });
    }

    fn refuse(&self, title: &str, reason: &str) {
        self.note(|run| {
            run.notes.push(Note {
                title: title.into(),
                reason: reason.into(),
            });
        });
    }

    /// Only the phrases of one track, for a track the catalogue has.
    fn bring_phrases(&self, stick: &Stick, track: &dj_pioneer::Track) -> Result<i64, String> {
        let (_, hash) = heard(stick, track)?;
        let known = self.library()?.track_with_hash(&hash).map_err(|err| err.to_string())?;
        let id = known.ok_or("it is not in your library")?;
        let analysis = stick.analysis(track).filter(|analysis| !analysis.phrases.is_empty());
        self.phrase(id, &analysis.ok_or("the stick has no phrases for it")?)?;
        Ok(id)
    }

    /// One track into the catalogue. Nothing when the run was cancelled.
    fn bring(
        &self,
        stick: &Stick,
        track: &dj_pioneer::Track,
        imports: &Path,
        folder: &Path,
        title: &str,
    ) -> Result<Option<i64>, String> {
        let (source, hash) = heard(stick, track)?;
        let known = {
            let library = self.library()?;
            let id = library.track_with_hash(&hash).map_err(|err| err.to_string())?;
            match id {
                Some(id) => {
                    let file = library.existing_path(id).map_err(|err| err.to_string())?;
                    Some((id, file.is_some()))
                }
                None => None,
            }
        };
        let id = match known {
            Some((id, true)) => {
                self.note(|run| {
                    run.known += 1;
                    run.pace.known(true);
                });
                id
            }
            _ => {
                self.note(|run| run.pace.known(false));
                let Some(file) = self.copy(&source, &folder.join(shelf(&track.file)), &hash)? else {
                    return Ok(None);
                };
                let id = self.file_into(&file, imports)?;
                if known.is_none() {
                    self.describe(id, &file, track)?;
                }
                self.note(|run| run.added += 1);
                id
            }
        };
        let analysis = stick.analysis(track);
        if let Some(analysis) = &analysis {
            // A deck does not write these back, so it may hold the track.
            if let Err(reason) = self.phrase(id, analysis) {
                self.refuse(title, &format!("its phrases did not come over: {reason}"));
            }
        }
        if (self.on_deck)(id) {
            self.refuse(title, "it is on a deck, so its cues and grid were left alone");
        } else if let Some(analysis) = &analysis {
            self.mark(id, analysis)?;
        } else {
            self.refuse(title, "the stick has no grid or cues for it");
        }
        // The picture and the loudness are still ours to measure.
        self.batch.enqueue(&[id]);
        Ok(Some(id))
    }

    fn file_into(&self, file: &Path, imports: &Path) -> Result<i64, String> {
        let text = |err: dj_library::Error| err.to_string();
        let mut library = self.library()?;
        let (root, relative) = match library.root_of(file).map_err(text)? {
            Some(placed) => placed,
            None => {
                library.add_root(imports).map_err(text)?;
                library
                    .root_of(file)
                    .map_err(text)?
                    .ok_or("the imports folder is not a library folder")?
            }
        };
        library.import_file(root, &relative).map_err(text)
    }

    /// Copy under a name of its own, by way of a `.part` file, so a file with
    /// its real name is always whole. A file that is already there with the
    /// same audio is used as it is.
    fn copy(
        &self,
        source: &Path,
        wanted: &Path,
        hash: &[u8; 32],
    ) -> Result<Option<PathBuf>, String> {
        let mut target = wanted.to_path_buf();
        let mut number = 2;
        while target.exists() {
            if audio_hash(&target).is_ok_and(|there| there == *hash) {
                return Ok(Some(target));
            }
            let stem = wanted.file_stem().unwrap_or_default().to_string_lossy();
            let end = wanted.extension().unwrap_or_default().to_string_lossy();
            target = wanted.with_file_name(format!("{stem} ({number}).{end}"));
            number += 1;
        }
        Ok(self.pour_whole(source, &target)?.then_some(target))
    }

    /// Copy by way of a `.part` file. `false` is a cancel, and leaves nothing.
    fn pour_whole(&self, source: &Path, target: &Path) -> Result<bool, String> {
        let text = |err: std::io::Error| match err.kind() {
            ErrorKind::StorageFull => "the disk is full".to_string(),
            _ => err.to_string(),
        };
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(text)?;
        }
        let mut part = target.as_os_str().to_os_string();
        part.push(".part");
        let part = PathBuf::from(part);
        let copied = self.pour(source, &part);
        if !matches!(copied, Ok(true)) {
            let _ = std::fs::remove_file(&part);
            return copied.map_err(text);
        }
        std::fs::rename(&part, target).map_err(text)?;
        Ok(true)
    }

    /// Whether the whole file went over. `false` is a cancel.
    fn pour(&self, source: &Path, target: &Path) -> std::io::Result<bool> {
        let mut from = File::open(source)?;
        let mut to = File::create(target)?;
        let mut block = vec![0u8; 1 << 20];
        let mut loose = 0;
        loop {
            if self.stopped() {
                return Ok(false);
            }
            let read = from.read(&mut block)?;
            if read == 0 {
                to.sync_all()?;
                return Ok(true);
            }
            to.write_all(&block[..read])?;
            loose += read;
            if loose >= SETTLE {
                to.sync_data()?;
                self.note(|run| run.pace.copied(loose as u64));
                loose = 0;
            }
        }
    }

    /// What the DJ typed in rekordbox, where it says something else than the
    /// tags of the file.
    fn describe(&self, id: i64, file: &Path, track: &dj_pioneer::Track) -> Result<(), String> {
        let tags = read_tags(file).map_err(|err| err.to_string())?;
        let other = |there: &str, tag: &str| {
            let there = there.trim();
            (!there.is_empty() && there != tag).then(|| there.to_string())
        };
        let edit = TrackEdit {
            title: other(&track.title, &tags.title),
            artist: other(&track.artist, &tags.artist),
            album: other(&track.album, &tags.album),
            genre: other(&track.genre, &tags.extra.genre),
            label: other(&track.label, &tags.extra.label),
            comment: other(&track.comment, &tags.extra.comment),
            year: (track.year.is_some() && track.year != tags.extra.year).then_some(track.year),
            rating: (track.rating > 0).then_some(track.rating),
            colour: track.colour.map(|colour| Some(hex(colour).to_string())),
            musical_key: None,
        };
        let mut library = self.library()?;
        library.edit_tracks(&[id], &edit).map_err(|err| err.to_string())?;
        if track.key.is_some() {
            library
                .set_key(id, track.key.as_deref())
                .map_err(|err| err.to_string())?;
        }
        Ok(())
    }

    fn mark(&self, id: i64, analysis: &Analysis) -> Result<(), String> {
        let mut library = self.library()?;
        fill(&mut library, id, analysis).map_err(|err| err.to_string())
    }

    /// The phrases of the stick, in the place of older ones. A stick without
    /// phrases leaves the ones that are here.
    fn phrase(&self, id: i64, analysis: &Analysis) -> Result<(), String> {
        if analysis.phrases.is_empty() {
            return Ok(());
        }
        let mut library = self.library()?;
        let track = library.track(id).map_err(|err| err.to_string())?;
        let rate = track.and_then(|track| track.sample_rate).ok_or("its sample rate is not known")?;
        let rate = f64::from(rate);
        let phrases: Vec<Phrase> = analysis
            .phrases
            .iter()
            .map(|phrase| Phrase {
                start_frame: phrase.start * rate,
                end_frame: phrase.end * rate,
                kind: phrase.kind.into(),
            })
            .collect();
        library.set_phrases(id, &phrases).map_err(|err| err.to_string())?;
        self.note(|run| run.phrases += 1);
        Ok(())
    }
}

/// A track's file on the stick, and the hash of its audio.
fn heard(stick: &Stick, track: &dj_pioneer::Track) -> Result<(PathBuf, [u8; 32]), String> {
    let source = stick.path(track);
    if !source.is_file() {
        return Err("the file is not on the stick".into());
    }
    let hash = audio_hash(&source).map_err(|err| err.to_string())?;
    Ok((source, hash))
}

/// The grid and the cues of the stick, where the catalogue has none of its own.
fn fill(library: &mut Library, id: i64, analysis: &Analysis) -> Result<(), dj_library::Error> {
    let Some(rate) = library.track(id)?.and_then(|track| track.sample_rate) else {
        return Ok(());
    };
    let rate = f64::from(rate);
    let by_hand = library.grid(id)?.is_some() && library.grid_analyser(id)?.is_none();
    if let Some(grid) = analysis.grid.as_ref().filter(|_| !by_hand) {
        library.set_grid(
            id,
            &match grid {
                dj_pioneer::Grid::Fixed { bpm, first } => Grid::Fixed {
                    bpm: *bpm,
                    origin_frame: first * rate,
                },
                dj_pioneer::Grid::Beats { bpm, beats } => Grid::Flexible {
                    bpm: Some(*bpm),
                    beats: beats
                        .iter()
                        .map(|(number, time)| Beat { number: *number, frame: time * rate })
                        .collect(),
                },
            },
        )?;
    }
    let cues = library.cues(id)?;
    for (pad, mark) in &analysis.hot {
        let taken = cues.iter().any(|cue| cue.kind == CueKind::Hot(*pad));
        if taken || usize::from(*pad) >= dj_engine::HOT_CUES {
            continue;
        }
        match mark.end {
            Some(end) => {
                library.set_hot_loop(id, *pad, mark.start * rate, end * rate, false)?;
            }
            None => {
                library.set_cue(id, CueKind::Hot(*pad), mark.start * rate)?;
            }
        }
    }
    let near = |frame: f64, mark: f64| (frame / rate - mark).abs() < SAME_MARK;
    let mut memory: Vec<f64> = cues
        .iter()
        .filter(|cue| cue.kind == CueKind::Memory)
        .map(|cue| cue.position_frame)
        .collect();
    let loops = library.loops(id)?;
    for Mark { start, end } in &analysis.memory {
        // A memory cue here is a point. A stored loop keeps its own row, and
        // its in point is a cue, so it can be seen and reached.
        if !memory.iter().any(|frame| near(*frame, *start)) {
            library.set_cue(id, CueKind::Memory, start * rate)?;
            memory.push(start * rate);
        }
        if let Some(end) = end {
            let known = loops
                .iter()
                .any(|known| near(known.start_frame, *start) && near(known.end_frame, *end));
            if !known {
                library.save_loop(id, start * rate, end * rate)?;
            }
        }
    }
    Ok(())
}

/// Make the playlist in a folder named after the stick, inside the folders it
/// has there. One that already holds the same tracks is left as it is, and one
/// that holds others keeps its name: the new one gets a number.
fn place(
    library: &mut Library,
    stick: &Stick,
    name: &str,
    node: &dj_pioneer::Node,
    tracks: &[i64],
) -> Result<i64, dj_library::Error> {
    let mut path = vec![node.name.as_str()];
    let mut parent = node.parent;
    while let Some(folder) = parent.and_then(|id| stick.nodes.iter().find(|node| node.id == id)) {
        path.push(&folder.name);
        parent = folder.parent;
    }
    path.push(name);
    path.reverse();
    let mut inside = None;
    for (depth, name) in path.iter().enumerate() {
        let last = depth + 1 == path.len();
        let name = if name.trim().is_empty() { "Untitled" } else { name.trim() };
        let kind = if last { NodeKind::Playlist } else { NodeKind::Folder };
        let siblings: Vec<_> = library
            .nodes()?
            .into_iter()
            .filter(|other| other.parent_id == inside)
            .collect();
        let mut number = 1;
        inside = loop {
            let title = if number == 1 { name.to_string() } else { format!("{name} {number}") };
            // SQLite folds the case of ASCII only when it compares names.
            let there = siblings.iter().find(|other| other.name.eq_ignore_ascii_case(&title));
            let Some(there) = there else {
                let made = library.create_node(inside, kind, &title)?;
                if last {
                    library.insert_entries(made, tracks, None)?;
                }
                break Some(made);
            };
            let fits = there.kind == kind
                && (!last || {
                    let rows = library.entries(there.id, &Query::default())?;
                    rows.iter().map(|row| row.hit.id).eq(tracks.iter().copied())
                });
            if fits {
                break Some(there.id);
            }
            number += 1;
        };
    }
    inside.ok_or(dj_library::Error::EmptyPlaylist)
}

fn size(path: &Path) -> u64 {
    std::fs::metadata(path).map_or(0, |data| data.len())
}

/// Where a file goes below the stick's folder: as on the stick, without the
/// `Contents` every one of them starts with.
fn shelf(file: &Path) -> PathBuf {
    match file.strip_prefix("Contents") {
        Ok(rest) if !rest.as_os_str().is_empty() => rest.to_path_buf(),
        _ => file.to_path_buf(),
    }
}

/// The nearest colour the screen offers.
fn hex(colour: Colour) -> &'static str {
    match colour {
        Colour::Pink => "#d6409f",
        Colour::Red => "#e5484d",
        Colour::Orange => "#f76b15",
        Colour::Yellow => "#e2b93d",
        Colour::Green => "#46a758",
        Colour::Aqua => "#12a594",
        Colour::Blue => "#3e63dd",
        Colour::Purple => "#8e4ec6",
    }
}

/// The name of the drive, or of the folder, as a folder can be called.
fn stick_name(root: &Path) -> String {
    let name = volume(root)
        .and_then(|volume| volume.name)
        .or_else(|| root.file_name().map(|name| name.to_string_lossy().into_owned()))
        .unwrap_or_default();
    let name: String = name
        .chars()
        .map(|letter| match letter {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '-',
            letter if letter.is_control() => '-',
            letter => letter,
        })
        .collect();
    let name = name.trim().trim_end_matches('.').trim_end();
    if name.is_empty() { "USB stick".into() } else { name.into() }
}

/// The drives a stick can be, and whether each can be taken out. A network drive is not one of them: asking it
/// can take half a minute.
#[cfg(windows)]
fn drives() -> Vec<(PathBuf, bool)> {
    use windows_sys::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives};
    use windows_sys::Win32::System::Diagnostics::Debug::{
        SetThreadErrorMode, SEM_FAILCRITICALERRORS,
    };
    const REMOVABLE: u32 = 2;
    const FIXED: u32 = 3;
    // Without this an empty card reader can put a Windows dialog on screen.
    // SAFETY: sets a flag of this thread. The old value is not asked for.
    unsafe { SetThreadErrorMode(SEM_FAILCRITICALERRORS, std::ptr::null_mut()) };
    // SAFETY: takes nothing and returns a bit per drive letter.
    let present = unsafe { GetLogicalDrives() };
    (0..26u8)
        .filter(|bit| present >> bit & 1 != 0)
        .map(|bit| format!("{}:\\", char::from(b'A' + bit)))
        .filter_map(|root| {
            let wide = wide(&root);
            // SAFETY: `wide` ends with a zero and outlives the call.
            let kind = unsafe { GetDriveTypeW(wide.as_ptr()) };
            matches!(kind, REMOVABLE | FIXED).then(|| (PathBuf::from(root), kind == REMOVABLE))
        })
        .collect()
}

#[cfg(windows)]
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

struct Volume {
    name: Option<String>,
    /// `FAT32`, `exFAT`, `NTFS`. Unknown away from Windows.
    format: Option<String>,
}

/// What Windows says about a whole drive.
#[cfg(windows)]
fn volume(root: &Path) -> Option<Volume> {
    use windows_sys::Win32::Storage::FileSystem::GetVolumeInformationW;
    if root.parent().is_some() {
        return None;
    }
    let mut text = root.to_string_lossy().replace('/', "\\");
    if !text.ends_with('\\') {
        text.push('\\');
    }
    let root = wide(&text);
    let mut name = [0u16; 261];
    let mut format = [0u16; 261];
    // SAFETY: the buffers outlive the call, each length is the buffer's own,
    // and the fields that are not asked for are null.
    let answered = unsafe {
        GetVolumeInformationW(
            root.as_ptr(),
            name.as_mut_ptr(),
            name.len() as u32,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            format.as_mut_ptr(),
            format.len() as u32,
        )
    };
    let text = |units: &[u16]| {
        let end = units.iter().position(|unit| *unit == 0)?;
        (end > 0).then(|| String::from_utf16_lossy(&units[..end]))
    };
    (answered != 0).then(|| Volume { name: text(&name), format: text(&format) })
}

/// Everything mounted where a desktop mounts a stick.
#[cfg(not(windows))]
fn drives() -> Vec<(PathBuf, bool)> {
    let user = std::env::var("USER").unwrap_or_default();
    ["/Volumes".to_string(), format!("/media/{user}"), format!("/run/media/{user}")]
        .iter()
        .filter_map(|place| std::fs::read_dir(place).ok())
        .flat_map(|entries| entries.flatten().map(|entry| (entry.path(), true)))
        .collect()
}

#[cfg(not(windows))]
fn volume(_: &Path) -> Option<Volume> {
    Some(Volume { name: None, format: None })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rekordcrate::{DeviceExport, PlaylistTreeNodeId};
    use std::time::{Duration, Instant};

    /// A stick, an imports folder, and a catalogue, gone when it is dropped.
    pub(super) struct Bench {
        pub(super) dir: PathBuf,
        library: Arc<Mutex<Library>>,
        pub(super) sticks: Sticks,
    }

    impl Bench {
        pub(super) fn new(name: &str) -> Self {
            Self::with_deck(name, |_| false)
        }

        fn with_deck(name: &str, on_deck: impl Fn(i64) -> bool + Send + Sync + 'static) -> Self {
            let dir = std::env::temp_dir().join(format!("dj-sticks-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let library = Library::open(dir.join("library.sqlite")).unwrap();
            let library = Arc::new(Mutex::new(library));
            let imports = Some(dir.join("imports"));
            let sticks = Sticks::new(imports, Arc::clone(&library), Batch::idle(), on_deck);
            Self { dir, library, sticks }
        }

        /// A stick called `STICK` with one playlist in a folder. Each track is
        /// its path below `Contents` and the pitch that makes its audio its own.
        pub(super) fn stick(&self, tracks: &[(&str, u32)]) -> PathBuf {
            let root = self.dir.join("STICK");
            let mut export = DeviceExport::create(&root).unwrap();
            let folder = export
                .create_playlist_folder("Sets", PlaylistTreeNodeId::root())
                .unwrap();
            let list = export.create_playlist("Friday", folder).unwrap();
            for (index, (path, pitch)) in tracks.iter().enumerate() {
                let file = root.join("Contents").join(path);
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                wav(&file, *pitch);
                let track = rekordcrate::Track {
                    title: format!("Title {index}"),
                    artist: "Someone".into(),
                    key: "8A".into(),
                    color: rekordcrate::util::ColorIndex::Green,
                    file_path: format!("/Contents/{path}"),
                    ..Default::default()
                };
                let id = export.add_track(&track).unwrap().id;
                export.add_track_to_playlist(list, id).unwrap();
            }
            export.save().unwrap();
            root
        }

        pub(super) fn run(&self, root: &Path) -> Run {
            let stick = Stick::open(root).unwrap();
            let playlists: Vec<u32> = stick.nodes.iter().map(|node| node.id).collect();
            self.go("import", &json!({ "path": root, "playlists": playlists }))
        }

        /// Start a run and wait for its end.
        pub(super) fn go(&self, what: &str, body: &serde_json::Value) -> Run {
            let path = format!("/api/sticks/{what}");
            let reply = self.sticks.answer("POST", &path, body.to_string().as_bytes());
            assert_eq!(reply.unwrap().status, 202);
            let started = Instant::now();
            loop {
                let run = self.sticks.shared.look();
                if !run.running {
                    return run;
                }
                assert!(started.elapsed() < Duration::from_secs(30), "{run:?}");
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        pub(super) fn library(&self) -> std::sync::MutexGuard<'_, Library> {
            self.library.lock().unwrap()
        }

        fn track(&self, playlist: i64, at: usize) -> i64 {
            self.library().entries(playlist, &Query::default()).unwrap()[at].hit.id
        }
    }

    impl Drop for Bench {
        fn drop(&mut self) {
            self.sticks.shutdown();
            // Windows does not remove a database that is open.
            if let Ok(mut library) = self.library.lock() {
                *library = Library::memory().unwrap();
            }
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// A tenth of a second of mono 16-bit audio.
    pub(super) fn wav(path: &Path, pitch: u32) {
        let samples: Vec<u8> = (0..4_410u32)
            .flat_map(|index| ((index * pitch % 2_000) as i16).to_le_bytes())
            .collect();
        let mut out = b"RIFF".to_vec();
        out.extend_from_slice(&(36 + samples.len() as u32).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
        out.extend_from_slice(&44_100u32.to_le_bytes());
        out.extend_from_slice(&88_200u32.to_le_bytes());
        out.extend_from_slice(b"\x02\0\x10\0data");
        out.extend_from_slice(&(samples.len() as u32).to_le_bytes());
        out.extend_from_slice(&samples);
        std::fs::write(path, out).unwrap();
    }

    fn point(start: f64) -> Mark {
        Mark { start, end: None }
    }

    #[test]
    fn a_playlist_comes_over_with_its_audio() {
        let bench = Bench::new("whole");
        let root = bench.stick(&[("A/one.wav", 3), ("B/two.wav", 7)]);
        let run = bench.run(&root);
        assert_eq!((run.added, run.known, run.done, run.total), (2, 0, 2, 2), "{run:?}");
        assert_eq!((run.what.as_str(), run.drive.as_str(), run.part), ("Friday", "STICK", 1.0));
        assert_eq!(run.error, None);
        let nodes = bench.library().nodes().unwrap();
        let names: Vec<_> = nodes.iter().map(|node| node.name.as_str()).collect();
        assert_eq!(names, ["STICK", "Sets", "Friday"]);
        assert_eq!(nodes[2].tracks, 2);
        assert!(bench.dir.join("imports/STICK/A/one.wav").is_file());

        let first = bench.track(run.playlists[0], 0);
        let hit = bench.library().entries(run.playlists[0], &Query::default()).unwrap()[0]
            .hit
            .clone();
        assert_eq!((hit.title.as_str(), hit.artist.as_str()), ("Title 0", "Someone"));
        assert_eq!(hit.musical_key.as_deref(), Some("Am"));
        assert_eq!(hit.colour.as_deref(), Some("#46a758"));
        // Nothing points at the stick, so it can be pulled out.
        std::fs::remove_dir_all(&root).unwrap();
        let file = bench.library().existing_path(first).unwrap().unwrap();
        // Resolve both: a temporary folder can go by its short Windows name.
        let imports = std::fs::canonicalize(bench.dir.join("imports")).unwrap();
        assert!(std::fs::canonicalize(&file).unwrap().starts_with(imports), "{}", file.display());
    }

    #[test]
    fn a_second_run_copies_nothing_and_keeps_the_edits() {
        let bench = Bench::new("again");
        let root = bench.stick(&[("one.wav", 3)]);
        let first = bench.run(&root);
        let id = bench.track(first.playlists[0], 0);
        let edit = TrackEdit {
            title: Some("Mine".into()),
            ..TrackEdit::default()
        };
        bench.library().edit_tracks(&[id], &edit).unwrap();
        let second = bench.run(&root);
        assert_eq!((second.added, second.known), (0, 1));
        assert_eq!(second.playlists, first.playlists);
        assert_eq!(bench.library().nodes().unwrap().len(), 3);
        assert_eq!(bench.library().track(id).unwrap().unwrap().title, "Mine");
    }

    #[test]
    fn another_playlist_or_file_with_the_same_name_is_kept() {
        let bench = Bench::new("names");
        let root = bench.stick(&[("one.wav", 3)]);
        let first = bench.run(&root);
        std::fs::remove_dir_all(&root).unwrap();
        let second = bench.run(&bench.stick(&[("one.wav", 11)]));
        assert_eq!(second.added, 1);
        assert!(bench.dir.join("imports/STICK/one.wav").is_file());
        assert!(bench.dir.join("imports/STICK/one (2).wav").is_file());
        assert_ne!(first.playlists, second.playlists);
        let nodes = bench.library().nodes().unwrap();
        let names: Vec<_> = nodes.iter().map(|node| node.name.as_str()).collect();
        assert_eq!(names, ["STICK", "Sets", "Friday", "Friday 2"]);
    }

    #[test]
    fn a_missing_file_is_named_and_the_rest_comes_over() {
        let bench = Bench::new("missing");
        let root = bench.stick(&[("one.wav", 3), ("two.wav", 7)]);
        std::fs::remove_file(root.join("Contents/one.wav")).unwrap();
        let run = bench.run(&root);
        assert_eq!((run.added, run.done), (1, 2));
        assert_eq!(run.notes[0].title, "Title 0");
        assert_eq!(run.notes[0].reason, "the file is not on the stick");
        assert_eq!(bench.library().nodes().unwrap()[2].tracks, 1);
    }

    #[test]
    fn a_track_on_a_deck_is_reported() {
        let bench = Bench::with_deck("deck", |_| true);
        let run = bench.run(&bench.stick(&[("one.wav", 3)]));
        assert_eq!(run.added, 1);
        assert!(run.notes[0].reason.contains("on a deck"), "{run:?}");
    }

    #[test]
    fn a_cancelled_copy_leaves_no_file() {
        let bench = Bench::new("cancel");
        let root = bench.stick(&[("one.wav", 3)]);
        let source = root.join("Contents/one.wav");
        let hash = audio_hash(&source).unwrap();
        let shared = &bench.sticks.shared;
        shared.cancel.store(true, Ordering::Release);
        let target = bench.dir.join("imports/one.wav");
        assert_eq!(shared.copy(&source, &target, &hash), Ok(None));
        assert_eq!(std::fs::read_dir(bench.dir.join("imports")).unwrap().count(), 0);
        let asked = Import { path: root, playlists: vec![1, 2], phrases_only: false };
        shared.import(&asked).unwrap();
        assert!(shared.look().cancelled);
        assert!(bench.library().nodes().unwrap().is_empty());
    }

    #[test]
    fn imported_marks_only_fill_what_is_empty() {
        let bench = Bench::new("marks");
        let run = bench.run(&bench.stick(&[("one.wav", 3)]));
        let id = bench.track(run.playlists[0], 0);
        let mut library = bench.library();
        library.set_cue(id, CueKind::Hot(0), 10.0).unwrap();
        library.set_cue(id, CueKind::Memory, 441.0).unwrap();
        let analysis = Analysis {
            grid: Some(dj_pioneer::Grid::Fixed { bpm: 124.0, first: 0.01 }),
            hot: vec![
                (0, point(0.05)),
                (1, point(0.02)),
                (2, Mark { start: 0.03, end: Some(0.06) }),
            ],
            memory: vec![point(0.0101), Mark { start: 0.04, end: Some(0.08) }],
            phrases: Vec::new(),
        };
        // Twice, as when the stick comes back.
        fill(&mut library, id, &analysis).unwrap();
        fill(&mut library, id, &analysis).unwrap();
        let cues = library.cues(id).unwrap();
        let at = |kind| -> Vec<f64> {
            cues.iter()
                .filter(|cue| cue.kind == kind)
                .map(|cue| cue.position_frame.round())
                .collect()
        };
        assert_eq!(at(CueKind::Hot(0)), [10.0], "the DJ's own pad");
        assert_eq!(at(CueKind::Hot(1)), [882.0]);
        assert_eq!(at(CueKind::Hot(2)), [1323.0]);
        assert_eq!(at(CueKind::Memory), [441.0, 1764.0]);
        assert!(at(CueKind::Main).is_empty());
        let loops = library.loops(id).unwrap();
        assert_eq!(loops.len(), 1);
        assert_eq!(loops[0].end_frame.round(), 3528.0);
        let imported = Grid::Fixed { bpm: 124.0, origin_frame: 441.0 };
        assert_eq!(library.grid(id).unwrap(), Some(imported));

        let mine = Grid::Fixed { bpm: 62.0, origin_frame: 5.0 };
        library.set_grid(id, &mine).unwrap();
        fill(&mut library, id, &analysis).unwrap();
        assert_eq!(library.grid(id).unwrap(), Some(mine), "a grid set by hand stays");
    }

    /// Phrases as rekordbox leaves them on a stick, for every track on it: two
    /// phrases of one beat, the second of this kind.
    fn phrased(root: &Path, kind: u8) {
        let stick = Stick::open(root).unwrap();
        for id in stick.nodes.iter().flat_map(|node| &node.tracks) {
            let audio = format!("/{}", stick.track(*id).unwrap().file.to_str().unwrap().replace('\\', "/"));
            let folder = root.join("PIONEER/USBANLZ").join(rekordcrate::device::layout::anlz_folder(&audio));
            std::fs::create_dir_all(&folder).unwrap();
            let section = |name: &[u8; 4], head: &[u8], content: &[u8]| {
                let mut out = name.to_vec();
                out.extend_from_slice(&(12 + head.len() as u32).to_be_bytes());
                out.extend_from_slice(&((12 + head.len() + content.len()) as u32).to_be_bytes());
                [out, head.to_vec(), content.to_vec()].concat()
            };
            let file = |section: Vec<u8>| {
                let mut out = b"PMAI".to_vec();
                out.extend_from_slice(&28u32.to_be_bytes());
                out.extend_from_slice(&(28 + section.len() as u32).to_be_bytes());
                [out, vec![0; 16], section].concat()
            };
            // Beats at 10, 40, and 70 ms, at 120.00 BPM.
            let beats: Vec<u8> = [(1u8, 10u8), (2, 40), (3, 70)]
                .iter()
                .flat_map(|(beat, ms)| [0, *beat, 0x2e, 0xe0, 0, 0, 0, *ms])
                .collect();
            let grid = section(b"PQTZ", &[0, 0, 0, 0, 0, 0x80, 0, 0, 0, 0, 0, 3], &beats);
            // Mood 1, and the end on beat 3.
            let head = [0, 0, 0, 24, 0, 2, 0, 1, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0, 0];
            let mut entries = vec![0; 48];
            (entries[1], entries[3], entries[5]) = (1, 1, 1);
            (entries[25], entries[27], entries[29]) = (2, 2, kind);
            std::fs::write(folder.join("ANLZ0000.DAT"), file(grid)).unwrap();
            std::fs::write(folder.join("ANLZ0000.EXT"), file(section(b"PSSI", &head, &entries))).unwrap();
        }
    }

    fn phrases(bench: &Bench, id: i64) -> Vec<(f64, f64, String)> {
        let phrases = bench.library().phrases(id).unwrap();
        phrases
            .into_iter()
            .map(|phrase| (phrase.start_frame.round(), phrase.end_frame.round(), phrase.kind))
            .collect()
    }

    #[test]
    fn phrases_come_over_also_for_a_track_on_a_deck() {
        let bench = Bench::with_deck("phrases", |_| true);
        let root = bench.stick(&[("one.wav", 3)]);
        phrased(&root, 5);
        let run = bench.run(&root);
        assert_eq!((run.added, run.phrases, run.phrases_only), (1, 1, false), "{run:?}");
        let id = bench.track(run.playlists[0], 0);
        assert_eq!(
            phrases(&bench, id),
            [(441.0, 1764.0, "intro".into()), (1764.0, 3087.0, "chorus".into())]
        );
        assert_eq!(bench.library().grid(id).unwrap(), None, "the deck keeps its grid");
        for kind in dj_pioneer::PHRASE_KINDS {
            let phrase = Phrase { start_frame: 0.0, end_frame: 1.0, kind: kind.into() };
            bench.library().set_phrases(id, &[phrase]).expect("the catalogue knows every name");
        }
    }

    #[test]
    fn phrases_alone_change_nothing_else() {
        let bench = Bench::new("alone");
        let root = bench.stick(&[("one.wav", 3)]);
        let first = bench.run(&root);
        let id = bench.track(first.playlists[0], 0);
        let grid = Grid::Fixed { bpm: 99.0, origin_frame: 7.0 };
        bench.library().set_analysed_grid(id, &grid, 1).unwrap();
        std::fs::remove_dir_all(&root).unwrap();

        let root = bench.stick(&[("one.wav", 3), ("two.wav", 7)]);
        let only = || {
            let stick = Stick::open(&root).unwrap();
            let playlists: Vec<u32> = stick.nodes.iter().map(|node| node.id).collect();
            bench.go("import", &json!({ "path": root, "playlists": playlists, "phrasesOnly": true }))
        };
        let run = only();
        let reasons: Vec<_> = run.notes.iter().map(|note| note.reason.as_str()).collect();
        assert_eq!(reasons, ["the stick has no phrases for it", "it is not in your library"]);
        assert_eq!((run.phrases, run.done, run.phrases_only), (0, 2, true));

        for (kind, name) in [(2, "up"), (6, "outro")] {
            phrased(&root, kind);
            let run = only();
            assert_eq!((run.phrases, run.added, run.known), (1, 0, 0), "{run:?}");
            assert_eq!(phrases(&bench, id)[1].2, name, "the newer ones take their place");
        }
        assert_eq!(bench.library().grid(id).unwrap(), Some(grid));
        assert_eq!(bench.library().nodes().unwrap().len(), 3, "no new playlist");
        assert!(!bench.dir.join("imports/STICK/two.wav").exists());
    }

    #[test]
    fn a_stick_can_be_opened_and_a_folder_cannot() {
        let bench = Bench::new("open");
        let root = bench.stick(&[("one.wav", 3)]);
        let ask = |path: &Path| {
            let body = json!({ "path": path }).to_string();
            bench.sticks.answer("POST", "/api/sticks/open", body.as_bytes()).unwrap()
        };
        let reply = ask(&root);
        let shown: serde_json::Value = serde_json::from_slice(&reply.body).unwrap();
        assert_eq!(shown["name"], "STICK");
        assert_eq!(shown["nodes"][1]["name"], "Friday");
        assert_eq!(shown["nodes"][1]["tracks"], 1);
        assert_eq!(ask(&bench.dir).status, 422);
        assert!(bench.sticks.answer("GET", "/api/sticks/open", b"").is_none());
        assert!(bench.sticks.answer("POST", "/api/tracks", b"").is_none());
    }

    #[test]
    fn a_drive_without_a_usable_name_still_gives_a_folder() {
        assert_eq!(stick_name(Path::new("/media/me/MY: STICK.")), "MY- STICK");
        assert!(!stick_name(Path::new("/")).is_empty());
    }
}
