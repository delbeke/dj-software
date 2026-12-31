//! The beat grid, the cues, and the phrases of one track, from its analysis files.
//!
//! rekordbox stores a time as whole milliseconds, and a grid as one time per
//! beat. A grid with one tempo is fitted through all of its beats, which gives
//! back the fraction the rounding took. A grid that changes tempo keeps every
//! beat as it is, with its place in the bar.

use std::io::Cursor;
use std::path::Path;

use binrw::BinRead;
use rekordcrate::anlz::{Beat, Content, CueListType, CueType, ANLZ};

use crate::anlz::{file, sections};
use crate::mp3;
use crate::phrases::{self, Phrase};

/// Everything in seconds from the first sample our decoder gives.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Analysis {
    pub grid: Option<Grid>,
    /// Pad and mark. Pad `0` is hot cue A.
    pub hot: Vec<(u8, Mark)>,
    pub memory: Vec<Mark>,
    /// In order. Empty when rekordbox did not look for them.
    pub phrases: Vec<Phrase>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Grid {
    /// One tempo. `first` is a first beat of a bar.
    Fixed { bpm: f64, first: f64 },
    /// Every beat, from a first beat of a bar on, as its number and its time.
    /// The first is 0, and a number that divides by 4 starts a bar. Numbers
    /// are left out where a bar starts early. `bpm` is the usual tempo.
    Beats { bpm: f64, beats: Vec<(i64, f64)> },
}

/// A cue, or a loop when it has an end.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mark {
    pub start: f64,
    pub end: Option<f64>,
}

/// How far a beat may lie from the fitted line before the grid counts as one
/// that changes tempo.
const STRAIGHT: f64 = 0.004;

pub(crate) fn read(folder: &Path, audio: &Path) -> Option<Analysis> {
    let dat = parse(&std::fs::read(folder.join("ANLZ0000.DAT")).ok()?)?;
    let (ext, structure) = std::fs::read(folder.join("ANLZ0000.EXT"))
        .ok()
        .map_or((None, None), |bytes| extended(&bytes));
    let columns = ext.iter().flat_map(|file| &file.sections).find_map(|section| {
        match &section.content {
            Content::WaveformDetail(wave) => Some(wave.data.len()),
            _ => None,
        }
    });
    let late = mp3::late(audio, columns);

    let mut out = Analysis::default();
    // The newer list has every pad. The older ones hold the pads an old
    // player knows, so they only fill what the newer one leaves open.
    for file in ext.iter().chain([&dat]) {
        for section in &file.sections {
            if let Content::ExtendedCueList(list) = &section.content {
                for cue in &list.cues {
                    let mark = mark(&cue.cue_type, cue.time, cue.loop_time, late);
                    out.add(&list.list_type, cue.hot_cue, mark);
                }
            }
        }
    }
    for file in ext.iter().chain([&dat]) {
        for section in &file.sections {
            if let Content::CueList(list) = &section.content {
                for cue in &list.cues {
                    let mark = mark(&cue.cue_type, cue.time, cue.loop_time, late);
                    out.add(&list.list_type, cue.hot_cue, mark);
                }
            }
        }
    }
    out.hot.sort_by_key(|(pad, _)| *pad);
    out.memory.sort_by(|a, b| a.start.total_cmp(&b.start));
    let beats = dat.sections.iter().find_map(|section| match &section.content {
        Content::BeatGrid(grid) => Some(&grid.beats),
        _ => None,
    });
    if let Some(beats) = beats {
        out.grid = fit(beats, late);
        if let Some(structure) = structure {
            out.phrases = phrases::read(&structure, &times(beats, late));
        }
    }
    Some(out)
}

fn parse(bytes: &[u8]) -> Option<ANLZ> {
    ANLZ::read(&mut Cursor::new(bytes)).ok()
}

/// The `.EXT` file, and its phrases apart. rekordcrate gives up on the whole
/// file when it finds a number in the phrases it does not know, and the cues
/// would go with it.
fn extended(bytes: &[u8]) -> (Option<ANLZ>, Option<Vec<u8>>) {
    let Some(all) = sections(bytes) else {
        return (parse(bytes), None);
    };
    let (structure, rest): (Vec<_>, Vec<_>) =
        all.into_iter().partition(|section| &section.name == b"PSSI");
    let structure = structure.into_iter().next().map(|section| section.bytes);
    (parse(&file(&rest)), structure)
}

