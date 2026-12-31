//! Background music from a playlist, before the party starts.
//!
//! The two decks take turns. While one plays, the next track waits on the
//! other, and the engine starts it on the sample where the first one ends.
//! This thread picks the tracks and loads them ahead, so it never has to be
//! on time. A deck that is not on the main output is passed over, and a deck
//! the DJ loads is theirs from then on.
//!
//! The playlist is read again whenever the catalogue changes, so an edit
//! counts for the next track. Where autoplay is in the list is an entry, not a
//! number: a track that is moved is followed, and when the entry is gone the
//! list goes on with what stands in its place. That is also what a smart
//! playlist of unplayed tracks needs, because a track leaves it as it plays.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use dj_library::{Library, Query};
use dj_protocol::{AutoplayAsk, Command};
use serde::{Deserialize, Serialize};

use crate::booth::Go;
use crate::desk::LoadedFrom;
use crate::load::{Autoplay as How, Landed, Loader};
use crate::pane::{catalogue_revision, seconds};
use crate::screen::Reply;
use crate::snapshot::DeckShot;

/// How often the decks are looked at.
const LOOK: Duration = Duration::from_millis(20);

/// A skipped track fades out over this many seconds.
const FADE: f64 = 0.5;

/// Previous goes to the track before this one in the first seconds, and to
/// the start of this one later.
const FIRST: f64 = 3.0;

/// Next and Previous only move through the list until nobody has pressed them
/// for this long. A press is faster than a load, and each load would be for a
/// track that is already passed.
const SETTLE: Duration = Duration::from_secs(1);

/// This close to the end, the track that waits stays, whatever the list says.
/// Replacing it could cut it as it starts.
const SETTLED: f64 = 3.0;

/// The analyser changes the catalogue at every track. The list is not read
/// more often than this.
const READ: Duration = Duration::from_millis(500);

/// A deck that did not take a track, for example without a sound card.
const AGAIN: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct StartRequest {
    playlist_id: i64,
    /// The row to start at. Without one it is the top.
    entry_id: Option<i64>,
    track_id: Option<i64>,
}

#[derive(Debug, Clone, PartialEq)]
struct Row {
    /// A smart playlist has no entries, only tracks.
    entry: Option<i64>,
    track: i64,
    title: String,
    artist: String,
    /// 0 when the catalogue does not know it.
    seconds: f64,
    measured: bool,
}

/// A row, and where it stood when it was last seen.
#[derive(Debug, Clone, PartialEq)]
struct Place {
    row: Row,
    index: usize,
}

fn find(rows: &[Row], row: &Row) -> Option<usize> {
    match row.entry {
        Some(entry) => rows.iter().position(|other| other.entry == Some(entry)),
        None => rows.iter().position(|other| other.track == row.track),
    }
}

/// The row to play after `at`, without the tracks that cannot be played.
fn follow(rows: &[Row], at: &Place, repeat: bool, broken: &HashSet<i64>) -> Option<Place> {
    let first = match find(rows, &at.row) {
        Some(index) => index + 1,
        // What came after it has moved up.
        None => at.index.min(rows.len()),
    };
    let top = if repeat { 0..first } else { 0..0 };
    (first..rows.len())
        .chain(top)
        .find(|index| !broken.contains(&rows[*index].track))
        .map(|index| Place { row: rows[index].clone(), index })
}

fn before(rows: &[Row], at: &Place, broken: &HashSet<i64>) -> Option<Place> {
    let here = find(rows, &at.row).unwrap_or(at.index).min(rows.len());
    (0..here)
        .rev()
        .find(|index| !broken.contains(&rows[*index].track))
        .map(|index| Place { row: rows[index].clone(), index })
}

/// The seconds of the list before `at`, and after it.
fn around(rows: &[Row], at: &Place, broken: &HashSet<i64>) -> (f64, f64) {
    let (here, next) = match find(rows, &at.row) {
        Some(index) => (index, index + 1),
        None => (at.index.min(rows.len()), at.index.min(rows.len())),
    };
    let sum = |rows: &[Row]| {
        let played = rows.iter().filter(|row| !broken.contains(&row.track));
        played.map(|row| row.seconds).sum::<f64>()
    };
    (sum(&rows[..here]), sum(&rows[next..]))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "why", rename_all = "camelCase")]
enum Over {
    /// The last track ended.
    Finished,
    /// Stop was on.
    Stopped,
    /// The DJ plays this deck now.
    Taken { deck: usize },
    /// Not one of the tracks that are left can be played.
    Nothing,
}

/// The track that is loaded ahead.
#[derive(Debug, Clone)]
struct Waiting {
    place: Place,
    landed: Landed,
    /// It was played while it waited, to listen to it.
    moved: bool,
}

/// Where Next and Previous have moved to, before anything is loaded.
#[derive(Debug, Clone)]
struct Pick {
    place: Place,
    /// The last press, or when the fade to it was sent.
    since: Instant,
    /// The deck that waits has it, and starts with the fade.
    sent: bool,
}

struct Run {
    playlist: i64,
    name: String,
    rows: Vec<Row>,
    /// The catalogue `rows` came from, and when.
    read: (u64, Instant),
    at: Place,
    /// The seconds that were played and are no longer in the list.
    left_list: f64,
    /// Goes before `at` for the bar, and for the next press.
    pick: Option<Pick>,
    deck: usize,
    landed: Landed,
    waiting: Option<Waiting>,
    /// The engine starts the waiting deck at the end of this one.
    queued: bool,
    /// The loads on each deck that autoplay knows of. Another number is the DJ.
    known: [u64; 2],
    /// The other deck is the DJ's.
    theirs: bool,
    /// Decks that go back to the recorded speed at their first track.
    recorded: [bool; 2],
    repeat: bool,
    stopping: bool,
    /// Tracks that could not be played since the last one that could.
    broken: HashSet<i64>,
    ended: Option<Instant>,
    again: Option<Instant>,
    over: Option<Over>,
}

