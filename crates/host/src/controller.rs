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

use dj_controllers::{Board, Map, Output, Session};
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
}

impl Drop for Controller {
    fn drop(&mut self) {
        if let Some((stop, thread)) = self.lights.take() {
            stop.store(true, Ordering::Release);
            let _ = thread.join();
        }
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
        .map(|(_, output)| (output, map.clone(), Arc::clone(&panel)));
    // The host cannot ask which mode the pads are in, so it starts from the
    // mode the controller powers up in. A mode button press corrects it.
    if let Some(mode) = map.start_mode() {
        for deck in 0..2 {
            panel.set_pad_mode(deck, mode);
        }
    }
    let mut session = Session::new(map);
    let asked = Arc::new(OnceLock::<Instant>::new());
    let asked_at = Arc::clone(&asked);
    let input = connect_first(port, move |_stamp, bytes, _| {
        let Some(message) = dj_controllers::parse_midi(bytes) else {
            return;
        };
        session.believe(asked_at.get().is_some_and(|at| at.elapsed() < ANSWER));
        let outputs = session.handle(message, &*panel);
        for deck in 0..2 {
            if let Some(throw) = session.tempo_fader(deck) {
                panel.set_tempo_fader(deck, throw);
            }
        }
        for output in outputs {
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
                Output::Browse(clicks) => {
                    panel.browse(clicks);
                    continue;
                }
                Output::BrowsePress => {
                    panel.browse_press();
                    continue;
                }
                Output::ColorFxList => {
                    if !panel.press_list(Instant::now()) {
                        continue;
                    }
                    Directed {
                        deck: 0,
                        command: Command::SetColorFx(panel.look(|shot| shot.color_fx).next()),
                    }
                }
                Output::Load(deck) => {
                    panel.load(deck);
                    continue;
                }
                Output::PadMode { deck, mode } => {
                    panel.set_pad_mode(deck, mode);
                    continue;
                }
            };
            // Shared with the screen's thread, never with the callback.
            if let Ok(mut producer) = producer.lock() {
                let _ = producer.push(command);
            }
        }
    })?;
    // Said once the input is open, so a connection that is tried again does not
    // repeat it.
    let lights = lights
        .map_err(|err| eprintln!("no lights: {err}"))
        .ok();
    let lost = Arc::new(AtomicBool::new(false));
    // Only now can the answer to the map's question be heard.
    let lights = lights.map(|(mut output, map, panel)| {
        if !map.hello().is_empty() {
            let _ = asked.set(Instant::now());
            let _ = output.send(map.hello());
        }
        start_lights(output, map, panel, Arc::clone(&lost))
    });
    Ok(Controller {
        _input: input,
        lights,
        lost,
    })
}

fn start_lights(
    mut output: MidiOutputConnection,
    map: Map,
    panel: Arc<Panel>,
    lost: Arc<AtomicBool>,
) -> (Arc<AtomicBool>, JoinHandle<()>) {
    let stop = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stop);
    let thread = thread::spawn(move || {
        let started = Instant::now();
        let mut board = Board::new();
        let mut worked = false;
        while !flag.load(Ordering::Acquire) {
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
