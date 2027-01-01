//! Waiting for the controller. It may be plugged in before the app starts or
//! at any time after it, and it may be unplugged and come back.
//!
//! The thread that owns the sound card asks once a second, because a sound
//! card stream cannot change threads. While a controller is connected it only
//! asks whether that one is still there. When it is gone the search starts
//! again. Its sound card can show up a little later than its MIDI port, so
//! that one is tried for a few more seconds.
//!
//! The sound card leaves together with the controller. The decks then go on
//! through the default output, so the music is still in time when the
//! controller is back, and the sound returns to it.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dj_controllers::Map;

use crate::booth::{card_present, Output, Stage};
use crate::controller::{attach, Controller};
use crate::mappings::Shelf;
use crate::output::Directed;
use crate::HostError;

/// How often the ports are listed.
const LOOK: Duration = Duration::from_secs(1);

/// How long the sound card of a connected controller is waited for.
const CARD: Duration = Duration::from_secs(10);

/// What a look found out.
enum Change<C> {
    Nothing,
    Connected,
    Lost(C),
}

/// The search for one thing. It rests while that thing is there.
struct Search<C> {
    found: Option<C>,
    next: Option<Instant>,
    /// The port was there on the last look. A port that has only just appeared
    /// gets one more look, so the rest of the device is there too. One that is
    /// there when the app starts is taken at once.
    settled: bool,
    /// The last failure that was reported, so it is not repeated every second.
    said: Option<String>,
}

impl<C> Search<C> {
    fn new() -> Self {
        Self {
            found: None,
            next: None,
            settled: true,
            said: None,
        }
    }

    /// Whether the next look is more than a comparison of the time.
    fn due(&self, now: Instant) -> bool {
        self.next.is_none_or(|next| now >= next)
    }

    fn look(
        &mut self,
        now: Instant,
        present: impl FnOnce() -> bool,
        broken: impl FnOnce(&C) -> bool,
        connect: impl FnOnce() -> Result<C, HostError>,
    ) -> Change<C> {
        if !self.due(now) {
            return Change::Nothing;
        }
        self.next = Some(now + LOOK);
        if let Some(found) = self.found.take() {
            if present() && !broken(&found) {
                self.found = Some(found);
                return Change::Nothing;
            }
            self.settled = false;
            return Change::Lost(found);
        }
        let settled = self.settled;
        self.settled = present();
        if !self.settled {
            self.said = None;
            return Change::Nothing;
        }
        if !settled {
            return Change::Nothing;
        }
        match connect() {
            Ok(found) => {
                self.found = Some(found);
                self.said = None;
                Change::Connected
            }
            Err(err) => {
                let err = err.to_string();
                if self.said.as_ref() != Some(&err) {
                    eprintln!("{err}");
                    self.said = Some(err);
                }
                Change::Nothing
            }
        }
    }
}

/// Where the sound goes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Sound {
    /// To the card of the controller.
    Controller,
    /// To the card the user named, which can be that of the controller.
    Named,
}

/// One controller, connected or still awaited, with the map that fits it.
/// Dropping it closes the controller.
pub(crate) struct Plug {
    shelf: Shelf,
    /// The map in use. While no controller is there it is that of the last one.
    map: Map,
    sound: Sound,
    producer: Arc<Mutex<rtrb::Producer<Directed>>>,
    stage: Arc<Stage>,
    search: Search<Controller>,
    /// Whether the sound goes to the controller's card. Not when the user
    /// named another one.
    with_sound: bool,
    /// Until when the card is tried, and when the next try is.
    card: Option<(Instant, Instant)>,
    /// The sound was on the controller's card and that card went away. It goes
    /// back as soon as it can, also under a deck that plays.
    returning: bool,
    /// When the card is checked again.
    check: Option<Instant>,
}

impl Plug {
    pub(crate) fn new(
        shelf: Shelf,
        map: Map,
        producer: Arc<Mutex<rtrb::Producer<Directed>>>,
        stage: Arc<Stage>,
        sound: Sound,
        decks: &Output,
    ) -> Self {
        if let Some(range) = map.tempo_range() {
            stage.panel().set_tempo_range(range);
        }
        let with_sound = sound == Sound::Controller || decks.is_on(&map.port);
        Self {
            shelf,
            map,
            sound,
            producer,
            stage,
            search: Search::new(),
            with_sound,
            card: None,
            returning: false,
            check: None,
        }
    }

    pub(crate) fn is_connected(&self) -> bool {
        self.search.found.is_some()
    }

    pub(crate) fn port(&self) -> &str {
        &self.map.port
    }

    /// Read the mapping files again and use the one for the controller that is
    /// there. False when a controller is awaited and no map fits any port.
    fn choose(&mut self, decks: &mut Output) -> bool {
        self.shelf.refresh();
        // A second controller does not take over from the one in use.
        let ports = match &self.search.found {
            Some(controller) => vec![controller.port().to_string()],
            None => crate::midi::inputs(),
        };
        let Some(map) = self.shelf.choose(&ports) else {
            return self.is_connected();
        };
        if *map != self.map {
            let map = map.clone();
            self.take(map, decks);
        }
        true
    }

    fn take(&mut self, map: Map, decks: &mut Output) {
        // A range chosen on the screen stays when only other rows changed.
        if let Some(range) = map.tempo_range().filter(|_| map.tempo_range() != self.map.tempo_range()) {
            self.stage.panel().set_tempo_range(range);
        }
        if map.port != self.map.port {
            decks.follow(&map.port);
            self.with_sound = self.sound == Sound::Controller || decks.is_on(&map.port);
            self.card = None;
            self.returning = false;
        }
        if let Some(controller) = &self.search.found {
            println!("{} has another mapping now.", controller.port());
            controller.swap(map.clone());
        }
        self.map = map;
    }

