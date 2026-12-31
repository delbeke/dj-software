//! A playlist from the catalogue onto a stick.
//!
//! The catalogue is only read. A track whose audio is already on the stick is
//! not copied again, but it gets the grid and the cues the catalogue has. The
//! library on the stick changes at the very end, so a run that is cancelled or
//! fails leaves the stick as it was.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use dj_library::{BrowseHit, CueKind, Grid, Library, Query};
use dj_pioneer::{Analysis, Export, Mark, Sound, Tags, MEMORY_CUES};
use serde::Deserialize;
use serde_json::{json, Value};

use super::{drives, hex, size, stick_name, volume, Shared, SAME_MARK};

/// Gives every export a folder of its own.
static STAGES: AtomicU32 = AtomicU32::new(0);

#[derive(Deserialize)]
pub(super) struct Asked {
    path: PathBuf,
    node: i64,
}

/// The drives a playlist can go to: every stick, and a disk rekordbox has
/// prepared. Never the one Windows runs from.
pub(super) fn targets() -> Vec<Value> {
    let system = std::env::var("SystemDrive").unwrap_or_default().to_uppercase();
    drives()
        .into_iter()
        .filter(|(root, _)| {
            system.is_empty() || !root.to_string_lossy().to_uppercase().starts_with(&system)
        })
        .filter_map(|(root, removable)| {
            let prepared = dj_pioneer::is_stick(&root);
            if !removable && !prepared {
                return None;
            }
            // An empty card reader is a drive without a volume.
            let volume = volume(&root)?;
            Some(json!({
                "name": stick_name(&root),
                "path": root,
                "prepared": prepared,
                "format": volume.format,
            }))
        })
        .collect()
}

impl Shared {
    pub(super) fn export(&self, asked: &Asked) -> Result<(), String> {
        let text = |err: dj_pioneer::Error| err.to_string();
        if !asked.path.is_dir() {
            return Err("the drive is not there".into());
        }
        let (name, hits) = {
            let library = self.library()?;
            let wrong = |err: dj_library::Error| err.to_string();
            let node = library.node(asked.node).map_err(wrong)?;
            let name = node.name;
            let rows = library.entries(asked.node, &Query::default()).map_err(wrong)?;
            (name, rows.into_iter().map(|row| row.hit).collect::<Vec<_>>())
        };
        let mut order: Vec<i64> = Vec::new();
        for hit in &hits {
            if !order.contains(&hit.id) {
                order.push(hit.id);
            }
        }
        let number = STAGES.fetch_add(1, Ordering::Relaxed);
        let stage = std::env::temp_dir().join(format!("dj-stick-{}-{number}", std::process::id()));
        let mut export = Export::open(&asked.path, &stage).map_err(text)?;

        let mut sizes = Vec::new();
        for id in &order {
            let source = self.library()?.existing_path(*id).ok().flatten();
            let hit = hits.iter().find(|hit| hit.id == *id);
            sizes.push(source.zip(hit).map_or((0, false), |(source, hit)| {
                (size(&source), !export.alike(&tags(hit), &source).is_empty())
            }));
        }
        self.begin(name.clone(), &asked.path, sizes);

        let mut placed = std::collections::HashMap::new();
        for id in order {
            if self.stopped() {
                break;
            }
            let Some(hit) = hits.iter().find(|hit| hit.id == id) else {
                continue;
            };
            self.note(|run| run.title = hit.title.clone());
            match self.send(&mut export, hit)? {
                Sent::There(there) => {
                    placed.insert(id, there);
                }
                Sent::Refused(reason) => self.refuse(&hit.title, &reason),
                Sent::Stopped => break,
            }
            self.stepped();
        }
        if self.stopped() {
            self.note(|run| {
                run.cancelled = true;
                run.added = 0;
            });
            return Ok(());
        }
        let tracks: Vec<u32> = hits.iter().filter_map(|hit| placed.get(&hit.id).copied()).collect();
        if tracks.is_empty() {
            return Err("none of its tracks can go on the drive".into());
        }
        self.note(|run| run.title.clear());
        export.playlist(&name, &tracks).map_err(text)?;
        export.save().map_err(text)?;
        self.note(|run| run.playlists.push(asked.node));
        Ok(())
    }

