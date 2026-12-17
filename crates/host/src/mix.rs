//! Two files, one mix. MIDI, when asked for, becomes engine commands on a
//! wait-free queue. The callback applies them and does not know the controller.

use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use cpal::traits::{DeviceTrait, StreamTrait};
use dj_engine::{Command, Engine};
use rtrb::RingBuffer;

use crate::output::{render_engine, Directed};
use crate::panel::Panel;
use crate::{clock, clock_total, f32_config, find_device, HostError, MixOptions};

/// Where each deck is, for the progress line, plus what the controller reads.
struct Live {
    position: [AtomicU64; 2],
    duration: [AtomicU64; 2],
    panel: Arc<Panel>,
}

impl Live {
    fn new() -> Self {
        Self {
            position: [AtomicU64::new(0), AtomicU64::new(0)],
            duration: [AtomicU64::new(0), AtomicU64::new(0)],
            panel: Arc::new(Panel::default()),
        }
    }

    fn publish(&self, engine: &Engine) {
        for index in 0..2 {
            let Some(deck) = engine.deck(index) else {
                continue;
            };
            self.position[index].store(deck.position_frames().to_bits(), Ordering::Relaxed);
            self.duration[index].store(deck.duration_frames().to_bits(), Ordering::Relaxed);
        }
        self.panel.publish(engine);
    }

    fn position(&self, deck: usize) -> f64 {
        self.position
            .get(deck)
            .map(|position| f64::from_bits(position.load(Ordering::Relaxed)))
            .unwrap_or(0.0)
    }

    fn duration(&self, deck: usize) -> f64 {
        self.duration
            .get(deck)
            .map(|duration| f64::from_bits(duration.load(Ordering::Relaxed)))
            .unwrap_or(0.0)
    }
}

pub fn mix(options: &MixOptions) -> Result<(), HostError> {
    // One epoch per deck, the same one the screen accepts, held for the mix.
    // A second load on that deck accepts here, and the decode still running
    // becomes stale.
    let stage = crate::booth::Stage::new();
    let left = load_file(&options.paths[0], stage.accept(0).expect("deck 0"))?;
    let right = load_file(&options.paths[1], stage.accept(1).expect("deck 1"))?;
    let rates = [left.sample_rate, right.sample_rate];

    let host = cpal::default_host();
    let device = find_device(&host, options.device.as_deref())?;
    let supported = f32_config(&device)?;
    let device_name = device.name().unwrap_or_else(|_| "output".into());
    let channels = supported.channels();
    let output_rate = supported.sample_rate().0;
    let config = supported.into();

    let mut engine = Engine::new(output_rate);
    engine
        .deck_mut(0)
        .expect("deck 0")
        .load_latest(&left.ticket, left.audio)
        .map_err(|_| crate::replaced_load())?;
    engine
        .deck_mut(1)
        .expect("deck 1")
        .load_latest(&right.ticket, right.audio)
        .map_err(|_| crate::replaced_load())?;
    let db = crate::library::database_path(None);
    if let Some(deck) = engine.deck_mut(0) {
        crate::library::recall(deck, &db, &options.paths[0]);
    }
    if let Some(deck) = engine.deck_mut(1) {
        crate::library::recall(deck, &db, &options.paths[1]);
    }
    engine.loaded(0);
    engine.loaded(1);
    engine.apply(0, Command::Play);
    engine.apply(1, Command::Play);

    let live = Arc::new(Live::new());
    live.publish(&engine);

    let (producer, mut consumer) = RingBuffer::<Directed>::new(1024);
    let midi = if options.midi {
        let map_path = options
            .map
            .clone()
            .unwrap_or_else(|| std::path::PathBuf::from(crate::DEFAULT_MAP));
        let text =
            fs::read_to_string(&map_path).map_err(|err| HostError::Io(map_path.clone(), err))?;
        let map = dj_controllers::Map::parse(&text).map_err(HostError::Map)?;
        if let Some(range) = map.tempo_range() {
            live.panel.set_tempo_range(range);
        }
        let query = options.port.clone().unwrap_or_else(|| map.port.clone());
        Some(crate::controller::attach(
            map,
            &query,
            Arc::new(std::sync::Mutex::new(producer)),
            Arc::clone(&live.panel),
        )?)
    } else {
        drop(producer);
        None
    };

    let finished = Arc::new(AtomicBool::new(false));
    let errors = Arc::new(AtomicU64::new(0));
    let finished_cb = Arc::clone(&finished);
    let errors_cb = Arc::clone(&errors);
    let live_cb = Arc::clone(&live);
    let cues = [
        Arc::new(crate::library::CueMirror::new()),
        Arc::new(crate::library::CueMirror::new()),
    ];
    let cues_cb = [Arc::clone(&cues[0]), Arc::clone(&cues[1])];

    let stream = device
        .build_output_stream(
            &config,
            move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
                render_engine(&mut engine, &mut consumer, data, channels);
                for (index, mirror) in cues_cb.iter().enumerate() {
                    if let Some(deck) = engine.deck(index) {
                        mirror.publish(deck);
                    }
                }
                live_cb.publish(&engine);
                let done = (0..engine.deck_count()).all(|index| {
                    let Some(deck) = engine.deck(index) else {
                        return false;
                    };
                    let duration = deck.duration_frames();
                    duration > 0.0 && deck.position_frames() >= duration && !deck.is_playing()
                });
                if done {
                    finished_cb.store(true, Ordering::Release);
                }
            },
            move |_err| {
                errors_cb.fetch_add(1, Ordering::Relaxed);
            },
            None,
        )
        .map_err(|err| HostError::Stream(err.to_string()))?;

    let stop = Arc::clone(&finished);
    let _ = ctrlc::set_handler(move || stop.store(true, Ordering::Release));
    stream
        .play()
        .map_err(|err| HostError::Stream(err.to_string()))?;

    println!("{device_name} · {output_rate} Hz · {channels} ch");
    println!("{}", options.paths[0].display());
    println!("{}", options.paths[1].display());

    while !finished.load(Ordering::Acquire) {
        thread::sleep(Duration::from_millis(200));
        let left = live.position(0) / rates[0] as f64;
        let right = live.position(1) / rates[1] as f64;
        print!(
            "\r  {} / {}    {} / {}   ",
            clock(left),
            clock_total(live.duration(0), rates[0]),
            clock(right),
            clock_total(live.duration(1), rates[1])
        );
        let _ = io::stdout().flush();
    }
    println!();
    drop(stream);
    drop(midi);
    for (index, mirror) in cues.iter().enumerate() {
        if let Some(stored) = mirror.load() {
            crate::library::remember(&stored, &db, &options.paths[index]);
        }
    }

    let xruns = errors.load(Ordering::Relaxed);
    if xruns > 0 {
        eprintln!("{xruns} audio callback error(s)");
    }
    Ok(())
}

struct Loaded {
    audio: dj_engine::Audio,
    sample_rate: u32,
    ticket: dj_engine::LoadTicket,
}

fn load_file(path: &Path, ticket: dj_engine::LoadTicket) -> Result<Loaded, HostError> {
    let audio = crate::open_streaming(path, ticket.clone())?;
    let sample_rate = audio.sample_rate;
    Ok(Loaded {
        audio,
        sample_rate,
        ticket,
    })
}
