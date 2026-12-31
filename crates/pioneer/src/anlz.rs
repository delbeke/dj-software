//! The analysis files of one track, written.
//!
//! A file is a header and a run of sections, each with a name, the length of
//! its own header, and its whole length. All numbers are big-endian. A player
//! skips a section it does not know, so what each generation needs sits in one
//! of three files: `.DAT` for the oldest, `.EXT`, and `.2EX`.
//!
//! For a track rekordbox put on the stick, only the grid and the cues are
//! replaced. What rekordbox measured and we do not have stays.

use crate::analysis::{Analysis, Grid, Mark};
use crate::picture::Picture;

/// A section as it is in the file, its header included.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Section {
    pub(crate) name: [u8; 4],
    pub(crate) bytes: Vec<u8>,
}

/// How far a mark may move and still be the one that is there.
const SAME: u32 = 2;
/// "No time", and "no pad" in the list of hot cues.
const NONE: u32 = u32::MAX;
/// A player holds no more memory cues than this.
pub const MEMORY_CUES: usize = 10;

fn section(name: &[u8; 4], head: &[&[u8]], content: &[u8]) -> Section {
    let head: Vec<u8> = head.concat();
    let mut bytes = name.to_vec();
    bytes.extend_from_slice(&(12 + head.len() as u32).to_be_bytes());
    bytes.extend_from_slice(&((12 + head.len() + content.len()) as u32).to_be_bytes());
    bytes.extend_from_slice(&head);
    bytes.extend_from_slice(content);
    Section { name: *name, bytes }
}

pub(crate) fn file(sections: &[Section]) -> Vec<u8> {
    let length: usize = sections.iter().map(|section| section.bytes.len()).sum();
    let mut out = b"PMAI".to_vec();
    for number in [28, 28 + length as u32, 1, 0x1_0000, 0x1_0000, 0] {
        out.extend_from_slice(&number.to_be_bytes());
    }
    for section in sections {
        out.extend_from_slice(&section.bytes);
    }
    out
}

pub(crate) fn sections(bytes: &[u8]) -> Option<Vec<Section>> {
    if !bytes.starts_with(b"PMAI") {
        return None;
    }
    let mut rest = bytes.get(number(bytes, 4)? as usize..)?;
    let mut out = Vec::new();
    while !rest.is_empty() {
        let length = number(rest, 8)? as usize;
        if length < 12 {
            return None;
        }
        out.push(Section {
            name: rest.get(..4)?.try_into().ok()?,
            bytes: rest.get(..length)?.to_vec(),
        });
        rest = &rest[length..];
    }
    Some(out)
}

