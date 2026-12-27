//! The pages of a Device Library, linked the way rekordbox links them.
//!
//! `rekordcrate` reads what it writes, but rekordbox is stricter and calls such
//! a library corrupted. In every file rekordbox makes, a table is a chain of
//! pages, and the last one points at an empty page that is kept for the next
//! rows of that table. That page often lies past the end of the file, and it
//! always comes after the pages in use: rekordbox 7.3 stops with an update
//! error when it does not.
//! [`tidy`] brings a library in that form, and [`check`] tells whether it is.

use std::collections::HashSet;

use crate::write::failed;
use crate::Error;

const PAGE: usize = 4096;
/// Where the rows start: after the header of the page and that of its rows.
const HEAP: usize = 40;
const GROUP: usize = 16;
const NONE: u32 = 0x03ff_ffff;
const EMPTY_SLOT: u32 = NONE << 3;
/// How many pages an index page can list.
const SLOTS: usize = 1004;

const TRACKS: u32 = 0;
const ARTISTS: u32 = 2;
const ALBUMS: u32 = 3;
const ENTRIES: u32 = 8;
const MENUS: u32 = 18;
const HISTORY: u32 = 19;

/// What rekordbox puts in the table of type 18, the same on every stick.
const MENU_ROWS: [[u16; 4]; 17] = [
    [1, 6, 0x001, 0],
    [21, 7, 0x001, 0],
    [14, 8, 0x001, 0],
    [8, 9, 0x001, 0],
    [9, 10, 0x001, 0],
    [10, 11, 0x001, 0],
    [15, 13, 0x001, 0],
    [13, 15, 0x001, 0],
    [23, 16, 0x001, 0],
    [22, 17, 0x001, 0],
    [25, 0, 0x100, 0],
    [26, 1, 0x200, 0],
    [2, 2, 0x300, 0],
    [3, 3, 0x400, 0],
    [5, 4, 0x500, 0],
    [6, 5, 0x600, 0],
    [11, 12, 0x700, 0],
];