impl Run {
    fn next(&self) -> Option<Place> {
        if self.stopping {
            return None;
        }
        follow(&self.rows, self.shown(), self.repeat, &self.broken)
    }

    /// The track the bar is at: the one that plays, or the one picked.
    fn shown(&self) -> &Place {
        self.pick.as_ref().map_or(&self.at, |pick| &pick.place)
    }

    fn is_at(&self, place: &Place) -> bool {
        match (place.row.entry, self.at.row.entry) {
            (Some(entry), Some(here)) => entry == here,
            _ => place.row.track == self.at.row.track,
        }
    }

    fn pick(&mut self, place: Place) {
        self.pick = Some(Pick { place, since: Instant::now(), sent: false });
    }

    fn begin(&mut self, deck: usize, place: Place, landed: Landed) {
        if place.index < self.at.index {
            self.left_list = 0.0;
        } else if find(&self.rows, &self.at.row).is_none() {
            self.left_list += self.at.row.seconds;
        }
        // A press after the fade was sent counts from here.
        self.pick = self.pick.take().filter(|pick| !pick.sent);
        self.deck = deck;
        self.at = place;
        self.landed = landed;
        self.waiting = None;
        self.queued = false;
        self.ended = None;
        self.again = None;
        self.broken.clear();
    }
}

/// What the bar shows.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct View {
    playlist_id: i64,
    name: String,
    /// Absent once the track is no longer in the list.
    index: Option<usize>,
    total: usize,
    /// The seconds of the playlist before this track, of this track, and after it.
    before: f64,
    length: f64,
    after: f64,
    deck: usize,
    track_id: i64,
    title: String,
    artist: String,
    next: Option<NextView>,
    /// The other deck is the DJ's.
    theirs: bool,
    repeat: bool,
    stopping: bool,
    over: Option<Over>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct NextView {
    title: String,
    artist: String,
    /// Where it plays when the faders stay as they are.
    deck: usize,
    /// The other deck is not on the main output.
    fader_down: bool,
}

pub(crate) struct Autoplay {
    loader: Loader,
    /// Another connection than the loader's, so reading a long list does not
    /// make a LOAD wait.
    reader: Arc<Mutex<Library>>,
    run: Mutex<Option<Run>>,
    /// Apart from `run`, which is held while a track loads. The feed goes on.
    view: Mutex<Option<View>>,
}

fn held<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The file is the problem, so another track can still play.
fn is_broken(reply: &Reply) -> bool {
    matches!(reply.status, 400 | 404)
}

impl Autoplay {
    pub(crate) fn new(loader: Loader, reader: Arc<Mutex<Library>>) -> Self {
        Self {
            loader,
            reader,
            run: Mutex::new(None),
            view: Mutex::new(None),
        }
    }

    pub(crate) fn watch(&self, stop: &AtomicBool) {
        while !stop.load(Ordering::Acquire) {
            self.tick();
            thread::sleep(LOOK);
        }
    }

    pub(crate) fn view(&self) -> Option<View> {
        held(&self.view).clone()
    }

    /// Start a playlist, or change to another one while autoplay is on. A
    /// deck the DJ plays refuses both.
    pub(crate) fn start(&self, asked: StartRequest) -> Result<(), Reply> {
        let mut slot = held(&self.run);
        let stage = &self.loader.stage;
        let old = slot
            .as_ref()
            .filter(|run| run.over.is_none() && self.installs(run.deck) == run.known[run.deck]);
        let ours = |deck: usize| old.is_some_and(|run| deck == run.deck || !run.theirs);
        if (0..2).any(|deck| stage.playing(deck as u8) && !ours(deck)) {
            return Err(Reply::text(423, "Locked", "Stop the decks first"));
        }
        let read = (catalogue_revision(), Instant::now());
        let (name, rows) = self.list(asked.playlist_id)?;
        let index = asked
            .entry_id
            .and_then(|entry| rows.iter().position(|row| row.entry == Some(entry)))
            .or_else(|| rows.iter().position(|row| Some(row.track) == asked.track_id))
            .unwrap_or(0);
        let Some(row) = rows.get(index).cloned() else {
            return Err(Reply::text(422, "Unprocessable Content", "The playlist is empty"));
        };
        let at = Place { row, index };
        let nowhere = Landed { revision: 0, installs: 0, start: 0.0, measured: false };
        let mut run = Run {
            playlist: asked.playlist_id,
            name,
            rows,
            read,
            at: at.clone(),
            left_list: 0.0,
            pick: None,
            deck: if stage.heard(0) || !stage.heard(1) { 0 } else { 1 },
            landed: nowhere,
            waiting: None,
            queued: false,
            known: [0, 1].map(|deck| self.installs(deck)),
            theirs: false,
            recorded: [true; 2],
            repeat: true,
            stopping: false,
            broken: HashSet::new(),
            ended: None,
            again: None,
            over: None,
        };
        if let Some(old) = old {
            run.deck = old.deck;
            run.known = old.known;
            run.theirs = old.theirs;
            run.recorded = old.recorded;
            run.repeat = old.repeat;
            self.change(&mut run, at)?;
        } else {
            let deck = run.deck;
            self.play_on(&mut run, deck, at)?;
        }
        *held(&self.view) = Some(self.show(&run));
        *slot = Some(run);
        Ok(())
    }

    fn tick(&self) {
        let asks = self.loader.desk.take_asks();
        let mut slot = held(&self.run);
        let Some(run) = slot.as_mut() else {
            return;
        };
        if run.over.is_some() {
            if asks.contains(&AutoplayAsk::Close) {
                *slot = None;
                *held(&self.view) = None;
            }
            return;
        }
        for ask in asks {
            self.obey(run, ask);
        }
        if run.over.is_none() {
            self.step(run);
        }
        *held(&self.view) = Some(self.show(run));
    }

