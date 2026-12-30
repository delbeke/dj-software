//! The phrases rekordbox found in a track: intro, chorus, outro, and so on.
//!
//! They are in the `PSSI` section of the `.EXT` file, and only when phrase
//! analysis was on in rekordbox. A phrase starts on a beat of rekordbox's own
//! grid, counted from 1. rekordbox 6 and later scrambles the section with a
//! fixed pattern on a stick, but not in its own folder. The layout is described at
//! <https://djl-analysis.deepsymmetry.org/rekordbox-export-analysis/anlz.html#song-structure-tag>.
//! rekordcrate reads the section and does not give its content out.

/// A part of the arrangement, in seconds from the first sample our decoder
/// gives. `kind` is one of [`KINDS`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Phrase {
    pub start: f64,
    pub end: f64,
    pub kind: &'static str,
}

/// Every name a phrase can have.
pub const KINDS: [&str; 7] = ["intro", "up", "down", "verse", "bridge", "chorus", "outro"];

const PATTERN: [u8; 19] = [
    0xcb, 0xe1, 0xee, 0xfa, 0xe5, 0xee, 0xad, 0xee, 0xe9, 0xd2, 0xe9, 0xeb, 0xe1, 0xe9, 0xf3, 0xe8,
    0xe9, 0xf4, 0xe1,
];
/// Where the count of phrases is, and where the scrambled part starts.
const COUNT: usize = 16;
const BODY: usize = 18;
/// In the scrambled part: the beat the last phrase ends on, and the first entry.
const END: usize = 8;
const ENTRIES: usize = 14;
const ENTRY: usize = 24;

/// The phrases of one `PSSI` section, its header included. `beats` is when
/// each beat of the grid is. Nothing when the section is not one we know.
pub(crate) fn read(section: &[u8], beats: &[f64]) -> Vec<Phrase> {
    entries(section, beats).unwrap_or_default()
}

fn entries(section: &[u8], beats: &[f64]) -> Option<Vec<Phrase>> {
    if section.get(12..COUNT)? != (ENTRY as u32).to_be_bytes() {
        return None;
    }
    let count = usize::from(word(section, COUNT)?);
    let mut body = section.get(BODY..)?.to_vec();
    if !(1..=3).contains(&word(&body, 0)?) {
        for (at, byte) in body.iter_mut().enumerate() {
            *byte ^= PATTERN[at % PATTERN.len()].wrapping_add(count as u8);
        }
    }
    let mood = word(&body, 0)?;
    let mut starts = Vec::with_capacity(count + 1);
    for index in 0..count {
        let at = ENTRIES + index * ENTRY;
        starts.push((word(&body, at + 2)?, word(&body, at + 4)?));
    }
    starts.push((word(&body, END)?, 0));
    let phrases = starts.windows(2).filter_map(|pair| {
        let (start, end) = (time(beats, pair[0].0)?.max(0.0), time(beats, pair[1].0)?);
        let kind = name(mood, pair[0].1)?;
        (end > start).then_some(Phrase { start, end, kind })
    });
    Some(phrases.collect())
}

/// When a beat is, counted from 1. The end of the last phrase can lie a beat
/// or more past the grid.
fn time(beats: &[f64], number: u16) -> Option<f64> {
    let at = usize::from(number).checked_sub(1)?;
    if let Some(time) = beats.get(at) {
        return Some(*time);
    }
    let [.., before, last] = beats else {
        return None;
    };
    Some(last + (at + 1 - beats.len()) as f64 * (last - before))
}

/// What rekordbox calls a phrase. The numbers mean something else in each of
/// the three moods. `Verse 1` to `Verse 6` and `Up 1` to `Up 3` are told apart
/// for the lights, so the number is left out.
fn name(mood: u16, kind: u16) -> Option<&'static str> {
    Some(match (mood, kind) {
        (1..=3, 1) => "intro",
        (1, 2) => "up",
        (1, 3) => "down",
        (1, 5) => "chorus",
        (1, 6) => "outro",
        (2 | 3, 2..=7) => "verse",
        (2 | 3, 8) => "bridge",
        (2 | 3, 9) => "chorus",
        (2 | 3, 10) => "outro",
        _ => return None,
    })
}