fn number(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

/// The three files of a new track: `DAT`, `EXT`, `2EX`.
pub(crate) fn fresh(
    device_path: &str,
    analysis: &Analysis,
    beats: &[Beat],
    picture: &Picture,
    seek: &[u32],
) -> [Vec<u8>; 3] {
    let path = path_section(device_path);
    let word = |value: u32| value.to_be_bytes();
    let wave = |name, width: u32, tail: u32, content: Vec<u8>| {
        let columns = content.len() as u32 / width;
        section(name, &[&word(width), &word(columns), &word(tail)], &content)
    };
    let small = |name, content: Vec<u8>| {
        let head = [word(content.len() as u32), word(0x1_0000)].concat();
        section(name, &[&head], &content)
    };
    let seek: Vec<u8> = seek.iter().flat_map(|value| value.to_be_bytes()).collect();
    let mut dat = vec![path.clone(), section(b"PVBR", &[&word(0)], &seek)];
    dat.push(grid_section(beats));
    dat.push(small(b"PWAV", picture.small_blue()));
    dat.push(small(b"PWV2", picture.tiny()));
    dat.extend(old_cues(analysis, false, &[]));
    let mut ext = vec![path.clone()];
    ext.push(wave(b"PWV3", 1, 0x0096_0000, picture.blue()));
    ext.extend(old_cues(analysis, true, &[]));
    ext.extend(new_cues(analysis, &[]));
    ext.push(wave(b"PWV5", 2, 0x0096_0305, picture.colour()));
    ext.push(wave(b"PWV4", 6, 0, picture.small_colour()));
    let bands = picture.small_bands();
    let two = vec![
        path,
        wave(b"PWV7", 3, 0x0096_0000, picture.bands()),
        section(b"PWV6", &[&word(3), &word(bands.len() as u32 / 3)], &bands),
        // How the three bands are scaled against each other when drawn.
        section(b"PWVC", &[&[0, 0]], &[0, 84, 0, 104, 0, 104]),
    ];
    [file(&dat), file(&ext), file(&two)]
}

/// The grid and the cues of a file that is on the stick, replaced by ours. A
/// kind of mark we have none of keeps what is there, and so does a mark that
/// did not move: rekordbox may have given it a name or a colour. Returns the
/// new file, and whether its grid is another one now.
pub(crate) fn replace(old: &[u8], analysis: &Analysis, beats: &[Beat], ext: bool) -> Option<(Vec<u8>, bool)> {
    let old = sections(old)?;
    let is = |name: &'static [u8; 4]| move |section: &&Section| &section.name == name;
    let same_grid = beats.is_empty()
        || old
            .iter()
            .find(is(b"PQTZ"))
            .is_some_and(|section| same_beats(&section.bytes, beats));
    let entries = |name| -> Vec<Vec<u8>> {
        old.iter()
            .filter(is(name))
            .flat_map(|section| entries(&section.bytes))
            .collect()
    };
    let (points, named) = (entries(b"PCOB"), entries(b"PCO2"));
    let keep = |hot: bool| if hot { analysis.hot.is_empty() } else { analysis.memory.is_empty() };
    let old_lists = old_cues(analysis, ext, &points);
    let new_lists = new_cues(analysis, &named);
    let mut out = Vec::new();
    for section in &old {
        let ours = match &section.name {
            b"PCOB" | b"PCO2" => {
                let hot = number(&section.bytes, 12)? == 1;
                let list = if &section.name == b"PCOB" { &old_lists } else { &new_lists };
                list.iter()
                    .find(|list| (list.bytes[15] == 1) == hot)
                    .filter(|list| !keep(hot) && !same_marks(&list.bytes, &section.bytes))
                    .cloned()
            }
            b"PQTZ" if !same_grid => Some(grid_section(beats)),
            _ => None,
        };
        out.push(ours.unwrap_or_else(|| section.clone()));
    }
    Some((file(&out), !same_grid))
}

/// How long the detailed waveform is.
pub(crate) fn columns(file_bytes: &[u8]) -> Option<usize> {
    let all = sections(file_bytes)?;
    let wave = all.iter().find(|section| &section.name == b"PWV3")?;
    number(&wave.bytes, 16).map(|count| count as usize)
}

/// The finer grid of the newer players belongs to the grid it was made with.
pub(crate) fn without_fine_grid(file_bytes: &[u8]) -> Option<Vec<u8>> {
    let mut all = sections(file_bytes)?;
    all.retain(|section| &section.name != b"PQT2");
    Some(file(&all))
}

fn path_section(device_path: &str) -> Section {
    let text: Vec<u8> = device_path
        .encode_utf16()
        .chain([0])
        .flat_map(u16::to_be_bytes)
        .collect();
    section(b"PPTH", &[&(text.len() as u32).to_be_bytes()], &text)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Beat {
    /// 1 to 4.
    pub(crate) number: u16,
    /// Hundredths of a beat a minute.
    pub(crate) tempo: u16,
    pub(crate) ms: u32,
}

/// Every beat of the track, as the player counts time.
pub(crate) fn beats(grid: &Grid, seconds: f64, late: f64) -> Vec<Beat> {
    let ms = |time: f64| ((time + late) * 1_000.0).round() as u32;
    let tempo = |bpm: f64| (bpm * 100.0).round().clamp(1.0, 65_535.0) as u16;
    match grid {
        Grid::Fixed { bpm, first } => {
            if !(bpm.is_finite() && *bpm > 0.0) {
                return Vec::new();
            }
            let period = 60.0 / bpm;
            // The first beat may be anywhere. Count back to the start.
            let before = (first / period + 1e-6).floor() as i64;
            (-before..)
                .map(|beat| (beat, first + beat as f64 * period))
                .take_while(|(_, time)| *time < seconds)
                .map(|(beat, time)| Beat {
                    number: beat.rem_euclid(4) as u16 + 1,
                    tempo: tempo(*bpm),
                    ms: ms(time.max(0.0)),
                })
                .collect()
        }
        Grid::Beats { bpm, beats } => {
            let (Some(&(number, start)), Some(&(last, end))) = (beats.first(), beats.last()) else {
                return Vec::new();
            };
            // The tempo from one beat to the next, over the few beats after it
            // that keep it, because an imported beat is a whole millisecond.
            let step = |from: usize| {
                let gap = |at: usize| Some(beats.get(at + 1)?.1 - beats[at].1);
                let first = gap(from)?;
                let same = (from..from + 8)
                    .take_while(|at| gap(*at).is_some_and(|gap| (gap - first).abs() < 0.003))
                    .count();
                Some((beats[from + same].1 - beats[from].1) / same as f64).filter(|step| *step > 0.0)
            };
            let usual = if bpm.is_finite() && *bpm > 0.0 { 60.0 / bpm } else { 0.5 };
            let opening = step(0).unwrap_or(usual);
            let closing = beats.len().checked_sub(2).and_then(step).unwrap_or(usual);
            let beat = |number: i64, time: f64, step: f64| Beat {
                number: number.rem_euclid(4) as u16 + 1,
                tempo: tempo(60.0 / step),
                ms: ms(time),
            };
            // The first and the last tempo run on to the ends of the track.
            let before = (start / opening + 1e-6).floor().max(0.0) as i64;
            let intro = (-before..0).map(|by| beat(number + by, (start + by as f64 * opening).max(0.0), opening));
            let outro = (1..)
                .map(|by| (last + by, end + by as f64 * closing))
                .take_while(|(_, time)| *time < seconds)
                .map(|(number, time)| beat(number, time, closing));
            let inside = beats
                .iter()
                .enumerate()
                .map(|(index, (number, time))| beat(*number, *time, step(index).unwrap_or(closing)));
            intro.chain(inside).chain(outro).collect()
        }
    }
}

fn grid_section(beats: &[Beat]) -> Section {
    let content: Vec<u8> = beats
        .iter()
        .flat_map(|beat| {
            let mut out = beat.number.to_be_bytes().to_vec();
            out.extend_from_slice(&beat.tempo.to_be_bytes());
            out.extend_from_slice(&beat.ms.to_be_bytes());
            out
        })
        .collect();
    let word = |value: u32| value.to_be_bytes();
    section(
        b"PQTZ",
        &[&word(0), &word(0x0008_0000), &word(beats.len() as u32)],
        &content,
    )
}

/// Whether the beats in a stored grid are these ones.
fn same_beats(stored: &[u8], beats: &[Beat]) -> bool {
    let stored: Vec<(u8, u32)> = stored[24.min(stored.len())..]
        .chunks_exact(8)
        .map(|beat| (beat[1], u32::from_be_bytes([beat[4], beat[5], beat[6], beat[7]])))
        .collect();
    // One beat more or less at an end is the same grid.
    stored.len().abs_diff(beats.len()) <= 2
        && !stored.is_empty()
        && stored.iter().skip(1).rev().skip(1).all(|(number, ms)| {
            let near = beats.partition_point(|beat| beat.ms + SAME < *ms);
            beats
                .get(near)
                .is_some_and(|beat| beat.ms.abs_diff(*ms) <= SAME && beat.number == u16::from(*number))
        })
}

/// Whether two lists hold the same marks. rekordbox does not always list the
/// pads in the same order.
fn same_marks(one: &[u8], other: &[u8]) -> bool {
    let sorted = |list| {
        let mut entries = entries(list);
        entries.sort();
        entries
    };
    sorted(one) == sorted(other)
}

fn entries(list: &[u8]) -> Vec<Vec<u8>> {
    let Some(mut rest) = number(list, 4).and_then(|head| list.get(head as usize..)) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    while let Some(length) = number(rest, 8).map(|length| length as usize) {
        if length < 12 || length > rest.len() {
            break;
        }
        out.push(rest[..length].to_vec());
        rest = &rest[length..];
    }
    out
}

/// Milliseconds of a mark: its start, and its end or [`NONE`].
fn times(mark: &Mark) -> (u32, u32) {
    let ms = |time: f64| (time.max(0.0) * 1_000.0).round() as u32;
    (ms(mark.start), mark.end.map_or(NONE, ms))
}

/// The entry in `old` that is this mark. `at` is where its start is stored.
fn known(old: &[Vec<u8>], pad: u32, mark: &Mark, at: usize) -> Option<Vec<u8>> {
    let (start, end) = times(mark);
    old.iter()
        .find(|entry| {
            let near = |at: usize, wanted: u32| {
                number(entry, at).is_some_and(|there| there == wanted || there.abs_diff(wanted) <= SAME)
            };
            number(entry, 12) == Some(pad) && near(at, start) && near(at + 4, end)
        })
        .cloned()
}

/// Hot cues, then memory cues, last one first, as rekordbox lists them.
fn lists(analysis: &Analysis) -> [Vec<(u32, Mark)>; 2] {
    let mut hot: Vec<_> = analysis
        .hot
        .iter()
        .filter(|(pad, _)| *pad < 8)
        .map(|(pad, mark)| (u32::from(*pad) + 1, *mark))
        .collect();
    hot.sort_by_key(|(pad, _)| std::cmp::Reverse(*pad));
    let mut memory: Vec<_> = analysis.memory.iter().map(|mark| (0, *mark)).collect();
    memory.sort_by(|a, b| a.1.start.total_cmp(&b.1.start));
    memory.truncate(MEMORY_CUES);
    memory.reverse();
    [hot, memory]
}

/// The two `PCOB` lists. The first file holds pads A to C and the memory cues.
/// The second holds the other pads, and an empty list of memory cues.
fn old_cues(analysis: &Analysis, ext: bool, old: &[Vec<u8>]) -> Vec<Section> {
    let [mut hot, mut memory] = lists(analysis);
    hot.retain(|(pad, _)| (*pad > 3) == ext);
    if ext {
        memory.clear();
    }
    [(1u32, hot), (0, memory)]
        .into_iter()
        .map(|(kind, list)| {
            let count = list.len();
            let content: Vec<u8> = list
                .iter()
                .enumerate()
                .flat_map(|(index, (pad, mark))| {
                    // A memory cue names the one before and after it.
                    let order = |there: bool, value: usize| {
                        if kind == 0 && there { value as u16 } else { u16::MAX }
                    };
                    let mut entry = known(old, *pad, mark, 32).unwrap_or_else(|| point(*pad, mark));
                    entry[24..26].copy_from_slice(&order(index > 0, index.wrapping_sub(1)).to_be_bytes());
                    entry[26..28].copy_from_slice(&order(index + 1 < count, index + 1).to_be_bytes());
                    entry
                })
                .collect();
            let last = if kind == 0 && count > 0 { count as u32 - 1 } else { NONE };
            let word = |value: u32| value.to_be_bytes();
            section(b"PCOB", &[&word(kind), &word(count as u32), &word(last)], &content)
        })
        .collect()
}

fn point(pad: u32, mark: &Mark) -> Vec<u8> {
    let (start, end) = times(mark);
    let kind = if mark.end.is_some() { 2 } else { 1 };
    let mut out = b"PCPT".to_vec();
    for value in [28, 56, pad, 0, 0x1_0000, NONE] {
        out.extend_from_slice(&u32::to_be_bytes(value));
    }
    out.extend_from_slice(&[kind, 0, 0x03, 0xe8]);
    out.extend_from_slice(&start.to_be_bytes());
    out.extend_from_slice(&end.to_be_bytes());
    out.resize(56, 0);
    out
}

/// The two `PCO2` lists, which hold every pad and every memory cue.
fn new_cues(analysis: &Analysis, old: &[Vec<u8>]) -> Vec<Section> {
    let bpm = analysis.grid.as_ref().map(|grid| match grid {
        Grid::Fixed { bpm, .. } | Grid::Beats { bpm, .. } => *bpm,
    });
    let [hot, memory] = lists(analysis);
    [(1u32, hot), (0, memory)]
        .into_iter()
        .map(|(kind, list)| {
            let content: Vec<u8> = list
                .iter()
                .flat_map(|(pad, mark)| {
                    known(old, *pad, mark, 20).unwrap_or_else(|| named(*pad, mark, bpm))
                })
                .collect();
            let count = [(list.len() as u16).to_be_bytes(), [0, 0]].concat();
            section(b"PCO2", &[&kind.to_be_bytes(), &count], &content)
        })
        .collect()
}

fn named(pad: u32, mark: &Mark, bpm: Option<f64>) -> Vec<u8> {
    let (start, end) = times(mark);
    let kind = if mark.end.is_some() { 2 } else { 1 };
    let mut out = b"PCP2".to_vec();
    for value in [16, 88, pad] {
        out.extend_from_slice(&u32::to_be_bytes(value));
    }
    out.extend_from_slice(&[kind, 0, 0x03, 0xe8]);
    out.extend_from_slice(&start.to_be_bytes());
    out.extend_from_slice(&end.to_be_bytes());
    out.extend_from_slice(&[0, 1, 0, 0, 0, 0, 0, 0]);
    // The length of a loop in beats, as a fraction, when it is a plain one.
    let beats = mark.end.zip(bpm).map(|(end, bpm)| (end - mark.start) * bpm / 60.0);
    let fraction = beats.and_then(|beats| {
        [(1u16, 32u16), (1, 16), (1, 8), (1, 4), (1, 2)]
            .into_iter()
            .chain((0..10).map(|power| (1 << power, 1)))
            .find(|(over, under)| {
                let whole = f64::from(*over) / f64::from(*under);
                (beats / whole - 1.0).abs() < 0.01
            })
    });
    let (over, under) = fraction.unwrap_or((0, 0));
    out.extend_from_slice(&over.to_be_bytes());
    out.extend_from_slice(&under.to_be_bytes());
    // No name.
    out.extend_from_slice(&[0; 4]);
    // The colours rekordbox gives a pad: green, and orange for a loop. Each is
    // a number in its own list, and red, green, and blue.
    out.extend_from_slice(&match (pad, mark.end) {
        (0, _) => [0; 4],
        (_, None) => [0x16, 0x1a, 0xff, 0],
        (_, Some(_)) => [0x24, 0xff, 0x8c, 0],
    });
    out.resize(88, 0);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis;
    use std::path::Path;

    fn write(folder: &Path, files: &[Vec<u8>]) {
        std::fs::create_dir_all(folder).unwrap();
        for (bytes, end) in files.iter().zip(["DAT", "EXT", "2EX"]) {
            std::fs::write(folder.join(format!("ANLZ0000.{end}")), bytes).unwrap();
        }
    }

    fn point_at(start: f64) -> Mark {
        Mark { start, end: None }
    }

    fn whole() -> Analysis {
        Analysis {
            grid: Some(Grid::Fixed { bpm: 124.0, first: 1.017 }),
            hot: vec![
                (0, point_at(0.533)),
                (2, Mark { start: 8.0, end: Some(8.0 + 8.0 * 60.0 / 124.0) }),
                (7, point_at(30.25)),
            ],
            memory: vec![point_at(0.533), Mark { start: 12.0, end: Some(14.0) }],
            phrases: Vec::new(),
        }
    }

    fn silence() -> Picture {
        Picture::measure(&vec![[0.0; 2]; 44_100 * 40], 44_100, 0.0)
    }

    fn files(analysis: &Analysis) -> [Vec<u8>; 3] {
        let beats = beats(analysis.grid.as_ref().unwrap(), 40.0, 0.0);
        fresh("/Contents/a.wav", analysis, &beats, &silence(), &[0; 401])
    }

    fn read_back(name: &str, files: &[Vec<u8>]) -> Analysis {
        let dir = std::env::temp_dir().join(format!("dj-write-{name}-{}", std::process::id()));
        write(&dir, files);
        let found = analysis::read(&dir, Path::new("a.wav")).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        found
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 0.0011
    }

    #[test]
    fn what_is_written_reads_back() {
        let analysis = whole();
        let found = read_back("back", &files(&analysis));
        let Some(Grid::Fixed { bpm, first }) = found.grid else {
            panic!("one tempo");
        };
        assert_eq!(bpm, 124.0);
        assert!(close(first, 1.017), "{first}");
        assert_eq!(found.hot.len(), 3);
        for ((pad, mark), (other, written)) in found.hot.iter().zip(&analysis.hot) {
            assert_eq!(pad, other);
            assert!(close(mark.start, written.start));
            assert_eq!(mark.end.is_some(), written.end.is_some());
        }
        assert_eq!(found.memory.len(), 2);
        assert!(close(found.memory[1].end.unwrap(), 14.0));
    }

    #[test]
    fn beats_run_from_the_start_with_the_bar_in_place() {
        let grid = Grid::Fixed { bpm: 120.0, first: 1.25 };
        let list = beats(&grid, 3.0, 0.026);
        assert_eq!(list[0], Beat { number: 3, tempo: 12_000, ms: 276 });
        assert_eq!(list[2], Beat { number: 1, tempo: 12_000, ms: 1_276 });
        assert_eq!(list.len(), 6);
        let grid = Grid::Beats { bpm: 100.0, beats: vec![(0, 1.0), (1, 1.5), (4, 2.1)] };
        let list = beats(&grid, 3.0, 0.0);
        let tempos: Vec<_> = list.iter().map(|beat| beat.tempo).collect();
        assert_eq!(tempos, [12_000, 12_000, 12_000, 10_000, 10_000, 10_000]);
        let numbers: Vec<_> = list.iter().map(|beat| beat.number).collect();
        assert_eq!(numbers, [3, 4, 1, 2, 1, 2], "a bar that starts early");
        assert_eq!((list[0].ms, list[5].ms), (0, 2_700));
    }

    #[test]
    fn a_tempo_that_changes_reads_back_beat_by_beat() {
        // 100 BPM, then 125 BPM from a bar that starts two beats early.
        let mut told: Vec<(i64, f64)> = (0..30).map(|beat| (beat, 2.0 + beat as f64 * 0.6)).collect();
        told.extend((0..38).map(|beat| (32 + beat, 20.0 + beat as f64 * 0.48)));
        let analysis = Analysis {
            grid: Some(Grid::Beats { bpm: 125.0, beats: told.clone() }),
            ..whole()
        };
        let found = read_back("tempos", &files(&analysis));
        let Some(Grid::Beats { bpm, beats }) = found.grid else {
            panic!("two tempos");
        };
        assert_eq!(bpm, 125.0);
        // The file starts with three beats before the first bar here.
        let bar = beats.iter().position(|(_, time)| close(*time, 2.0)).unwrap();
        let from = beats[bar].0;
        assert_eq!(from % 4, 0);
        for ((number, time), (told, at)) in beats[bar..].iter().zip(&told) {
            assert_eq!(number - from, *told);
            assert!(close(*time, *at), "{time} {at}");
        }
    }

    #[test]
    fn lists_are_laid_out_as_rekordbox_does() {
        let [dat, ext, _] = files(&whole());
        let named = |file: &[u8], name: &[u8; 4]| -> Vec<Vec<u8>> {
            let all = sections(file).unwrap().into_iter();
            all.filter(|section| &section.name == name).map(|section| section.bytes).collect()
        };
        let points = named(&dat, b"PCOB");
        assert_eq!(points[0][12..24], [0, 0, 0, 1, 0, 0, 0, 2, 0xff, 0xff, 0xff, 0xff]);
        // Two memory cues: the later one first, each with its neighbour.
        assert_eq!(points[1][12..24], [0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 1]);
        assert_eq!(points[1][48..52], [0xff, 0xff, 0, 1]);
        assert_eq!(points[1][104..108], [0, 0, 0xff, 0xff]);
        let extended = named(&ext, b"PCO2");
        assert_eq!(extended[0][12..20], [0, 0, 0, 1, 0, 3, 0, 0]);
        assert_eq!(extended[0][20 + 44..20 + 47], [0x16, 0x1a, 0xff]);
        // Pad H, then pad C, a loop of 8 beats.
        assert_eq!(extended[0][20 + 88 + 15], 3);
        assert_eq!(extended[0][20 + 88 + 36..20 + 88 + 40], [0, 8, 0, 1]);
    }

    #[test]
    fn a_named_cue_and_what_we_cannot_measure_stay() {
        let mut analysis = whole();
        let [dat, ext, _] = files(&analysis);
        // As if rekordbox had coloured pad A, and measured something else too.
        let mut all = sections(&ext).unwrap();
        let hot = all.iter_mut().find(|section| &section.name == b"PCO2").unwrap();
        let pad_a = 20 + 2 * 88;
        hot.bytes[pad_a + 44] = 0x22;
        all.push(section(b"PNEW", &[], b"phrases"));
        all.push(section(b"PQT2", &[], b"fine"));
        let ext = file(&all);

        let list = beats(analysis.grid.as_ref().unwrap(), 40.0, 0.0);
        let (same, moved) = replace(&ext, &analysis, &list, true).unwrap();
        assert_eq!((same == ext, moved), (true, true), "no grid in this file");
        assert_eq!(replace(&dat, &analysis, &list, false), Some((dat.clone(), false)));

        // Pad H moves, the memory cues are gone here, and the grid is new.
        analysis.hot[2].1.start = 31.0;
        analysis.memory.clear();
        analysis.grid = Some(Grid::Fixed { bpm: 125.0, first: 0.0 });
        let list = beats(analysis.grid.as_ref().unwrap(), 40.0, 0.0);
        let (new_dat, moved) = replace(&dat, &analysis, &list, false).unwrap();
        assert!(moved);
        let (new_ext, _) = replace(&ext, &analysis, &list, true).unwrap();
        let new_ext = without_fine_grid(&new_ext).unwrap();
        let all = sections(&new_ext).unwrap();
        let hot = all.iter().find(|section| &section.name == b"PCO2").unwrap();
        assert_eq!(hot.bytes[pad_a + 44], 0x22, "the colour of pad A");
        assert!(all.iter().any(|section| &section.name == b"PNEW"));
        assert!(!all.iter().any(|section| &section.name == b"PQT2"));
        let found = read_back("again", &[new_dat, new_ext]);
        assert!(close(found.hot[2].1.start, 31.0));
        assert_eq!(found.memory.len(), 2, "none here, so the stick keeps its own");
        assert_eq!(found.grid, Some(Grid::Fixed { bpm: 125.0, first: 0.0 }));
    }
}