/// When each beat is, in seconds.
fn times(beats: &[Beat], late: f64) -> Vec<f64> {
    beats.iter().map(|beat| f64::from(beat.time) / 1000.0 - late).collect()
}

impl Analysis {
    fn add(&mut self, list: &CueListType, pad: u32, mark: Mark) {
        match list {
            CueListType::HotCues => {
                let Some(pad) = pad.checked_sub(1).and_then(|pad| u8::try_from(pad).ok()) else {
                    return;
                };
                if self.hot.iter().all(|(taken, _)| *taken != pad) {
                    self.hot.push((pad, mark));
                }
            }
            CueListType::MemoryCues => {
                // The two lists round the end of a loop differently.
                let known = self.memory.iter().any(|known| {
                    (known.start - mark.start).abs() < 0.002
                        && known.end.is_some() == mark.end.is_some()
                });
                if !known {
                    self.memory.push(mark);
                }
            }
        }
    }
}

fn mark(kind: &CueType, start: u32, end: u32, late: f64) -> Mark {
    let seconds = |ms: u32| (f64::from(ms) / 1000.0 - late).max(0.0);
    Mark {
        start: seconds(start),
        end: (*kind == CueType::Loop && end != u32::MAX && end > start).then(|| seconds(end)),
    }
}

fn fit(beats: &[Beat], late: f64) -> Option<Grid> {
    let times = times(beats, late);
    let bar = beats
        .iter()
        .zip(&times)
        .position(|(beat, time)| beat.beat_number == 1 && *time >= 0.0)?;
    let stated = f64::from(beats[bar].tempo) / 100.0;
    if beats.len() < 2 {
        return (stated > 0.0).then_some(Grid::Fixed {
            bpm: stated,
            first: times[bar],
        });
    }
    let count = times.len() as f64;
    let middle = (count - 1.0) / 2.0;
    let mean = times.iter().sum::<f64>() / count;
    let (mut over, mut under) = (0.0, 0.0);
    for (index, time) in times.iter().enumerate() {
        let from = index as f64 - middle;
        over += from * (time - mean);
        under += from * from;
    }
    let period = over / under;
    if !(period.is_finite() && period > 0.0) {
        return None;
    }
    let line = |index: usize| mean + (index as f64 - middle) * period;
    let straight = beats.iter().all(|beat| beat.tempo == beats[0].tempo)
        && times
            .iter()
            .enumerate()
            .all(|(index, time)| (time - line(index)).abs() <= STRAIGHT);
    if !straight {
        return numbered(&beats[bar..], &times[bar..]);
    }
    // The tempo rekordbox shows, when it runs through the whole track within
    // a millisecond of the fit. Otherwise its two decimals hide the rest.
    let drift = (60.0 / stated - period).abs() * middle;
    let bpm = if stated > 0.0 && drift < 0.001 {
        stated
    } else {
        60.0 / period
    };
    Some(Grid::Fixed {
        bpm,
        first: line(bar).max(0.0),
    })
}