fn word(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(bytes.get(at..at + 2)?.try_into().ok()?))
}

/// A section as rekordbox writes it, for a test. Each phrase is a beat and a
/// number for its kind.
#[cfg(test)]
pub(crate) fn section(mood: u16, list: &[(u16, u16)], end: u16, scrambled: bool) -> Vec<u8> {
    let mut body = mood.to_be_bytes().to_vec();
    body.extend_from_slice(&[0; 6]);
    body.extend_from_slice(&end.to_be_bytes());
    body.extend_from_slice(&[0; 4]);
    for (index, (beat, kind)) in list.iter().enumerate() {
        let mut entry = Vec::new();
        for value in [index as u16 + 1, *beat, *kind] {
            entry.extend_from_slice(&value.to_be_bytes());
        }
        entry.resize(ENTRY, 0);
        body.extend_from_slice(&entry);
    }
    if scrambled {
        for (at, byte) in body.iter_mut().enumerate() {
            *byte ^= PATTERN[at % PATTERN.len()].wrapping_add(list.len() as u8);
        }
    }
    let mut out = b"PSSI".to_vec();
    out.extend_from_slice(&32u32.to_be_bytes());
    out.extend_from_slice(&((BODY + body.len()) as u32).to_be_bytes());
    out.extend_from_slice(&(ENTRY as u32).to_be_bytes());
    out.extend_from_slice(&(list.len() as u16).to_be_bytes());
    out.extend_from_slice(&body);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn beats(count: usize) -> Vec<f64> {
        (0..count).map(|index| 0.25 + index as f64 * 0.5).collect()
    }

    fn found(section: &[u8], beats: &[f64]) -> Vec<(f64, f64, &'static str)> {
        let phrases = read(section, beats);
        phrases.iter().map(|phrase| (phrase.start, phrase.end, phrase.kind)).collect()
    }

    #[test]
    fn a_scrambled_section_reads_like_a_plain_one() {
        let list = [(1, 1), (33, 2), (65, 5), (97, 3), (129, 6)];
        let expected = [
            (0.25, 16.25, "intro"),
            (16.25, 32.25, "up"),
            (32.25, 48.25, "chorus"),
            (48.25, 64.25, "down"),
            (64.25, 80.25, "outro"),
        ];
        for scrambled in [false, true] {
            // The end is one beat past the grid.
            let bytes = section(1, &list, 161, scrambled);
            assert_eq!(found(&bytes, &beats(160)), expected, "scrambled: {scrambled}");
        }
    }

    #[test]
    fn a_number_means_something_else_in_another_mood() {
        let kinds = |mood| -> Vec<_> {
            let list: Vec<_> = (1..=10).map(|kind| (kind * 8 - 7, kind)).collect();
            let phrases = read(&section(mood, &list, 81, true), &beats(100));
            phrases.iter().map(|phrase| phrase.kind).collect()
        };
        assert_eq!(kinds(1), ["intro", "up", "down", "chorus", "outro"], "an unknown one is left out");
        for mood in [2, 3] {
            let all = kinds(mood);
            assert_eq!((all[0], all[7], all[8], all[9]), ("intro", "bridge", "chorus", "outro"));
            assert!(all[1..7].iter().all(|kind| *kind == "verse"));
            assert!(all.iter().all(|kind| KINDS.contains(kind)));
        }
    }

    #[test]
    fn a_damaged_section_gives_nothing() {
        let whole = section(1, &[(1, 1), (33, 5)], 65, true);
        for length in 0..whole.len() - ENTRY + 4 {
            assert!(read(&whole[..length], &beats(70)).is_empty(), "{length} bytes");
        }
        assert!(read(&whole, &[]).is_empty(), "no grid to count in");
        assert!(read(&section(1, &[(0, 1)], 0, false), &beats(70)).is_empty(), "there is no beat 0");
        assert!(read(&section(9, &[(1, 1)], 33, false), &beats(70)).is_empty(), "no such mood");
    }
}
