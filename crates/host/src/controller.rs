//! The controller host: MIDI in becomes engine commands, and engine state
//! becomes MIDI out for the lights.
//!
//! Both run off the callback. Input arrives on midir's thread and only pushes
//! onto the command queue. Lights run on their own thread, read the panel the
//! callback publishes, and send only the lights that changed.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use dj_controllers::{Board, Map, Output, Session, State};
use dj_engine::Command;
use midir::{MidiInputConnection, MidiOutputConnection};

use crate::midi::{connect_first, connect_output_first};
use crate::output::Directed;
use crate::panel::Panel;
use crate::HostError;

/// How often the lights are compared with the engine.
const LIGHT_FRAME: Duration = Duration::from_millis(20);

/// Half a blink: lit this long, then dark this long.
const BLINK_HALF: Duration = Duration::from_millis(500);

/// How long after the question a message counts as the answer. The FLX4 takes
/// about 30 ms.
const ANSWER: Duration = Duration::from_millis(500);

/// Kept alive for as long as the controller should work. Dropping it closes
/// the input and turns the lights off.
pub(crate) struct Controller {
    _input: MidiInputConnection<()>,
    port: String,
    session: Arc<Mutex<Session>>,
    /// The map the lights follow.
    shown: Arc<Mutex<Arc<Map>>>,
    producer: Arc<Mutex<rtrb::Producer<Directed>>>,
    panel: Arc<Panel>,
    lights: Option<(Arc<AtomicBool>, JoinHandle<()>)>,
    /// A light that could be sent before no longer can.
    lost: Arc<AtomicBool>,
}

impl Controller {
    /// Whether the connection broke. A controller that is unplugged and back
    /// before its port is missed shows up here.
    pub(crate) fn is_lost(&self) -> bool {
        self.lost.load(Ordering::Acquire)
    }

    /// The full name of the input it is on.
    pub(crate) fn port(&self) -> &str {
        &self.port
    }

    /// Go on with another map, while the music plays. What a hand holds is let
    /// go first.
    pub(crate) fn swap(&self, map: Map) {
        // Held until the releases are queued, so no press comes between.
        let Ok(mut session) = self.session.lock() else {
            return;
        };
        // The controller stays in its pad mode, and each map has its own number.
        for deck in 0..2 {
            let name = self
                .panel
                .pad_mode(deck)
                .and_then(|mode| session.map().pad_mode_name(mode));
            let mode = name.and_then(|name| map.pad_mode(name)).or(map.start_mode());
            self.panel.forget_pad_mode(deck);
            if let Some(mode) = mode {
                self.panel.set_pad_mode(deck, mode);
            }
        }
        if let Ok(mut shown) = self.shown.lock() {
            *shown = Arc::new(map.clone());
        }
        for output in session.swap(map) {
            forward(output, &self.producer, &self.panel);
        }
    }
}

impl Drop for Controller {
    fn drop(&mut self) {
        if let Some((stop, thread)) = self.lights.take() {
            stop.store(true, Ordering::Release);
            let _ = thread.join();
        }
    }
}

/// Hand one thing the map asked for to the engine or the screen.
fn forward(output: Output, producer: &Mutex<rtrb::Producer<Directed>>, panel: &Panel) {
    let command = match output {
        Output::Deck { deck, command } => Directed { deck, command },
        Output::Crossfader(position) => Directed {
            deck: 0,
            command: Command::SetCrossfader(position),
        },
        Output::CueMix(position) => Directed {
            deck: 0,
            command: Command::SetCueMix(position),
        },
        Output::Browse(clicks) => return panel.browse(clicks),
        Output::BrowsePress => return panel.browse_press(),
        Output::ColorFxList => {
            if !panel.press_list(Instant::now()) {
                return;
            }
            Directed {
                deck: 0,
                command: Command::SetColorFx(panel.look(|shot| shot.color_fx).next()),
            }
        }
        Output::Load(deck) => return panel.load(deck),
        Output::PadMode { deck, mode } => return panel.set_pad_mode(deck, mode),
    };
    // Shared with the screen's thread, never with the callback.
    if let Ok(mut producer) = producer.lock() {
        let _ = producer.push(command);
    }
}