    /// One track onto the stick. An error is one that would stop every track.
    fn send(&self, export: &mut Export, hit: &BrowseHit) -> Result<Sent, String> {
        let text = |err: dj_pioneer::Error| err.to_string();
        let refused = |reason: &str| Ok(Sent::Refused(reason.into()));
        let (source, analysis, hash, seconds) = {
            let library = self.library()?;
            let wrong = |err: dj_library::Error| err.to_string();
            let Some(source) = library.existing_path(hit.id).map_err(wrong)? else {
                return refused("the file is missing");
            };
            let Some(track) = library.track(hit.id).map_err(wrong)? else {
                return refused("it is not in the collection any more");
            };
            let analysis = gather(&library, hit.id, track.sample_rate).map_err(wrong)?;
            let seconds = track
                .duration_frames
                .zip(track.sample_rate)
                .map(|(frames, rate)| frames as f64 / f64::from(rate.max(1)));
            (source, analysis, track.audio_hash, seconds)
        };
        if !dj_pioneer::plays(&source) {
            return refused("players do not play this kind of file");
        }
        let tags = tags(hit);
        let same = |path: &Path| dj_library::audio_hash(path).is_ok_and(|there| there == hash);
        let known = export
            .alike(&tags, &source)
            .into_iter()
            .find(|(_, path)| same(path));
        self.note(|run| run.pace.known(known.is_some()));

        if let Some((id, _)) = &known {
            let updated = match seconds {
                Some(seconds) => export.update(*id, &analysis, seconds).map_err(text)?,
                None => false,
            };
            if updated {
                self.warn(hit, &analysis);
                self.note(|run| run.known += 1);
                return Ok(Sent::There(*id));
            }
        }

        // Everything about the file first, so nothing is copied for one that
        // does not decode.
        let bytes = match std::fs::read(&source) {
            Ok(bytes) => bytes,
            Err(err) => return refused(&err.to_string()),
        };
        let audio = match dj_engine::decode(&bytes) {
            Ok(audio) => audio,
            Err(err) => return refused(&err.to_string()),
        };
        let sound = Sound {
            path: &source,
            bytes: &bytes,
            frames: &audio.frames,
            sample_rate: audio.sample_rate,
        };
        if let Some((id, _)) = known {
            export.redraw(id, &sound, &analysis).map_err(text)?;
            self.warn(hit, &analysis);
            self.note(|run| run.known += 1);
            return Ok(Sent::There(id));
        }
        let mut turn = 0;
        let target = loop {
            turn += 1;
            let Some(target) = export.place(&tags, &source, turn) else {
                continue;
            };
            if !target.exists() {
                // Before the copy, so its folders go too when it is stopped.
                export.made(&target);
                if !self.pour_whole(&source, &target)? {
                    return Ok(Sent::Stopped);
                }
                break target;
            }
            // Not in the library of the stick, but the same audio.
            if same(&target) {
                break target;
            }
        };
        let id = export.add(&tags, &target, &sound, &analysis).map_err(text)?;
        self.warn(hit, &analysis);
        self.note(|run| run.added += 1);
        Ok(Sent::There(id))
    }

    /// What did not come along as the DJ would expect.
    fn warn(&self, hit: &BrowseHit, analysis: &Analysis) {
        if analysis.grid.is_none() {
            self.refuse(&hit.title, "it has no beat grid yet, so the drive has none for it");
        }
        if analysis.memory.len() > MEMORY_CUES {
            let reason = format!("a player holds {MEMORY_CUES} memory cues, so the later ones stay here");
            self.refuse(&hit.title, &reason);
        }
        if (self.on_deck)(hit.id) {
            self.refuse(&hit.title, "it is on a deck, so cues set since it was loaded are not on the drive");
        }
    }
}

enum Sent {
    There(u32),
    Refused(String),
    Stopped,
}

fn tags(hit: &BrowseHit) -> Tags {
    Tags {
        title: hit.title.clone(),
        artist: hit.artist.clone(),
        album: hit.album.clone(),
        genre: hit.genre.clone(),
        label: hit.label.clone(),
        comment: hit.comment.clone(),
        year: hit.year,
        key: hit.musical_key.clone(),
        rating: hit.rating,
        colour: hit.colour.as_deref().and_then(nearest),
    }
}

