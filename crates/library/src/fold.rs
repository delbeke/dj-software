//! The text a search compares. A track's words and the words a DJ types are
//! both folded the same way, so `celine` finds `Céline` and `ac dc` finds
//! `AC/DC`.
//!
//! Folding writes every letter as plain ASCII (`ø` is `o`, `ß` is `ss`, `æ`
//! is `ae`), lowercases it, turns spaces and underscores into one space, and
//! drops every other mark. Dropping a mark instead of spacing it joins its
//! neighbours, which is what makes `dont` find `Don't` and `acdc` find
//! `AC/DC`. A search word matches anywhere inside the folded text, so `ac dc`
//! still finds the joined `acdc`.
//!
//! The catalogue keeps each track's folded words in `track_words`, filled by
//! triggers that call [`SQL_NAME`]. The triggers turn a path's separators into
//! spaces first, so a folder and a file name stay two words. Every connection
//! registers the function before it writes a track.

use rusqlite::functions::FunctionFlags;
use rusqlite::Connection;

/// The SQL name of [`fold`]. A tool that opens the file without registering
/// it can read the catalogue, but cannot write a track or a location.
pub const SQL_NAME: &str = "dj_fold";

/// The folded form of `text`: lowercase ASCII letters and digits, with single
/// spaces between words and none at either end.
pub fn fold(text: &str) -> String {
    let plain = deunicode::deunicode(text);
    let mut out = String::with_capacity(plain.len());
    let mut space = false;
    for ch in plain.chars() {
        if ch.is_ascii_alphanumeric() {
            if space && !out.is_empty() {
                out.push(' ');
            }
            space = false;
            out.push(ch.to_ascii_lowercase());
        } else if ch.is_whitespace() || ch == '_' {
            space = true;
        }
    }
    out
}

/// The words of a search, folded. Empty when nothing in it can be matched.
pub fn words(text: &str) -> Vec<String> {
    fold(text)
        .split(' ')
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect()
}

pub fn register(conn: &Connection) -> rusqlite::Result<()> {
    conn.create_scalar_function(
        SQL_NAME,
        1,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| {
            let text: Option<String> = ctx.get(0)?;
            Ok(text.as_deref().map(fold).unwrap_or_default())
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accents_and_letters_become_plain() {
        assert_eq!(fold("Céline Dion"), "celine dion");
        assert_eq!(fold("CÉLINE"), "celine");
        assert_eq!(fold("Björk"), "bjork");
        assert_eq!(fold("Røyksopp"), "royksopp");
        assert_eq!(fold("Straße"), "strasse");
        assert_eq!(
            fold("Sigur Rós – Ágætis byrjun"),
            "sigur ros agaetis byrjun"
        );
    }

    #[test]
    fn marks_join_and_spaces_separate() {
        assert_eq!(fold("AC/DC"), "acdc");
        assert_eq!(fold("Guns N' Roses"), "guns n roses");
        assert_eq!(fold("Don’t Stop"), "dont stop");
        assert_eq!(fold("M.I.A."), "mia");
        assert_eq!(fold("Jay-Z"), "jayz");
        assert_eq!(fold("  deep__house  01.mp3 "), "deep house 01mp3");
        assert_eq!(fold("100%"), "100");
        assert_eq!(fold("!!!"), "");
    }

    #[test]
    fn a_search_is_its_folded_words() {
        assert_eq!(words(" Céline  dion "), ["celine", "dion"]);
        assert!(words("  ").is_empty());
        assert!(words("%_").is_empty());
    }
}