fn u16_at(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

fn set16(bytes: &mut [u8], at: usize, value: u16) {
    bytes[at..at + 2].copy_from_slice(&value.to_le_bytes());
}

fn set32(bytes: &mut [u8], at: usize, value: u32) {
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

/// Where the flags of a group of rows are. The groups go down from the end.
fn group(index: usize) -> usize {
    PAGE - 36 * index - 4
}

fn slots(page: &[u8]) -> usize {
    (u32_at(page, 24) & 0x1fff) as usize
}

/// The place in the page of the row in this slot, unless it was deleted.
fn row(page: &[u8], slot: usize) -> Option<usize> {
    let flags = group(slot / GROUP);
    let there = u16_at(page, flags) >> (slot % GROUP) & 1 == 1;
    there.then(|| HEAP + usize::from(u16_at(page, flags - 2 - 2 * (slot % GROUP))))
}

fn rows(page: &[u8]) -> Vec<usize> {
    (0..slots(page)).filter_map(|slot| row(page, slot)).collect()
}

/// Rows of these tables carry their slot, times 32.
fn numbered(kind: u32) -> bool {
    [TRACKS, ARTISTS, ALBUMS, HISTORY].contains(&kind)
}

fn misnumbered(page: &[u8], kind: u32) -> bool {
    numbered(kind)
        && (0..slots(page)).any(|slot| {
            row(page, slot).is_some_and(|at| u16_at(page, at + 2) != slot as u16 * 32)
        })
}

/// A page with these rows and nothing else, all of one size.
fn fresh(index: u32, kind: u32, rows: &[Vec<u8>]) -> Vec<u8> {
    let mut page = vec![0; PAGE];
    set32(&mut page, 4, index);
    set32(&mut page, 8, kind);
    let mut used = 0;
    for (slot, row) in rows.iter().enumerate() {
        page[HEAP + used..HEAP + used + row.len()].copy_from_slice(row);
        let flags = group(slot / GROUP);
        set16(&mut page, flags - 2 - 2 * (slot % GROUP), used as u16);
        let there = u16_at(&page, flags) | 1 << (slot % GROUP);
        set16(&mut page, flags, there);
        used += row.len().next_multiple_of(4);
    }
    let count = rows.len();
    let table = 4 * count.div_ceil(GROUP) + 2 * count;
    set32(&mut page, 24, (count | count << 13) as u32 | 0x24 << 24);
    set16(&mut page, 28, (PAGE - HEAP - used - table) as u16);
    set16(&mut page, 30, used as u16);
    page
}

/// A page that starts a table and has no rows itself.
fn index_page(index: u32, kind: u32) -> Vec<u8> {
    let mut page = vec![0; PAGE];
    for (at, value) in [(4, index), (8, kind), (16, 1), (24, 0x64 << 24)] {
        set32(&mut page, at, value);
    }
    set32(&mut page, 32, 0x1fff_1fff);
    set32(&mut page, 36, SLOTS as u32);
    set32(&mut page, 40, index);
    set32(&mut page, 48, NONE);
    set32(&mut page, 56, 0x1fff << 16);
    for slot in 0..SLOTS {
        set32(&mut page, 60 + 4 * slot, EMPTY_SLOT);
    }
    page
}

/// The library of tags for a stick that has none, with no tags in it. The one
/// row it does have names the collection the tags come from: 0, for none, as
/// in the OneLibrary.
pub(crate) fn no_tags() -> Result<Vec<u8>, Error> {
    const KINDS: u32 = 9;
    const SOURCE: u32 = 7;
    let mut bytes = vec![0; PAGE];
    for (at, value) in [(4, PAGE as u32), (8, KINDS), (12, 2 * KINDS + 1), (16, 5), (20, 1)] {
        set32(&mut bytes, at, value);
    }
    let mut row = vec![0; 60];
    row[1] = 7;
    // Where its texts are, all of them empty.
    row[28..40].copy_from_slice(&[3, 0x22, 0x23, 0x24, 0x25, 0x26, 3, 3, 3, 3, 3, 0]);
    let mut tables = Vec::new();
    for kind in 0..KINDS {
        let first = 2 * kind + 1;
        bytes.extend(index_page(first, kind));
        let mut chain = vec![first];
        if kind == SOURCE {
            let mut page = fresh(first + 1, kind, &[row.clone()]);
            set32(&mut page, 16, 1);
            set16(&mut page, 32, 1);
            set16(&mut page, group(0) + 2, 1);
            bytes.extend(page);
            chain.push(first + 1);
        } else {
            bytes.extend([0; PAGE]);
        }
        let at = 28 + 16 * kind as usize;
        set32(&mut bytes, at, kind);
        set32(&mut bytes, at + 8, first);
        tables.push(Table { kind, spare: if kind == SOURCE { 0 } else { first + 1 }, chain });
    }
    link(&mut bytes, &mut tables);
    bytes.truncate(2 * KINDS as usize * PAGE);
    check(&bytes)?;
    Ok(bytes)
}

/// The event rekordbox writes when it is done with a stick.
fn event(tracks: u32, date: &str) -> Vec<u8> {
    let mut row = vec![0x80, 2, 0, 0];
    row.extend(tracks.to_le_bytes());
    row.extend([0; 4]);
    row.push((date.len() as u8 + 1) << 1 | 1);
    row.extend(date.as_bytes());
    row.extend([0x19, 0x1e, 0x0b]);
    row.extend(b"1000");
    row.push(3);
    row.resize(row.len().next_multiple_of(4), 0);
    row
}

struct Table {
    kind: u32,
    /// The page kept for the next rows.
    spare: u32,
    /// An index page, then the pages with rows.
    chain: Vec<u32>,
}

fn tables(bytes: &[u8]) -> Result<Vec<Table>, Error> {
    if bytes.len() < PAGE || u32_at(bytes, 4) as usize != PAGE {
        return Err(failed("the library has an unknown page size"));
    }
    let pages = (bytes.len() / PAGE) as u32;
    let count = u32_at(bytes, 8) as usize;
    if count > (PAGE - 28) / 16 {
        return Err(failed("the library has too many tables"));
    }
    let mut seen = HashSet::new();
    (0..count)
        .map(|table| {
            let at = 28 + 16 * table;
            let last = u32_at(bytes, at + 12);
            let mut chain = vec![u32_at(bytes, at + 8)];
            loop {
                let index = chain[chain.len() - 1];
                if index == 0 || index >= pages || !seen.insert(index) {
                    return Err(failed("the pages of the library are not in order"));
                }
                if index == last {
                    break;
                }
                chain.push(u32_at(bytes, index as usize * PAGE + 12));
            }
            Ok(Table {
                kind: u32_at(bytes, at),
                spare: u32_at(bytes, at + 4),
                chain,
            })
        })
        .collect()
}

fn page(bytes: &[u8], index: u32) -> Option<&[u8]> {
    let at = index as usize * PAGE;
    bytes.get(at..at + PAGE)
}

fn page_mut(bytes: &mut [u8], index: u32) -> &mut [u8] {
    let at = index as usize * PAGE;
    &mut bytes[at..at + PAGE]
}

/// Bring a library that was just edited in the form rekordbox gives it.
/// `before` is what the stick has now, and `date` is today as `YYYY-MM-DD`.
pub(crate) fn tidy(
    mut bytes: Vec<u8>,
    before: Option<&[u8]>,
    date: &str,
) -> Result<Vec<u8>, Error> {
    bytes.resize(bytes.len().next_multiple_of(PAGE), 0);
    let mut tables = tables(&bytes)?;
    // Every change to the file has a number, and a page has that of its last.
    let turn = u32_at(&bytes, 20).max(1);
    set32(&mut bytes, 20, turn + 1);

    let tracks = tables
        .iter()
        .filter(|table| table.kind == TRACKS)
        .flat_map(|table| &table.chain[1..])
        .map(|index| page(&bytes, *index).map_or(0, |page| rows(page).len()))
        .sum::<usize>() as u32;
    for table in &mut tables {
        if table.chain.len() > 1 {
            continue;
        }
        let rows: Vec<Vec<u8>> = match table.kind {
            MENUS => MENU_ROWS
                .iter()
                .map(|row| row.iter().flat_map(|value| value.to_le_bytes()).collect())
                .collect(),
            HISTORY => vec![event(tracks, date)],
            _ => continue,
        };
        let index = u32_at(&bytes, 12);
        set32(&mut bytes, 12, index + 1);
        bytes.resize(bytes.len().max((index as usize + 1) * PAGE), 0);
        page_mut(&mut bytes, index).copy_from_slice(&fresh(index, table.kind, &rows));
        table.chain.push(index);
    }
    grow_into_spares(&mut bytes, &mut tables);

    for table in &mut tables {
        let kind = table.kind;
        let mut gone = Vec::new();
        for &index in &table.chain[1..] {
            let old = before.and_then(|before| page(before, index));
            let page = page_mut(&mut bytes, index);
            if kind == HISTORY {
                log(page, tracks, date);
            }
            let same = old.is_some_and(|old| old[24..] == page[24..]);
            if same && u32_at(page, 16) != 0 && !misnumbered(page, kind) {
                continue;
            }
            let mut first = old.map_or(0, slots);
            if kind == ENTRIES && rows(page).len() < slots(page) {
                let kept: Vec<_> =
                    rows(page).into_iter().map(|at| page[at..at + 12].to_vec()).collect();
                page.copy_from_slice(&fresh(index, kind, &kept));
                gone.push(index);
                first = 0;
            }
            let count = slots(page);
            set32(page, 16, turn);
            if first >= count {
                if !misnumbered(page, kind) && u16_at(page, 32) != 0 {
                    // A row changed in its place, and none came or went.
                    continue;
                }
                first = 0;
            }
            for slot in 0..count {
                if let Some(at) = row(page, slot).filter(|_| numbered(kind)) {
                    set16(page, at + 2, slot as u16 * 32);
                }
            }
            // Which rows the last change was about: how many, from which on.
            for index in 0..count.div_ceil(GROUP) {
                let bits = (first..count)
                    .filter(|slot| slot / GROUP == index)
                    .fold(0, |bits, slot| bits | 1 << (slot % GROUP));
                set16(page, group(index) + 2, bits);
            }
            set16(page, 32, (count - first) as u16);
            set16(page, 34, first as u16);
        }
        // The index page lists the pages with deleted rows. These have none now.
        let list = page_mut(&mut bytes, table.chain[0]);
        let most = usize::from(u16_at(list, 38)).min((PAGE - 60) / 4);
        for slot in 0..most {
            let entry = u32_at(list, 60 + 4 * slot);
            if entry != EMPTY_SLOT && gone.contains(&(entry >> 3)) {
                set32(list, 60 + 4 * slot, EMPTY_SLOT);
                let left = u16_at(list, 56).saturating_sub(1);
                set16(list, 56, left);
                let free = u16_at(list, 58).min(slot as u16);
                set16(list, 58, free);
            }
        }
        let empty: Vec<u32> = table.chain[1..]
            .iter()
            .copied()
            .filter(|index| slots(page_mut(&mut bytes, *index)) == 0)
            .collect();
        for index in &empty {
            page_mut(&mut bytes, *index).fill(0);
        }
        table.chain.retain(|index| !empty.contains(index));
    }
    link(&mut bytes, &mut tables);
    while bytes.len() > PAGE && bytes[bytes.len() - PAGE..].iter().all(|byte| *byte == 0) {
        bytes.truncate(bytes.len() - PAGE);
    }
    check(&bytes)?;
    Ok(bytes)
}

/// Note how many tracks there are now, in the last event.
fn log(page: &mut [u8], tracks: u32, date: &str) {
    let Some(at) = rows(page).last().copied() else {
        return;
    };
    let length = date.len();
    if u32_at(page, at + 4) == tracks || page[at + 12] != (length as u8 + 1) << 1 | 1 {
        return;
    }
    set32(page, at + 4, tracks);
    page[at + 13..at + 13 + length].copy_from_slice(date.as_bytes());
}

/// Move rows that went to a page past the spare one of their table, so that
/// the spare page is the first to be used and the last page is spare.
fn grow_into_spares(bytes: &mut [u8], tables: &mut [Table]) {
    let taken: HashSet<u32> = tables.iter().flat_map(|table| table.chain.clone()).collect();
    for table in tables {
        let spare = table.spare;
        let blank = page(bytes, spare).is_none_or(|page| slots(page) == 0);
        let Some(from) = table.chain[1..].iter().position(|index| *index > spare) else {
            continue;
        };
        // `link` gives a table without a usable spare page a new one.
        if spare == 0 || !blank || taken.contains(&spare) {
            continue;
        }
        let old = table.chain.split_off(from + 1);
        let mut places = old.clone();
        places.push(spare);
        places.sort_unstable();
        table.spare = places.pop().unwrap_or(spare);
        let pages: Vec<Vec<u8>> =
            old.iter().map(|index| page_mut(bytes, *index).to_vec()).collect();
        for (&index, mut page) in places.iter().zip(pages) {
            set32(&mut page, 4, index);
            page_mut(bytes, index).copy_from_slice(&page);
        }
        if page(bytes, table.spare).is_some() {
            page_mut(bytes, table.spare).fill(0);
        }
        let list = page_mut(bytes, table.chain[0]);
        for slot in 0..usize::from(u16_at(list, 38)).min((PAGE - 60) / 4) {
            let entry = u32_at(list, 60 + 4 * slot);
            if let Some(moved) = old.iter().position(|index| *index == entry >> 3) {
                set32(list, 60 + 4 * slot, places[moved] << 3 | entry & 7);
            }
        }
        table.chain.extend(places);
    }
}

/// Point every page at the next one, and the last of a table at its spare.
fn link(bytes: &mut [u8], tables: &mut [Table]) {
    let mut taken: HashSet<u32> = tables.iter().flat_map(|table| table.chain.clone()).collect();
    let mut unused = u32_at(bytes, 12).max((bytes.len() / PAGE) as u32);
    for table in tables.iter_mut() {
        // A page without rows is as good as an empty one.
        let blank = page(bytes, table.spare).is_none_or(|page| slots(page) == 0);
        if table.spare == 0 || table.spare >= NONE || !blank || !taken.insert(table.spare) {
            table.spare = 0;
        } else {
            unused = unused.max(table.spare + 1);
        }
    }
    for (place, table) in tables.iter_mut().enumerate() {
        if table.spare == 0 {
            table.spare = unused;
            unused += 1;
        } else if page(bytes, table.spare).is_some() {
            page_mut(bytes, table.spare).fill(0);
        }
        for (step, &index) in table.chain.iter().enumerate() {
            let next = table.chain.get(step + 1).copied();
            let page = page_mut(bytes, index);
            set32(page, 12, next.unwrap_or(table.spare));
            if step == 0 {
                set32(page, 44, next.unwrap_or(NONE));
                let turn = u32_at(page, 16).max(1);
                set32(page, 16, turn);
            }
        }
        let at = 28 + 16 * place;
        set32(bytes, at + 4, table.spare);
        set32(bytes, at + 12, table.chain[table.chain.len() - 1]);
    }
    set32(bytes, 12, unused);
}

/// Whether the library has what every library of rekordbox has.
pub(crate) fn check(bytes: &[u8]) -> Result<(), Error> {
    let tables = tables(bytes)?;
    let wrong = |what: &str, index: u32| Err(failed(format!("page {index} of the library {what}")));
    let turn = u32_at(bytes, 20);
    let mut taken: HashSet<u32> = tables.iter().flat_map(|table| table.chain.clone()).collect();
    for table in &tables {
        let last = table.chain[table.chain.len() - 1];
        if page(bytes, last).map(|page| u32_at(page, 12)) != Some(table.spare) {
            return wrong("does not point at the spare page", last);
        }
        let blank = page(bytes, table.spare).is_none_or(|page| page.iter().all(|byte| *byte == 0));
        if !blank || !taken.insert(table.spare) || table.spare >= u32_at(bytes, 12) {
            return wrong("is not free", table.spare);
        }
        if table.chain.iter().any(|index| *index > table.spare) {
            return wrong("is kept free before the pages in use", table.spare);
        }
        for (step, &index) in table.chain.iter().enumerate() {
            let Some(page) = page(bytes, index) else {
                return wrong("is not there", index);
            };
            if u32_at(page, 4) != index || u32_at(page, 8) != table.kind {
                return wrong("belongs somewhere else", index);
            }
            // rekordbox itself is sometimes ahead of its count, by little.
            if u32_at(page, 16) == 0 || u32_at(page, 16) > turn.saturating_add(1_000) {
                return wrong("has no number", index);
            }
            if step == 0 {
                continue;
            }
            let count = slots(page);
            let there = rows(page).len();
            let table_size = 4 * count.div_ceil(GROUP) + 2 * count;
            let filled = usize::from(u16_at(page, 28)) + usize::from(u16_at(page, 30));
            if count == 0
                || there != (u32_at(page, 24) >> 13 & 0x7ff) as usize
                || filled + table_size + HEAP != PAGE
                || misnumbered(page, table.kind)
            {
                return wrong("does not count its rows right", index);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A library of one table, the way `rekordcrate` leaves it: the new page
    /// has no number, and nothing follows it.
    fn loose(kind: u32, rows: &[Vec<u8>]) -> Vec<u8> {
        let mut bytes = vec![0; PAGE];
        for (at, value) in [(4, PAGE as u32), (8, 1), (12, 3), (16, 5), (20, 7)] {
            set32(&mut bytes, at, value);
        }
        for (at, value) in [(28, kind), (32, 2), (36, 1), (40, 2)] {
            set32(&mut bytes, at, value);
        }
        let mut index = fresh(1, kind, &[]);
        set32(&mut index, 12, 2);
        bytes.extend(index);
        let mut data = fresh(2, kind, rows);
        set32(&mut data, 12, NONE);
        bytes.extend(data);
        bytes
    }

    fn artists(count: usize) -> Vec<Vec<u8>> {
        (0..count).map(|_| vec![0x60, 0, 0, 0, 1, 0, 0, 0]).collect()
    }

    #[test]
    fn the_last_page_points_at_a_spare_one() {
        let bytes = loose(ARTISTS, &artists(20));
        assert!(check(&bytes).is_err());
        let tidied = tidy(bytes, None, "2026-12-26").unwrap();
        check(&tidied).unwrap();
        // The spare page lies past the end of the file.
        assert_eq!(tidied.len(), 3 * PAGE);
        assert_eq!((u32_at(&tidied, 12), u32_at(&tidied, 32)), (4, 3));
        let data = page(&tidied, 2).unwrap();
        assert_eq!((u32_at(data, 12), u32_at(data, 16)), (3, 7));
        assert_eq!((u16_at(data, 32), u16_at(data, 34)), (20, 0));
        assert_eq!(u16_at(data, row(data, 19).unwrap() + 2), 19 * 32);
    }

    #[test]
    fn new_rows_go_to_the_spare_page_first() {
        // Page 3 is spare, and the rows went to 4 and 5 instead.
        let mut bytes = loose(ARTISTS, &artists(3));
        for (at, value) in [(12, 6), (32, 3), (40, 5)] {
            set32(&mut bytes, at, value);
        }
        set32(page_mut(&mut bytes, 2), 12, 4);
        bytes.extend([0; PAGE]);
        for (index, count) in [(4, 4), (5, 5)] {
            let mut data = fresh(index, ARTISTS, &artists(count));
            set32(&mut data, 12, index + 1);
            bytes.extend(data);
        }
        let mut told = bytes.clone();
        for (index, next) in [(2, 4), (4, 5), (5, 3)] {
            let page = page_mut(&mut told, index);
            set32(page, 12, next);
            set32(page, 16, 7);
            for slot in 0..slots(page) {
                let at = row(page, slot).unwrap();
                set16(page, at + 2, slot as u16 * 32);
            }
        }
        set32(page_mut(&mut told, 1), 16, 1);
        assert!(check(&told).unwrap_err().to_string().contains("before the pages in use"));

        for bytes in [bytes, told] {
            let tidied = tidy(bytes, None, "2026-12-27").unwrap();
            let table = &tables(&tidied).unwrap()[0];
            assert_eq!((&table.chain[..], table.spare), (&[1, 2, 3, 4][..], 5));
            let counts = table.chain[1..].iter().map(|index| slots(page(&tidied, *index).unwrap()));
            assert_eq!(counts.collect::<Vec<_>>(), [3, 4, 5]);
        }
    }

    #[test]
    fn a_library_without_tags_has_its_nine_tables() {
        let bytes = no_tags().unwrap();
        let tables = tables(&bytes).unwrap();
        assert_eq!(tables.iter().map(|table| table.kind).collect::<Vec<_>>(), Vec::from_iter(0..9));
        assert_eq!((bytes.len(), tables[7].chain.len()), (18 * PAGE, 2));
    }

    #[test]
    fn only_the_new_rows_are_marked_and_the_rest_is_left_alone() {
        let old = tidy(loose(ARTISTS, &artists(17)), None, "2026-12-26").unwrap();
        let again = tidy(old.clone(), Some(&old), "2026-12-26").unwrap();
        assert_eq!(old[PAGE..], again[PAGE..]);

        let new = tidy(loose(ARTISTS, &artists(19)), Some(&old), "2026-12-26").unwrap();
        let data = page(&new, 2).unwrap();
        assert_eq!((u16_at(data, 32), u16_at(data, 34)), (2, 17));
        assert_eq!((u16_at(data, group(0) + 2), u16_at(data, group(1) + 2)), (0, 0b110));
    }

    #[test]
    fn deleted_entries_leave_no_gap() {
        let entries: Vec<Vec<u8>> = (0..18u8).map(|value| vec![value; 12]).collect();
        let mut bytes = loose(ENTRIES, &entries);
        let data = page_mut(&mut bytes, 2);
        set16(data, group(0), 0xfffe);
        set32(data, 24, 18 | 17 << 13 | 0x34 << 24);
        let tidied = tidy(bytes, None, "2026-12-26").unwrap();
        let data = page(&tidied, 2).unwrap();
        assert_eq!((slots(data), data[27]), (17, 0x24));
        assert_eq!(data[row(data, 0).unwrap()], 1);
    }

    #[test]
    fn the_last_event_follows_the_number_of_tracks() {
        let old = tidy(loose(HISTORY, &[event(38, "2026-12-25")]), None, "2026-12-26").unwrap();
        let data = page(&old, 2).unwrap();
        let at = row(data, 0).unwrap();
        assert_eq!(u32_at(data, at + 4), 0, "this one has no table of tracks");
        assert_eq!(&data[at + 13..at + 23], b"2026-12-26");
    }
}