    fn obey(&self, run: &mut Run, ask: AutoplayAsk) {
        match ask {
            AutoplayAsk::Play { on } => {
                if let Some(pick) = run.pick.take_if(|pick| !pick.sent) {
                    if on && !run.is_at(&pick.place) {
                        return self.go_to(run, pick.place);
                    }
                }
                self.send(run.deck, if on { Command::Play } else { Command::Pause });
            }
            AutoplayAsk::Next => {
                let Some(next) = run.next() else {
                    return;
                };
                if run.pick.is_none() && next.index == run.at.index {
                    // Nothing else can be played.
                    return self.send(run.deck, Command::SeekFrames(run.landed.start));
                }
                run.pick(next);
            }
            AutoplayAsk::Previous => {
                let into = self.deck(run.deck).map_or(0.0, |deck| {
                    let rate = deck.sample_rate.map_or(f64::INFINITY, f64::from);
                    (deck.position - run.landed.start) / rate
                });
                match before(&run.rows, run.shown(), &run.broken) {
                    Some(place) if run.pick.is_some() || into < FIRST => run.pick(place),
                    // The top of the list.
                    None if run.pick.is_some() => run.pick(run.shown().clone()),
                    _ => {
                        self.send(run.deck, Command::SeekFrames(run.landed.start));
                        // The next press goes back from here, also when it
                        // comes before the deck has moved.
                        run.pick(run.at.clone());
                    }
                }
            }
            AutoplayAsk::Repeat { on } => run.repeat = on,
            AutoplayAsk::Stop { on } => run.stopping = on,
            AutoplayAsk::Close => {}
        }
    }

    fn step(&self, run: &mut Run) {
        let other = 1 - run.deck;
        let (Some(deck), Some(across)) = (self.deck(run.deck), self.deck(other)) else {
            return;
        };
        if deck.installs != run.known[run.deck] {
            return self.end(run, Over::Taken { deck: run.deck });
        }
        if across.installs != run.known[other] {
            run.known[other] = across.installs;
            run.theirs = true;
            run.waiting = None;
            run.queued = false;
        }
        let heard = self.loader.stage.heard(other);
        // A hold on CUE is a listen, not a start.
        let plays = across.playing && !across.at_main_cue;
        if plays && (heard || run.queued) {
            if let Some(Waiting { place, landed, .. }) = run.waiting.take() {
                // At its turn, or the DJ was ahead of it.
                run.begin(other, place, landed);
                return;
            }
        }
        if let Some(waiting) = run.waiting.as_mut() {
            waiting.moved |= plays;
        }

        self.read_again(run);
        if let Some(pick) = run.pick.clone() {
            // Until then nothing is loaded.
            if pick.since.elapsed() >= SETTLE {
                self.settle(run, pick);
            }
            return;
        }
        let next = run.next();
        if let Some(next) = &next {
            if self.load_ahead(run, next, &deck, &across, heard) {
                return;
            }
        }

        let ready = match (&next, run.waiting.as_mut()) {
            (Some(next), Some(waiting)) if waiting.place.row.track == next.row.track => {
                // The same track can stand in another place now.
                waiting.place = next.clone();
                true
            }
            _ => false,
        };
        let queue = ready && heard && !plays;
        if queue != run.queued {
            if let Some(waiting) = run.waiting.as_mut().filter(|waiting| queue && waiting.moved) {
                waiting.moved = false;
                self.send(other, Command::SeekFrames(waiting.landed.start));
            }
            self.send(other, if queue { Command::QueueAtEnd } else { Command::ClearQueue });
            run.queued = queue;
        }

        if !deck.at_end() {
            run.ended = None;
            return;
        }
        if plays && heard {
            return self.end(run, Over::Taken { deck: other });
        }
        let Some(next) = next else {
            let more = follow(&run.rows, &run.at, run.repeat, &HashSet::new()).is_some();
            let over = match more {
                _ if run.stopping => Over::Stopped,
                true => Over::Nothing,
                false => Over::Finished,
            };
            return self.end(run, over);
        };
        // The engine starts the other deck. This is for when it did not.
        let ended = *run.ended.get_or_insert_with(Instant::now);
        if run.queued && ended.elapsed() < AGAIN {
            return;
        }
        if run.again.is_some_and(|again| Instant::now() < again) || self.loader.hand_on(run.deck) {
            return;
        }
        let deck = run.deck;
        if let Err(reply) = self.play_on(run, deck, next) {
            self.failed(run, &reply);
        }
    }

    /// Put `next` on the other deck, when that is free and does not have it.
    /// True when something was loaded or tried, so the decks have to be looked
    /// at again.
    fn load_ahead(
        &self,
        run: &mut Run,
        next: &Place,
        deck: &DeckShot,
        across: &DeckShot,
        heard: bool,
    ) -> bool {
        let other = 1 - run.deck;
        // A track that fades out still plays.
        let free = !run.theirs && !across.playing && !self.loader.hand_on(other);
        if !free || run.again.is_some_and(|again| Instant::now() < again) {
            return false;
        }
        if let Some(waiting) = &run.waiting {
            // It came before the analyser, and its gain was a guess.
            let better = next.row.measured && !waiting.landed.measured;
            if waiting.place.row.track == next.row.track && !better {
                return false;
            }
            let rate = deck.speed;
            if rate > 0.0 && deck.duration > 0.0 && (deck.duration - deck.position) / rate < SETTLED {
                return false;
            }
        }
        // The engine forgets the queue when the deck takes the track.
        run.waiting = None;
        run.queued = false;
        let go = if heard { Go::AtEnd } else { Go::Wait };
        match self.put(run, other, next, go) {
            Ok(landed) => {
                run.waiting = Some(Waiting { place: next.clone(), landed, moved: false });
                run.queued = go == Go::AtEnd;
            }
            Err(reply) if is_broken(&reply) => {
                run.broken.insert(next.row.track);
            }
            Err(_) => self.back_off(run, other),
        }
        true
    }