    /// Called many times a second. Most calls only compare the time.
    pub(crate) fn look(&mut self, decks: &mut Output) {
        let now = Instant::now();
        let fits = self.search.due(now) && self.choose(decks);
        let port = self
            .search
            .found
            .as_ref()
            .map_or_else(|| self.map.port.clone(), |controller| controller.port().to_string());
        let Self {
            map,
            producer,
            stage,
            ..
        } = self;
        let change = self.search.look(
            now,
            || fits && crate::midi::input_present(&port),
            Controller::is_lost,
            || attach(map.clone(), &map.port, Arc::clone(producer), stage.panel()),
        );
        match change {
            Change::Nothing => {}
            Change::Connected => {
                if self.with_sound && !decks.is_on(&self.map.port) {
                    self.card = Some((now + CARD, now));
                }
            }
            Change::Lost(controller) => {
                println!("{} is gone. Looking for it again.", self.map.port);
                self.card = None;
                // Closing a port whose device is gone is up to the driver, and
                // this thread also answers the window.
                std::thread::spawn(move || drop(controller));
            }
        }
        if self.with_sound {
            self.check_card(now, decks);
            self.look_for_card(now, decks);
        }
    }

    /// Keep the decks running when the controller's card goes away.
    fn check_card(&mut self, now: Instant, decks: &mut Output) {
        if self.check.is_some_and(|check| now < check) {
            return;
        }
        self.check = Some(now + LOOK);
        let port = &self.map.port;
        if decks.is_on(port) {
            // A stream does not always notice that its device left, so the
            // card is also looked up while the controller is missing.
            let gone = decks.card_died() || (!self.is_connected() && !card_present(port));
            if !gone {
                // The default output can be this card too.
                self.returning = false;
                return;
            }
            self.returning = true;
            decks.fall_back();
            if self.is_connected() {
                self.card = Some((now + CARD, now + LOOK));
            }
        } else if self.returning && decks.on_clock() {
            decks.fall_back();
        }
    }

    /// The controller's card did not open again, and the sound went elsewhere.
    /// Bring it back as after an unplug.
    pub(crate) fn card_lost(&mut self) {
        if self.with_sound && self.is_connected() {
            let now = Instant::now();
            self.returning = true;
            self.card = Some((now + CARD, now + LOOK));
        }
    }

    fn look_for_card(&mut self, now: Instant, decks: &mut Output) {
        let Some((until, next)) = self.card else {
            return;
        };
        if now < next {
            return;
        }
        self.card = Some((until, now + LOOK));
        if decks.is_on(&self.map.port) {
            self.card = None;
            return;
        }
        // Moving the sound is a gap, so a deck that plays keeps its card,
        // unless it only got there because the controller left.
        let playing = !self.returning && (0..2).any(|deck| self.stage.playing(deck));
        let problem = if playing {
            "a deck is playing".to_string()
        } else {
            match decks.move_to(&self.map.port) {
                Ok(()) => {
                    self.card = None;
                    self.returning = false;
                    return;
                }
                Err(err) => err.to_string(),
            }
        };
        if now >= until {
            eprintln!("The sound stays where it is: {problem}");
            self.card = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One look: is the port there, is the connection broken, does it open.
    fn look(
        search: &mut Search<u8>,
        at: Instant,
        present: bool,
        broken: bool,
        opens: bool,
    ) -> &'static str {
        let connect = || {
            if opens {
                Ok(1)
            } else {
                Err(HostError::Midi("busy".into()))
            }
        };
        match search.look(at, || present, |_| broken, connect) {
            Change::Nothing => "nothing",
            Change::Connected => "connected",
            Change::Lost(_) => "lost",
        }
    }

    #[test]
    fn a_controller_that_is_there_at_the_start_is_taken_at_once() {
        let mut search = Search::new();
        assert_eq!(look(&mut search, Instant::now(), true, false, true), "connected");
    }

    #[test]
    fn a_controller_plugged_in_later_connects_and_ends_the_search() {
        let start = Instant::now();
        let mut search = Search::new();
        let mut at = |looks: f64, present| {
            let now = start + LOOK.mul_f64(looks);
            look(&mut search, now, present, false, true)
        };
        assert_eq!(at(0.0, false), "nothing");
        assert_eq!(at(0.5, true), "nothing", "the ports are listed once a second");
        assert_eq!(at(1.0, true), "nothing", "it has only just appeared");
        assert_eq!(at(2.0, true), "connected");
        let again = search.look(
            start + LOOK * 9,
            || true,
            |_| false,
            || panic!("connected twice"),
        );
        assert!(matches!(again, Change::Nothing));
    }

    #[test]
    fn a_lost_controller_is_searched_for_again_each_time() {
        let start = Instant::now();
        let mut search = Search::new();
        let mut at = |looks: u32, present, broken| {
            look(&mut search, start + LOOK * looks, present, broken, true)
        };
        assert_eq!(at(0, true, false), "connected");
        assert_eq!(at(1, false, false), "lost");
        assert_eq!(at(2, false, false), "nothing");
        assert_eq!(at(3, true, false), "nothing");
        assert_eq!(at(4, true, false), "connected");
        // Out and back in between two looks: the port is there, the old
        // connection is not.
        assert_eq!(at(5, true, true), "lost");
        assert_eq!(at(6, true, false), "nothing");
        assert_eq!(at(7, true, false), "connected");
    }

    #[test]
    fn a_controller_that_does_not_open_is_tried_again() {
        let start = Instant::now();
        let mut search = Search::new();
        assert_eq!(look(&mut search, start, true, false, false), "nothing");
        assert!(search.said.is_some());
        assert_eq!(look(&mut search, start + LOOK, true, false, true), "connected");
    }
}