/// The grid and the cues of the catalogue, in seconds. A stored loop goes as
/// one memory loop, with the memory cue that marks its start.
fn gather(library: &Library, id: i64, rate: Option<u32>) -> Result<Analysis, dj_library::Error> {
    let Some(rate) = rate.filter(|rate| *rate > 0).map(f64::from) else {
        return Ok(Analysis::default());
    };
    let grid = library.grid(id)?.and_then(|grid| match grid {
        Grid::Fixed { bpm, origin_frame } => Some(dj_pioneer::Grid::Fixed {
            bpm,
            first: origin_frame / rate,
        }),
        Grid::Flexible { bpm, beats } if beats.len() > 1 => {
            let beats: Vec<(i64, f64)> = beats.iter().map(|beat| (beat.number, beat.frame / rate)).collect();
            let average = 60.0 * (beats.len() - 1) as f64 / (beats[beats.len() - 1].1 - beats[0].1);
            Some(dj_pioneer::Grid::Beats { bpm: bpm.unwrap_or(average), beats })
        }
        Grid::Flexible { .. } => None,
    });
    let mut out = Analysis { grid, ..Analysis::default() };
    out.memory = library
        .loops(id)?
        .iter()
        .map(|stored| Mark {
            start: stored.start_frame / rate,
            end: Some(stored.end_frame / rate),
        })
        .collect();
    for cue in library.cues(id)? {
        let start = cue.position_frame / rate;
        match cue.kind {
            CueKind::Hot(pad) => {
                let end = cue.end_frame.map(|end| end / rate);
                out.hot.push((pad, Mark { start, end }));
            }
            CueKind::Memory => {
                let known = out.memory.iter().any(|mark| (mark.start - start).abs() < SAME_MARK);
                if !known {
                    out.memory.push(Mark { start, end: None });
                }
            }
            // A player has no cue of its own that stays with the track.
            CueKind::Main => {}
        }
    }
    out.memory.sort_by(|a, b| a.start.total_cmp(&b.start));
    Ok(out)
}

/// The track colour of a player that is closest to one of ours.
fn nearest(colour: &str) -> Option<dj_pioneer::Colour> {
    use dj_pioneer::Colour::{Aqua, Blue, Green, Orange, Pink, Purple, Red, Yellow};
    let parts = |text: &str| {
        let number = u32::from_str_radix(text.strip_prefix('#')?, 16).ok()?;
        (text.len() == 7).then_some([number >> 16, number >> 8 & 255, number & 255])
    };
    let wanted = parts(colour)?;
    [Pink, Red, Orange, Yellow, Green, Aqua, Blue, Purple]
        .into_iter()
        .min_by_key(|colour| {
            let there = parts(hex(*colour)).unwrap_or_default();
            (0..3).map(|part| wanted[part].abs_diff(there[part]).pow(2)).sum::<u32>()
        })
}

#[cfg(test)]
mod tests {
    use super::super::tests::{wav, Bench};
    use super::*;
    use dj_library::NodeKind;
    use dj_pioneer::{Colour, Stick};

    impl Bench {
        /// A playlist of these files in the catalogue.
        fn list(&self, tracks: &[(&str, u32)]) -> (i64, Vec<i64>) {
            let music = self.dir.join("music");
            std::fs::create_dir_all(&music).unwrap();
            for (name, pitch) in tracks {
                wav(&music.join(name), *pitch);
            }
            let mut library = self.library();
            let root = library.add_root(&music).unwrap();
            let ids: Vec<i64> = tracks
                .iter()
                .map(|(name, _)| library.import_file(root, name).unwrap())
                .collect();
            let node = library.create_node(None, NodeKind::Playlist, "Friday").unwrap();
            library.insert_entries(node, &ids, None).unwrap();
            (node, ids)
        }

        fn send(&self, node: i64) -> super::super::Run {
            let root = self.dir.join("USB");
            std::fs::create_dir_all(&root).unwrap();
            self.go("export", &json!({ "path": root, "node": node }))
        }

        fn usb(&self) -> Stick {
            Stick::open(&self.dir.join("USB")).unwrap()
        }
    }