    /// Go to the track that was picked.
    fn settle(&self, run: &mut Run, pick: Pick) {
        run.pick = None;
        if run.is_at(&pick.place) {
            // Back where it was, or the music got there by itself.
            return;
        }
        let ready = run
            .waiting
            .as_mut()
            .filter(|waiting| waiting.place.row.track == pick.place.row.track);
        match ready {
            Some(waiting) if run.queued && !pick.sent => {
                waiting.place = pick.place.clone();
                run.pick = Some(Pick { since: Instant::now(), sent: true, ..pick });
                self.send(run.deck, Command::FadeOut(FADE));
            }
            _ => self.go_to(run, pick.place),
        }
    }

    fn go_to(&self, run: &mut Run, place: Place) {
        if let Err(reply) = self.change(run, place) {
            self.failed(run, &reply);
        }
    }

    /// Play `place` now, on the other deck when that can be heard, while this
    /// one fades out.
    fn change(&self, run: &mut Run, place: Place) -> Result<(), Reply> {
        let (deck, other) = (run.deck, 1 - run.deck);
        self.send(other, Command::ClearQueue);
        run.queued = false;
        run.waiting = None;
        // It can still be fading out itself, from a change just before.
        let there = !run.theirs
            && !self.loader.hand_on(other)
            && self.installs(other) == run.known[other]
            && self.loader.stage.heard(other)
            && self.quiet(other);
        self.send(deck, Command::FadeOut(FADE));
        if there {
            match self.play_on(run, other, place.clone()) {
                // The DJ was first.
                Err(reply) if reply.status == 409 => {}
                done => return done,
            }
        }
        self.quiet(deck);
        self.play_on(run, deck, place)
    }

    /// Start `place` on `deck`, or the first one after it that can be played.
    fn play_on(&self, run: &mut Run, deck: usize, mut place: Place) -> Result<(), Reply> {
        loop {
            match self.put(run, deck, &place, Go::Now) {
                Ok(landed) => {
                    run.begin(deck, place, landed);
                    return Ok(());
                }
                Err(reply) if is_broken(&reply) => {
                    run.broken.insert(place.row.track);
                    place = follow(&run.rows, &place, run.repeat, &run.broken).ok_or_else(|| {
                        Reply::text(404, "Not Found", "No track of this playlist can be played")
                    })?;
                }
                Err(reply) => return Err(reply),
            }
        }
    }

    fn put(&self, run: &mut Run, deck: usize, place: &Place, go: Go) -> Result<Landed, Reply> {
        let from = LoadedFrom {
            playlist_id: run.playlist,
            entry_id: place.row.entry,
        };
        let how = How {
            go,
            recorded: run.recorded[deck],
        };
        let landed = self.loader.put(deck, place.row.track, Some(from), Some(how))?;
        run.known[deck] = landed.installs;
        run.recorded[deck] = false;
        Ok(landed)
    }

    fn failed(&self, run: &mut Run, reply: &Reply) {
        if is_broken(reply) {
            self.end(run, Over::Nothing);
        } else {
            self.back_off(run, run.deck);
        }
    }

    fn back_off(&self, run: &mut Run, deck: usize) {
        run.again = Some(Instant::now() + AGAIN);
        if !self.loader.hand_on(deck) {
            // What still waits for a deck that did not take it. It would land
            // later, and look like a load by the DJ.
            let _ = self.loader.stage.accept(deck);
        }
    }

    fn end(&self, run: &mut Run, over: Over) {
        if run.queued {
            self.send(1 - run.deck, Command::ClearQueue);
        }
        run.queued = false;
        run.waiting = None;
        run.pick = None;
        run.over = Some(over);
    }

    /// Wait for a deck that fades out. False when it goes on playing.
    fn quiet(&self, deck: usize) -> bool {
        let asked = Instant::now();
        // The fade itself starts with the next buffer.
        thread::sleep(LOOK);
        while self.loader.stage.playing(deck as u8) {
            if asked.elapsed().as_secs_f64() > FADE + 0.5 {
                return false;
            }
            thread::sleep(Duration::from_millis(5));
        }
        true
    }

    fn list(&self, playlist: i64) -> Result<(String, Vec<Row>), Reply> {
        let library = self
            .reader
            .lock()
            .map_err(|_| Reply::text(500, "Internal Server Error", "catalogue lock"))?;
        let read = |err: dj_library::Error| Reply::text(404, "Not Found", &err.to_string());
        let name = library.node(playlist).map_err(read)?.name;
        let rows = library
            .entries(playlist, &Query::default())
            .map_err(read)?
            .into_iter()
            .map(|entry| Row {
                entry: entry.entry_id,
                track: entry.hit.id,
                title: entry.hit.title,
                artist: entry.hit.artist,
                seconds: seconds(entry.hit.duration_frames, entry.hit.sample_rate).unwrap_or(0.0),
                measured: entry.hit.stored.loudness,
            })
            .collect();
        Ok((name, rows))
    }

    fn read_again(&self, run: &mut Run) {
        let now = catalogue_revision();
        if run.read.0 != now && run.read.1.elapsed() >= READ {
            run.read = (now, Instant::now());
            // A playlist that was deleted has no next track.
            let (name, rows) = self
                .list(run.playlist)
                .unwrap_or_else(|_| (run.name.clone(), Vec::new()));
            run.name = name;
            run.rows = rows;
        }
        if let Some(index) = find(&run.rows, &run.at.row) {
            run.at = Place { row: run.rows[index].clone(), index };
        }
    }

    fn show(&self, run: &Run) -> View {
        let other = 1 - run.deck;
        let closed = !self.loader.stage.heard(other);
        let shown = run.shown();
        let (before, after) = around(&run.rows, shown, &run.broken);
        View {
            playlist_id: run.playlist,
            name: run.name.clone(),
            index: find(&run.rows, &shown.row),
            total: run.rows.len(),
            before: run.left_list + before,
            length: shown.row.seconds,
            after,
            deck: run.deck,
            track_id: shown.row.track,
            title: shown.row.title.clone(),
            artist: shown.row.artist.clone(),
            next: run.next().map(|next| NextView {
                title: next.row.title,
                artist: next.row.artist,
                // A pick takes the other deck, so what follows it comes back here.
                deck: if run.theirs || closed || run.pick.is_some() { run.deck } else { other },
                fader_down: closed && !run.theirs,
            }),
            theirs: run.theirs,
            repeat: run.repeat,
            stopping: run.stopping,
            over: run.over,
        }
    }