/// Open the input and output whose names contain `port`. A controller with
/// no output port still plays; it just has no lights.
pub(crate) fn attach(
    map: Map,
    port: &str,
    producer: Arc<Mutex<rtrb::Producer<Directed>>>,
    panel: Arc<Panel>,
) -> Result<Controller, HostError> {
    let lights = connect_output_first(port)
        .map(|(_, output)| output);
    // The host cannot ask which mode the pads are in, so it starts from the
    // mode the controller powers up in. A mode button press corrects it.
    if let Some(mode) = map.start_mode() {
        for deck in 0..2 {
            panel.set_pad_mode(deck, mode);
        }
    }
    let hello = map.hello().to_vec();
    let shown = Arc::new(Mutex::new(Arc::new(map.clone())));
    let session = Arc::new(Mutex::new(Session::new(map)));
    let asked = Arc::new(OnceLock::<Instant>::new());
    let asked_at = Arc::clone(&asked);
    let (heard, sent_to, seen) = (Arc::clone(&session), Arc::clone(&producer), Arc::clone(&panel));
    let (name, input) = connect_first(port, move |_stamp, bytes, _| {
        let Some(message) = dj_controllers::parse_midi(bytes) else {
            return;
        };
        // Held by nobody else, except while another map is put in.
        let Ok(mut session) = heard.lock() else {
            return;
        };
        session.believe(asked_at.get().is_some_and(|at| at.elapsed() < ANSWER));
        let outputs = session.handle(message, &*seen);
        for deck in 0..2 {
            if let Some(throw) = session.tempo_fader(deck) {
                seen.set_tempo_fader(deck, throw);
            }
        }
        for output in outputs {
            forward(output, &sent_to, &seen);
        }
    })?;
    // Said once the input is open, so a connection that is tried again does not
    // repeat it.
    let lights = lights
        .map_err(|err| eprintln!("no lights: {err}"))
        .ok();
    let lost = Arc::new(AtomicBool::new(false));
    // Only now can the answer to the map's question be heard.
    let lights = lights.map(|mut output| {
        if !hello.is_empty() {
            let _ = asked.set(Instant::now());
            let _ = output.send(&hello);
        }
        start_lights(output, Arc::clone(&shown), Arc::clone(&panel), Arc::clone(&lost))
    });
    Ok(Controller {
        _input: input,
        port: name,
        session,
        shown,
        producer,
        panel,
        lights,
        lost,
    })
}

fn start_lights(
    mut output: MidiOutputConnection,
    shown: Arc<Mutex<Arc<Map>>>,
    panel: Arc<Panel>,
    lost: Arc<AtomicBool>,
) -> (Arc<AtomicBool>, JoinHandle<()>) {
    let stop = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stop);
    let now = move || shown.lock().map_or_else(|err| Arc::clone(&err.into_inner()), |map| Arc::clone(&map));
    let thread = thread::spawn(move || {
        let mut map = now();
        let started = Instant::now();
        let mut board = Board::new();
        let mut worked = false;
        while !flag.load(Ordering::Acquire) {
            let newest = now();
            if !Arc::ptr_eq(&map, &newest) {
                // The new map may not know every light that is on.
                for message in Board::dark(map.lights()) {
                    let _ = output.send(&message);
                }
                board.forget();
                map = newest;
            }
            let halves = started.elapsed().as_millis() / BLINK_HALF.as_millis();
            let blink = halves.is_multiple_of(2);
            for message in board.frame(map.lights(), &*panel, blink) {
                if output.send(&message).is_err() {
                    // The controller went away. Send everything again if it
                    // comes back on the same connection.
                    board.forget();
                    if worked {
                        lost.store(true, Ordering::Release);
                    }
                    break;
                }
                worked = true;
            }
            thread::sleep(LIGHT_FRAME);
        }
        for message in Board::dark(map.lights()) {
            let _ = output.send(&message);
        }
    });
    (stop, thread)
}