    #[test]
    fn a_playlist_goes_out_with_its_marks() {
        let bench = Bench::new("out");
        let (node, ids) = bench.list(&[("one.wav", 3), ("two.wav", 7)]);
        {
            let mut library = bench.library();
            let grid = Grid::Fixed { bpm: 120.0, origin_frame: 441.0 };
            library.set_grid(ids[0], &grid).unwrap();
            library.set_cue(ids[0], CueKind::Hot(1), 882.0).unwrap();
            library.set_hot_loop(ids[0], 4, 441.0, 1_323.0, false).unwrap();
            library.set_cue(ids[0], CueKind::Memory, 2_205.0).unwrap();
            library.save_loop(ids[0], 2_205.0, 3_087.0).unwrap();
            library.set_cue(ids[0], CueKind::Memory, 3_528.0).unwrap();
        }
        let run = bench.send(node);
        assert_eq!((run.added, run.known, run.done, run.total), (2, 0, 2, 2), "{run:?}");
        assert_eq!((run.what.as_str(), run.drive.as_str(), run.part), ("Friday", "USB", 1.0));
        assert_eq!(run.error, None);
        assert_eq!(run.notes.len(), 1, "the second one has no grid: {run:?}");

        let stick = bench.usb();
        assert_eq!(stick.nodes[0].name, "Friday");
        let track = stick.track(stick.nodes[0].tracks[0]).unwrap();
        assert!(stick.path(track).is_file());
        let marks = stick.analysis(track).unwrap();
        assert_eq!(marks.grid, Some(dj_pioneer::Grid::Fixed { bpm: 120.0, first: 0.01 }));
        assert_eq!(
            marks.hot,
            [
                (1, Mark { start: 0.02, end: None }),
                (4, Mark { start: 0.01, end: Some(0.03) })
            ]
        );
        assert_eq!(
            marks.memory,
            [
                Mark { start: 0.05, end: Some(0.07) },
                Mark { start: 0.08, end: None }
            ]
        );
    }

    #[test]
    fn a_second_export_copies_nothing() {
        let bench = Bench::new("out-again");
        let (node, ids) = bench.list(&[("one.wav", 3)]);
        bench.send(node);
        bench.library().set_cue(ids[0], CueKind::Hot(0), 441.0).unwrap();
        let run = bench.send(node);
        assert_eq!((run.added, run.known), (0, 1), "{run:?}");
        let stick = bench.usb();
        assert_eq!((stick.nodes.len(), stick.nodes[0].tracks.len()), (1, 1));
        let marks = stick.analysis(stick.track(stick.nodes[0].tracks[0]).unwrap()).unwrap();
        assert_eq!(marks.hot, [(0, Mark { start: 0.01, end: None })]);
    }

    #[test]
    fn what_a_stick_brought_goes_back_to_the_same_files() {
        let bench = Bench::new("round");
        let root = bench.stick(&[("A/one.wav", 3), ("B/two.wav", 7)]);
        let brought = bench.run(&root);
        let node = brought.playlists[0];
        let run = bench.go("export", &json!({ "path": root, "node": node }));
        assert_eq!((run.added, run.known, run.error), (0, 2, None));
        let stick = Stick::open(&root).unwrap();
        assert_eq!(stick.nodes.len(), 2, "the playlist in its folder is used");
        assert_eq!(std::fs::read_dir(root.join("Contents")).unwrap().count(), 2);
    }

    #[test]
    fn a_file_a_player_cannot_play_or_find_is_named() {
        let bench = Bench::new("refused");
        let (node, _) = bench.list(&[("one.wav", 3), ("two.wav", 7)]);
        std::fs::remove_file(bench.dir.join("music/two.wav")).unwrap();
        let run = bench.send(node);
        assert_eq!((run.added, run.done), (1, 2));
        assert!(run.notes.iter().any(|note| note.reason == "the file is missing"));
        std::fs::remove_file(bench.dir.join("music/one.wav")).unwrap();
        let run = bench.send(node);
        assert_eq!(run.error.as_deref(), Some("none of its tracks can go on the drive"));
        assert_eq!(bench.usb().nodes[0].tracks.len(), 1, "the playlist there stays");
    }

    #[test]
    fn a_cancelled_export_leaves_nothing() {
        let bench = Bench::new("out-cancel");
        let (node, _) = bench.list(&[("one.wav", 3)]);
        let root = bench.dir.join("USB");
        std::fs::create_dir_all(&root).unwrap();
        let shared = &bench.sticks.shared;
        shared.cancel.store(true, Ordering::Release);
        shared.export(&Asked { path: root.clone(), node }).unwrap();
        assert!(shared.look().cancelled);
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);

        // Halfway a file.
        let hit = bench.library().entries(node, &Query::default()).unwrap().remove(0).hit;
        let mut export = Export::open(&root, &bench.dir.join("stage")).unwrap();
        assert!(matches!(shared.send(&mut export, &hit), Ok(Sent::Stopped)));
        drop(export);
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);
    }

    #[test]
    fn every_colour_finds_its_own_again() {
        assert_eq!(nearest("#e5484d"), Some(Colour::Red));
        assert_eq!(nearest("#8e4ec6"), Some(Colour::Purple));
        assert_eq!(nearest("#ff0010"), Some(Colour::Red));
        assert_eq!(nearest("red"), None);
    }
}