/// The beats of a grid that changes tempo. A beat that does not come after the
/// one before it is left out.
fn numbered(beats: &[Beat], times: &[f64]) -> Option<Grid> {
    let mut out: Vec<(i64, f64)> = Vec::with_capacity(beats.len());
    for (beat, time) in beats.iter().zip(times) {
        let in_bar = i64::from(beat.beat_number.clamp(1, 4)) - 1;
        let number = match out.last() {
            Some((_, before)) if time <= before => continue,
            Some((last, _)) => last + 1 + (in_bar - last - 1).rem_euclid(4),
            None => in_bar,
        };
        out.push((number, *time));
    }
    // The tempo of half the beats, so a slow intro does not name the track.
    let mut steps: Vec<f64> = out.windows(2).map(|pair| pair[1].1 - pair[0].1).collect();
    steps.sort_by(f64::total_cmp);
    let usual = steps.get(steps.len() / 2)?;
    let mut tempos: Vec<u16> = beats.iter().map(|beat| beat.tempo).filter(|tempo| *tempo > 0).collect();
    tempos.sort_unstable();
    let bpm = tempos.get(tempos.len() / 2).map_or(60.0 / usual, |tempo| f64::from(*tempo) / 100.0);
    Some(Grid::Beats { bpm, beats: out })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn beats(bpm: f64, stated: u16, start_ms: f64, first: u16, count: usize) -> Vec<Beat> {
        (0..count)
            .map(|index| Beat {
                beat_number: (first - 1 + index as u16) % 4 + 1,
                tempo: stated,
                time: (start_ms + index as f64 * 60_000.0 / bpm).floor() as u32,
            })
            .collect()
    }

    #[test]
    fn rounded_beats_give_the_tempo_back() {
        let Some(Grid::Fixed { bpm, first }) = fit(&beats(124.0, 12_400, 71.0, 4, 741), 0.0) else {
            panic!("one tempo");
        };
        assert_eq!(bpm, 124.0);
        // The grid starts on beat 4, so the bar starts one beat later.
        assert!((first - (0.071 + 60.0 / 124.0)).abs() < 0.001, "{first}");
    }

    #[test]
    fn a_tempo_between_two_decimals_does_not_drift() {
        // rekordbox shows 124.76 for this one.
        let Some(Grid::Fixed { bpm, .. }) = fit(&beats(124.7643, 12_476, 97.0, 1, 867), 0.0) else {
            panic!("one tempo");
        };
        assert!((bpm - 124.7643).abs() < 0.0005, "{bpm}");
    }

    #[test]
    fn a_tempo_that_changes_keeps_every_beat() {
        let mut list = beats(120.0, 12_000, 0.0, 3, 8);
        for (index, beat) in list.iter_mut().enumerate().skip(4) {
            beat.tempo = 10_000;
            beat.time = 2_000 + (index as u32 - 4) * 600;
        }
        let Some(Grid::Beats { beats, bpm }) = fit(&list, 0.0) else {
            panic!("two tempos");
        };
        assert_eq!(beats, [(0, 1.0), (1, 1.5), (2, 2.0), (3, 2.6), (4, 3.2), (5, 3.8)]);
        assert_eq!(bpm, 100.0, "most of what is left");
        // The new tempo starts on a first beat, two beats early.
        for (index, beat) in list.iter_mut().enumerate().skip(4) {
            beat.beat_number = (index % 4) as u16 + 1;
        }
        let Some(Grid::Beats { beats, .. }) = fit(&list, 0.0) else {
            panic!("two tempos");
        };
        let numbers: Vec<_> = beats.iter().map(|beat| beat.0).collect();
        assert_eq!(numbers, [0, 1, 4, 5, 6, 7]);
    }

    #[test]
    fn a_late_file_moves_the_grid_and_not_before_the_start() {
        let list = beats(120.0, 12_000, 10.0, 1, 100);
        let Some(Grid::Fixed { first, .. }) = fit(&list, 0.026) else {
            panic!("one tempo");
        };
        assert!((first - 1.984).abs() < 0.001, "the next bar, {first}");
        assert_eq!(mark(&CueType::Point, 0, u32::MAX, 0.026).start, 0.0);
    }

    /// One `ANLZ` file with these sections: name, header past 12 bytes, content.
    fn file(sections: &[(&[u8; 4], Vec<u8>, Vec<u8>)]) -> Vec<u8> {
        let mut body = Vec::new();
        for (name, head, content) in sections {
            body.extend_from_slice(*name);
            body.extend_from_slice(&(12 + head.len() as u32).to_be_bytes());
            body.extend_from_slice(&((12 + head.len() + content.len()) as u32).to_be_bytes());
            body.extend_from_slice(head);
            body.extend_from_slice(content);
        }
        let mut out = b"PMAI".to_vec();
        out.extend_from_slice(&28u32.to_be_bytes());
        out.extend_from_slice(&(28 + body.len() as u32).to_be_bytes());
        out.extend_from_slice(&[0; 16]);
        out.extend_from_slice(&body);
        out
    }

    /// A list of cues in the older form: pad, start, end.
    fn cues(hot: bool, list: &[(u32, u32, u32)]) -> (&'static [u8; 4], Vec<u8>, Vec<u8>) {
        let mut head = u32::from(hot).to_be_bytes().to_vec();
        head.extend_from_slice(&[0, 0]);
        head.extend_from_slice(&(list.len() as u16).to_be_bytes());
        head.extend_from_slice(&[0xff; 4]);
        let mut content = Vec::new();
        for (pad, start, end) in list {
            content.extend_from_slice(b"PCPT");
            content.extend_from_slice(&28u32.to_be_bytes());
            content.extend_from_slice(&56u32.to_be_bytes());
            content.extend_from_slice(&pad.to_be_bytes());
            content.extend_from_slice(&[0, 0, 0, 0, 0, 0x10, 0, 0, 0xff, 0xff, 0xff, 0xff]);
            content.extend_from_slice(&[if *end == u32::MAX { 1 } else { 2 }, 0, 3, 0xe8]);
            content.extend_from_slice(&start.to_be_bytes());
            content.extend_from_slice(&end.to_be_bytes());
            content.extend_from_slice(&[0; 16]);
        }
        (b"PCOB", head, content)
    }

    #[test]
    fn cues_and_loops_come_from_both_files_once() {
        let dir = std::env::temp_dir().join(format!("dj-anlz-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let none = u32::MAX;
        let dat = file(&[
            cues(true, &[(2, 9_000, none), (1, 25, 7_894)]),
            cues(false, &[(0, 1_000, 2_000), (0, 500, none)]),
        ]);
        let ext = file(&[
            cues(true, &[(4, 100, none), (2, 8_000, none)]),
            cues(false, &[(0, 1_000, 2_001)]),
        ]);
        std::fs::write(dir.join("ANLZ0000.DAT"), dat).unwrap();
        std::fs::write(dir.join("ANLZ0000.EXT"), ext).unwrap();
        let found = read(&dir, Path::new("track.wav")).unwrap();
        let point = |start| Mark { start, end: None };
        let looped = |start, end| Mark { start, end: Some(end) };
        assert_eq!(
            found.hot,
            [(0, looped(0.025, 7.894)), (1, point(8.0)), (3, point(0.1))]
        );
        assert_eq!(found.memory, [point(0.5), looped(1.0, 2.001)]);
        assert_eq!(found.grid, None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn phrases_come_with_the_cues_and_follow_the_grid() {
        let dir = std::env::temp_dir().join(format!("dj-anlz-phrases-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut content = Vec::new();
        for beat in beats(120.0, 12_000, 500.0, 1, 64) {
            content.extend_from_slice(&beat.beat_number.to_be_bytes());
            content.extend_from_slice(&beat.tempo.to_be_bytes());
            content.extend_from_slice(&beat.time.to_be_bytes());
        }
        let head = [0u32.to_be_bytes(), 0x80_0000u32.to_be_bytes(), 64u32.to_be_bytes()].concat();
        std::fs::write(dir.join("ANLZ0000.DAT"), file(&[(b"PQTZ", head, content)])).unwrap();
        let mut structure = crate::phrases::section(1, &[(1, 1), (33, 5)], 65, true);
        let with = |structure: &[u8]| {
            let mut ext = file(&[cues(true, &[(1, 25, u32::MAX)])]);
            ext.extend_from_slice(structure);
            let length = (ext.len() as u32).to_be_bytes();
            ext[8..12].copy_from_slice(&length);
            std::fs::write(dir.join("ANLZ0000.EXT"), ext).unwrap();
            read(&dir, Path::new("track.wav")).unwrap()
        };
        let found = with(&structure);
        assert_eq!(found.hot.len(), 1);
        assert_eq!(
            found.phrases,
            [
                Phrase { start: 0.5, end: 16.5, kind: "intro" },
                Phrase { start: 16.5, end: 32.5, kind: "chorus" },
            ]
        );
        // A size of entry nobody has seen yet: no phrases, but the cues stay.
        structure[15] = 32;
        let found = with(&structure);
        assert_eq!((found.hot.len(), found.phrases.len()), (1, 0));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