    fn deck(&self, deck: usize) -> Option<DeckShot> {
        self.loader.stage.look(|shot| shot.deck(deck).copied())
    }

    fn installs(&self, deck: usize) -> u64 {
        self.loader.stage.installs(deck)
    }

    fn send(&self, deck: usize, command: Command) {
        self.loader.desk.send(deck as u8, command);
    }
}

#[cfg(test)]
mod tests {
    use dj_engine::{Engine, SyncMode};
    use dj_library::{NodeKind, TrackDraft};
    use rtrb::RingBuffer;

    use super::*;
    use crate::analysis::Batch;
    use crate::booth::{service, Stage};
    use crate::desk::Desk;
    use crate::output::Directed;

    fn row(entry: Option<i64>, track: i64) -> Row {
        Row { entry, track, title: String::new(), artist: String::new(), seconds: track as f64, measured: true }
    }

    fn rows(entries: &[(i64, i64)]) -> Vec<Row> {
        entries.iter().map(|(entry, track)| row(Some(*entry), *track)).collect()
    }

    fn at(rows: &[Row], index: usize) -> Place {
        Place { row: rows[index].clone(), index }
    }

    fn entry(place: Option<Place>) -> Option<i64> {
        place.and_then(|place| place.row.entry)
    }

    #[test]
    fn the_list_goes_on_from_the_entry_and_not_from_its_number() {
        let none = HashSet::new();
        let list = rows(&[(1, 10), (2, 20), (3, 10), (4, 40)]);
        // The same track is in the list twice.
        let here = at(&list, 2);
        assert_eq!(entry(follow(&list, &here, false, &none)), Some(4));
        let moved = rows(&[(3, 10), (1, 10), (2, 20), (4, 40)]);
        assert_eq!(entry(follow(&moved, &here, false, &none)), Some(1));
        let gone = rows(&[(1, 10), (2, 20), (4, 40)]);
        assert_eq!(entry(follow(&gone, &here, false, &none)), Some(4), "what moved up into its place");
        assert_eq!(entry(before(&gone, &here, &none)), Some(2));
        assert_eq!(entry(before(&list, &at(&list, 0), &none)), None);
    }

    #[test]
    fn the_end_of_the_list_is_the_end_unless_it_repeats() {
        let none = HashSet::new();
        let list = rows(&[(1, 10), (2, 20)]);
        let last = at(&list, 1);
        assert_eq!(follow(&list, &last, false, &none), None);
        assert_eq!(entry(follow(&list, &last, true, &none)), Some(1));
        let one = rows(&[(1, 10)]);
        assert_eq!(entry(follow(&one, &at(&one, 0), true, &none)), Some(1), "one track, over and over");
        assert_eq!(follow(&[], &last, true, &none), None, "the list was emptied");
    }

    #[test]
    fn a_track_that_cannot_be_played_is_passed_over() {
        let list = rows(&[(1, 10), (2, 20), (3, 30)]);
        let broken = HashSet::from([20]);
        assert_eq!(entry(follow(&list, &at(&list, 0), false, &broken)), Some(3));
        assert_eq!(entry(before(&list, &at(&list, 2), &broken)), Some(1));
        let all = HashSet::from([10, 20, 30]);
        assert_eq!(follow(&list, &at(&list, 0), true, &all), None, "it does not go round for ever");
    }

    #[test]
    fn a_smart_list_that_loses_the_track_as_it_plays_goes_on() {
        let none = HashSet::new();
        let list = [row(None, 10), row(None, 20), row(None, 30)];
        let here = at(&list, 1);
        let played = [row(None, 10), row(None, 30)];
        let next = follow(&played, &here, false, &none).unwrap();
        assert_eq!((next.row.track, next.index), (30, 1));
    }

    #[test]
    fn the_time_of_the_list_is_before_and_after_the_track() {
        let none = HashSet::new();
        let list = rows(&[(1, 10), (2, 20), (3, 30), (4, 40)]);
        let here = at(&list, 1);
        assert_eq!(around(&list, &here, &none), (10.0, 70.0));
        assert_eq!(around(&list, &here, &HashSet::from([30])), (10.0, 40.0), "one is skipped");
        let gone = rows(&[(1, 10), (3, 30), (4, 40)]);
        assert_eq!(around(&gone, &here, &none), (10.0, 70.0));
        assert_eq!(around(&[], &here, &none), (0.0, 0.0));
    }

    const RATE: usize = 48_000;
    /// Silence at the start of each file.
    const LEAD: usize = 4_800;

    /// Real decks without a sound card, and a playlist of real files.
    struct Booth {
        dir: std::path::PathBuf,
        stage: Arc<Stage>,
        autoplay: Autoplay,
        library: Arc<Mutex<Library>>,
        list: i64,
        tracks: Vec<i64>,
        stop: Arc<AtomicBool>,
        pumping: Option<thread::JoinHandle<()>>,
    }

