//! rekordbox writes a key the way its settings show it: `8A` or `Am`. The
//! catalogue stores one spelling, so a filter finds every track in that key.

const MAJOR: [&str; 12] = [
    "C", "Db", "D", "Eb", "E", "F", "F#", "G", "Ab", "A", "Bb", "B",
];
const MINOR: [&str; 12] = [
    "Cm", "C#m", "Dm", "Ebm", "Em", "Fm", "F#m", "Gm", "G#m", "Am", "Bbm", "Bm",
];

/// The catalogue's name for a key. Text that is not a key is dropped.
pub(crate) fn note_name(text: &str) -> Option<String> {
    let text = text.trim();
    let (tonic, minor) = wheel(text).or_else(|| note(text))?;
    let names = if minor { MINOR } else { MAJOR };
    Some(names[tonic].to_string())
}

/// `1A` to `12B`. One step on the wheel is a fifth, and `8B` is C.
fn wheel(text: &str) -> Option<(usize, bool)> {
    let mode = text.chars().last()?;
    let number: usize = text.strip_suffix(mode)?.parse().ok()?;
    if !(1..=12).contains(&number) {
        return None;
    }
    let major = (number + 4) % 12 * 7 % 12;
    match mode {
        'B' | 'b' => Some((major, false)),
        'A' | 'a' => Some(((major + 9) % 12, true)),
        _ => None,
    }
}

fn note(text: &str) -> Option<(usize, bool)> {
    let mut rest = text.chars();
    let natural = match rest.next()?.to_ascii_uppercase() {
        'C' => 0,
        'D' => 2,
        'E' => 4,
        'F' => 5,
        'G' => 7,
        'A' => 9,
        'B' => 11,
        _ => return None,
    };
    let rest = rest.as_str();
    let (tonic, mode) = if let Some(mode) = rest.strip_prefix(['#', '♯']) {
        (natural + 1, mode)
    } else if let Some(mode) = rest.strip_prefix(['b', '♭']) {
        (natural + 11, mode)
    } else {
        (natural, rest)
    };
    match mode.trim() {
        "" | "maj" | "M" => Some((tonic % 12, false)),
        "m" | "min" => Some((tonic % 12, true)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::note_name;

    #[test]
    fn both_spellings_give_the_catalogue_name() {
        for (text, name) in [
            ("8A", "Am"), ("8B", "C"), ("1A", "G#m"), ("1B", "B"), ("12A", "C#m"),
            ("12B", "E"), ("10A", "Bm"), ("7A", "Dm"), ("4A", "Fm"), ("6B", "Bb"),
            ("Am", "Am"), ("Abm", "G#m"), ("Dbm", "C#m"), ("C#", "Db"), ("Gb", "F#"),
            ("Cb", "B"), (" F#m ", "F#m"),
        ] {
            assert_eq!(note_name(text).as_deref(), Some(name), "{text}");
        }
        for text in ["", "13A", "0B", "H", "Unknown", "Amx"] {
            assert_eq!(note_name(text), None, "{text}");
        }
    }
}