    impl Booth {
        /// `seconds` is how long each track is.
        fn open(name: &str, seconds: &[usize]) -> Self {
            let dir = std::env::temp_dir().join(format!("dj-autoplay-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let mut library = Library::open(dir.join("library.sqlite")).unwrap();
            let root = library.add_root(&dir).unwrap();
            let list = library.create_playlist("Warm-up").unwrap();
            let mut tracks = Vec::new();
            for (index, seconds) in seconds.iter().enumerate() {
                let file = format!("{index}.wav");
                // Another level in each file, or they would be one track.
                std::fs::write(dir.join(&file), tone(seconds * RATE, 1_000 + index as i16)).unwrap();
                let title = format!("Track {index}");
                let draft = TrackDraft {
                    title: &title,
                    artist: "Ada",
                    album: "",
                    duration_frames: Some((seconds * RATE) as i64),
                    sample_rate: Some(RATE as u32),
                };
                tracks.push(library.import(root, &file, draft).unwrap());
            }
            library.insert_entries(list, &tracks, None).unwrap();
            let library = Arc::new(Mutex::new(library));
            let stage = Stage::new();
            let (producer, mut consumer) = RingBuffer::<Directed>::new(64);
            let desk = Arc::new(Desk::new(
                Arc::clone(&stage),
                Arc::clone(&library),
                Arc::new(Mutex::new(producer)),
            ));
            let loader = Loader {
                library: Arc::clone(&library),
                stage: Arc::clone(&stage),
                desk,
                batch: Batch::idle(),
                auto_cue: Some(0.001),
                cue_snap: 0.0,
                loudness: -11.0,
                hands: Arc::default(),
            };
            let stop = Arc::new(AtomicBool::new(false));
            let pumping = {
                let (stage, stop) = (Arc::clone(&stage), Arc::clone(&stop));
                thread::spawn(move || {
                    let mut engine = Engine::new(RATE as u32);
                    let mut data = vec![0.0f32; 512];
                    while !stop.load(Ordering::Acquire) {
                        service(&mut engine, &stage, &mut consumer, &mut data, 2);
                        thread::sleep(Duration::from_millis(1));
                    }
                })
            };
            let booth = Self {
                dir,
                autoplay: Autoplay::new(loader, Arc::clone(&library)),
                stage,
                library,
                list,
                tracks,
                stop,
                pumping: Some(pumping),
            };
            // The first buffer.
            booth.wait("a buffer", || booth.stage.look(|shot| shot.rendered));
            booth
        }

        fn wait(&self, what: &str, ready: impl Fn() -> bool) {
            let started = Instant::now();
            while !ready() {
                let state = self.autoplay.view();
                assert!(started.elapsed() < Duration::from_secs(10), "no {what}: {state:?}");
                self.autoplay.tick();
                thread::sleep(Duration::from_millis(2));
            }
        }

        fn start(&self, track: Option<usize>) -> Result<(), Reply> {
            self.autoplay.start(StartRequest {
                playlist_id: self.list,
                entry_id: None,
                track_id: track.map(|index| self.tracks[index]),
            })
        }

        fn begin(&self, track: usize) {
            if let Err(reply) = self.start(Some(track)) {
                panic!("{}", String::from_utf8_lossy(&reply.body));
            }
        }

        fn send(&self, deck: usize, command: Command) {
            self.autoplay.send(deck, command);
        }

        fn ask(&self, ask: &str) {
            self.autoplay.loader.desk.hear(&format!(r#"{{"do":"autoplay","ask":{ask}}}"#));
            self.autoplay.tick();
        }

        fn by_hand(&self, deck: usize, track: usize) {
            let loaded = self.autoplay.loader.by_hand(deck, self.tracks[track], None);
            assert!(loaded.is_ok(), "a load by hand");
        }

        /// Just before the end of what plays on `deck`.
        fn near_end(&self, deck: usize) {
            self.wait("length", || self.shot(deck).duration > 0.0);
            self.send(deck, Command::SeekFrames(self.shot(deck).duration - 9_600.0));
        }

        fn shot(&self, deck: usize) -> DeckShot {
            self.stage.look(|shot| *shot.deck(deck).unwrap())
        }

        fn plays(&self, deck: usize, track: usize) -> bool {
            let shot = self.shot(deck);
            shot.playing && shot.track == Some(self.tracks[track])
        }

        fn holds(&self, deck: usize, track: usize) -> bool {
            let shot = self.shot(deck);
            !shot.playing && shot.track == Some(self.tracks[track])
        }

        fn queued(&self) -> bool {
            held(&self.autoplay.run).as_ref().is_some_and(|run| run.queued)
        }

        fn over(&self) -> Option<Over> {
            self.autoplay.view().and_then(|view| view.over)
        }

        fn turn(&self, deck: usize, track: usize) {
            self.wait(&format!("track {track} on deck {deck}"), || {
                self.plays(deck, track) && self.autoplay.view().is_some_and(|view| view.deck == deck)
            });
        }
    }

    impl Drop for Booth {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Release);
            let _ = self.pumping.take().unwrap().join();
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn tone(frames: usize, level: i16) -> Vec<u8> {
        let mut file = Vec::new();
        file.extend(b"RIFF");
        file.extend((36 + frames as u32 * 2).to_le_bytes());
        file.extend(b"WAVEfmt ");
        file.extend(16u32.to_le_bytes());
        for word in [1u16, 1] {
            file.extend(word.to_le_bytes());
        }
        file.extend((RATE as u32).to_le_bytes());
        file.extend((RATE as u32 * 2).to_le_bytes());
        for word in [2u16, 16] {
            file.extend(word.to_le_bytes());
        }
        file.extend(b"data");
        file.extend((frames as u32 * 2).to_le_bytes());
        for frame in 0..frames {
            let sample = if frame < LEAD { 0 } else { level };
            file.extend(sample.to_le_bytes());
        }
        file
    }

    #[test]
    fn the_decks_take_turns_and_the_list_ends() {
        let booth = Booth::open("turns", &[20, 20, 20]);
        booth.library.lock().unwrap().set_cue(booth.tracks[2], dj_library::CueKind::Main, 90_000.0).unwrap();
        booth.send(0, Command::SetTempo(1.05));
        booth.send(1, Command::SetTempo(0.97));
        booth.wait("sync and a tempo", || {
            booth.stage.look(|shot| shot.sync) != SyncMode::Off && booth.shot(0).tempo != 1.0
        });
        booth.begin(0);
        assert!(booth.plays(0, 0));
        let first = booth.shot(0);
        assert!(first.position >= LEAD as f64, "from the first sound: {}", first.position);
        assert_eq!(first.tempo, 1.0);
        assert_eq!(booth.stage.look(|shot| shot.sync), SyncMode::Off);
        booth.wait("track 1 ahead", || booth.holds(1, 1) && booth.queued());
        assert_eq!(booth.shot(1).tempo, 1.0);
        assert_eq!(booth.shot(1).position, LEAD as f64);
        booth.ask(r#"{"to":"repeat","on":false}"#);
        booth.near_end(0);
        booth.turn(1, 1);
        booth.wait("track 2 ahead", || booth.holds(0, 2) && booth.queued());
        // The stored main cue is there, and is not where the track starts.
        assert_eq!(booth.shot(0).cues.main, Some(90_000.0));
        assert_eq!(booth.shot(0).position, LEAD as f64);
        booth.near_end(1);
        booth.turn(0, 2);
        let view = booth.autoplay.view().unwrap();
        assert!(view.next.is_none());
        assert_eq!((view.index, view.total, view.title.as_str()), (Some(2), 3, "Track 2"));
        assert_eq!((view.before, view.length, view.after), (40.0, 20.0, 0.0));
        booth.near_end(0);
        booth.wait("end", || booth.over() == Some(Over::Finished));
        booth.ask(r#"{"to":"close"}"#);
        assert!(booth.autoplay.view().is_none());
    }

    #[test]
    fn a_list_of_one_track_repeats_it() {
        let booth = Booth::open("one", &[20]);
        assert!(booth.start(None).is_ok());
        for deck in [1, 0] {
            booth.wait("the same track", || booth.holds(deck, 0) && booth.queued());
            booth.near_end(1 - deck);
            booth.turn(deck, 0);
        }
    }

    #[test]
    fn a_closed_fader_keeps_the_list_on_one_deck() {
        let booth = Booth::open("fader", &[20, 20, 20]);
        booth.send(1, Command::SetGain(0.0));
        booth.wait("a closed fader", || !booth.stage.heard(1));
        booth.begin(0);
        booth.wait("track 1 ahead", || booth.holds(1, 1));
        let next = booth.autoplay.view().unwrap().next.unwrap();
        assert!(next.fader_down && next.deck == 0);
        booth.near_end(0);
        booth.turn(0, 1);
        assert!(!booth.shot(1).playing, "the room would hear nothing");
        booth.wait("track 2 ahead", || booth.holds(1, 2));
        assert!(!booth.queued());
        // Opened in time, the decks take turns again.
        booth.send(1, Command::SetGain(1.0));
        booth.wait("an open fader", || booth.queued());
        booth.near_end(0);
        booth.turn(1, 2);
    }

    #[test]
    fn the_dj_loads_a_track_and_takes_over_when_it_plays() {
        let booth = Booth::open("over", &[20, 20, 20, 20]);
        booth.begin(0);
        booth.wait("track 1 ahead", || booth.queued());
        booth.by_hand(1, 3);
        booth.near_end(0);
        booth.turn(0, 1);
        assert!(booth.holds(1, 3), "the DJ's track is left alone");
        assert!(booth.autoplay.view().unwrap().theirs);
        // In the headphones only, the music goes on.
        booth.send(1, Command::SetGain(0.0));
        booth.send(1, Command::Play);
        booth.wait("a listen", || booth.shot(1).playing && !booth.stage.heard(1));
        booth.near_end(0);
        booth.turn(0, 2);
        booth.send(1, Command::SetGain(1.0));
        booth.near_end(0);
        booth.wait("the DJ", || booth.over() == Some(Over::Taken { deck: 1 }));
        assert!(booth.plays(1, 3));
        assert_eq!(booth.start(None).err().map(|reply| reply.status), Some(423));
    }

    #[test]
    fn a_load_on_the_deck_that_plays_ends_autoplay() {
        let booth = Booth::open("replaced", &[20, 20, 20]);
        booth.begin(0);
        booth.wait("track 1 ahead", || booth.queued());
        booth.by_hand(0, 0);
        booth.wait("the DJ", || booth.over() == Some(Over::Taken { deck: 0 }));
        thread::sleep(Duration::from_millis(50));
        assert!(!booth.stage.any_playing(), "nothing starts after that");
    }

    #[test]
    fn next_previous_and_stop() {
        let booth = Booth::open("keys", &[20, 20, 20]);
        booth.begin(0);
        booth.wait("track 1 ahead", || booth.queued());
        booth.ask(r#"{"to":"next"}"#);
        booth.turn(1, 1);
        assert!(!booth.shot(0).at_end(), "it was faded out");
        booth.wait("track 2 ahead", || booth.holds(0, 2) && booth.queued());
        // In the first seconds it goes back a track, on the other deck.
        booth.ask(r#"{"to":"previous"}"#);
        booth.turn(0, 0);
        booth.wait("track 1 ahead", || booth.holds(1, 1) && booth.queued());
        booth.send(0, Command::SeekFrames(480_000.0));
        booth.wait("a later place", || booth.shot(0).position >= 480_000.0);
        booth.ask(r#"{"to":"previous"}"#);
        booth.wait("its start", || booth.plays(0, 0) && booth.shot(0).position < 240_000.0);

        booth.ask(r#"{"to":"play","on":false}"#);
        booth.wait("a pause", || !booth.shot(0).playing);
        assert_eq!(booth.over(), None);
        booth.ask(r#"{"to":"play","on":true}"#);
        booth.wait("music", || booth.plays(0, 0));

        booth.ask(r#"{"to":"stop","on":true}"#);
        booth.wait("no queue", || !booth.queued());
        assert!(booth.autoplay.view().unwrap().next.is_none());
        booth.ask(r#"{"to":"stop","on":false}"#);
        booth.wait("a queue", || booth.queued());
        booth.ask(r#"{"to":"stop","on":true}"#);
        booth.near_end(0);
        booth.wait("the end", || booth.over() == Some(Over::Stopped));
        assert!(!booth.stage.any_playing());
    }

    #[test]
    fn fast_presses_only_load_the_track_they_end_on() {
        let booth = Booth::open("fast", &[20; 8]);
        booth.begin(0);
        booth.wait("track 1 ahead", || booth.queued());
        let loads = || booth.stage.installs(0) + booth.stage.installs(1);
        let shown = || booth.autoplay.view().unwrap().index;
        let before = loads();
        for press in 1..=6 {
            booth.ask(r#"{"to":"next"}"#);
            assert_eq!(shown(), Some(press), "the bar follows at once");
        }
        booth.ask(r#"{"to":"previous"}"#);
        assert_eq!(shown(), Some(5));
        assert!(booth.plays(0, 0), "the music goes on");
        assert_eq!(loads(), before);
        booth.turn(1, 5);
        assert_eq!(loads(), before + 1);
        booth.wait("track 6 ahead", || booth.holds(0, 6) && booth.queued());
        assert_eq!(loads(), before + 2);

        // There and back again is no change.
        booth.ask(r#"{"to":"next"}"#);
        booth.ask(r#"{"to":"previous"}"#);
        booth.wait("a decision", || held(&booth.autoplay.run).as_ref().unwrap().pick.is_none());
        assert!(booth.plays(1, 5));
        assert_eq!(loads(), before + 2);

        // Before the top there is nothing.
        for _ in 0..9 {
            booth.ask(r#"{"to":"previous"}"#);
        }
        assert_eq!(shown(), Some(0));
        booth.turn(0, 0);

        // A pause takes the pick back, and play does not wait for it.
        booth.wait("track 1 ahead", || booth.queued());
        booth.ask(r#"{"to":"next"}"#);
        booth.ask(r#"{"to":"play","on":false}"#);
        assert_eq!(shown(), Some(0));
        booth.wait("a pause", || !booth.shot(0).playing);
        booth.ask(r#"{"to":"next"}"#);
        booth.ask(r#"{"to":"next"}"#);
        booth.ask(r#"{"to":"play","on":true}"#);
        assert!(booth.plays(1, 2));
    }

    #[test]
    fn a_track_that_ends_during_the_presses_does_not_change_the_pick() {
        let booth = Booth::open("ends", &[20; 6]);
        booth.begin(0);
        booth.wait("track 1 ahead", || booth.queued());
        booth.near_end(0);
        for _ in 0..3 {
            booth.ask(r#"{"to":"next"}"#);
        }
        booth.turn(1, 1);
        assert_eq!(booth.autoplay.view().unwrap().index, Some(3));
        booth.turn(0, 3);
    }

    #[test]
    fn a_missing_file_is_skipped_and_a_list_of_them_ends() {
        let booth = Booth::open("missing", &[20, 20, 20]);
        std::fs::remove_file(booth.dir.join("1.wav")).unwrap();
        booth.begin(1);
        assert!(booth.plays(0, 2), "the first one that can be played");
        booth.wait("track 0 ahead", || booth.holds(1, 0) && booth.queued());
        booth.near_end(0);
        booth.turn(1, 0);
        booth.wait("track 2 ahead", || booth.holds(0, 2) && booth.queued());

        let none = Booth::open("none", &[1, 1]);
        for file in ["0.wav", "1.wav"] {
            std::fs::remove_file(none.dir.join(file)).unwrap();
        }
        assert_eq!(none.start(None).err().map(|reply| reply.status), Some(404));
        assert!(none.autoplay.view().is_none());
    }

    #[test]
    fn an_edit_of_the_playlist_counts_for_the_next_track() {
        let booth = Booth::open("edit", &[20, 20, 20]);
        booth.begin(0);
        booth.wait("track 1 ahead", || booth.holds(1, 1) && booth.queued());
        {
            let mut library = booth.library.lock().unwrap();
            let entries = library.entries(booth.list, &Query::default()).unwrap();
            library.remove_entries(booth.list, &[entries[1].entry_id.unwrap()]).unwrap();
        }
        crate::pane::catalogue_changed();
        booth.wait("track 2 ahead", || booth.holds(1, 2) && booth.queued());
        booth.near_end(0);
        booth.turn(1, 2);
    }

    #[test]
    fn a_track_that_leaves_the_list_as_it_plays_still_counts_as_played() {
        let booth = Booth::open("leaves", &[20, 30, 40]);
        booth.begin(0);
        {
            let mut library = booth.library.lock().unwrap();
            let entries = library.entries(booth.list, &Query::default()).unwrap();
            library.remove_entries(booth.list, &[entries[0].entry_id.unwrap()]).unwrap();
        }
        crate::pane::catalogue_changed();
        let times = || {
            let view = booth.autoplay.view().unwrap();
            (view.before, view.length, view.after)
        };
        booth.wait("the shorter list", || booth.autoplay.view().unwrap().index.is_none());
        assert_eq!(times(), (0.0, 20.0, 70.0));
        booth.wait("track 1 ahead", || booth.holds(1, 1) && booth.queued());
        booth.near_end(0);
        booth.turn(1, 1);
        assert_eq!(times(), (20.0, 30.0, 40.0));
    }

    #[test]
    fn a_folder_and_an_empty_list_do_not_start() {
        let booth = Booth::open("empty", &[]);
        assert_eq!(booth.start(None).err().map(|reply| reply.status), Some(422));
        let folder = booth.library.lock().unwrap().create_node(None, NodeKind::Folder, "Box").unwrap();
        let asked = StartRequest { playlist_id: folder, entry_id: None, track_id: None };
        assert!(booth.autoplay.start(asked).is_err());
        assert!(!booth.stage.any_playing());
    }

    #[test]
    fn another_playlist_can_take_the_place_of_the_one_that_plays() {
        let booth = Booth::open("switch", &[20, 20, 20]);
        booth.begin(0);
        booth.wait("track 1 ahead", || booth.queued());
        let other = {
            let mut library = booth.library.lock().unwrap();
            let other = library.create_playlist("Later").unwrap();
            library.insert_entries(other, &[booth.tracks[2]], None).unwrap();
            other
        };
        let asked = StartRequest { playlist_id: other, entry_id: None, track_id: None };
        assert!(booth.autoplay.start(asked).is_ok());
        booth.turn(1, 2);
        assert_eq!(booth.autoplay.view().unwrap().name, "Later");
    }
}
