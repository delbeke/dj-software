//! Two files, one mix. MIDI, when asked for, becomes engine commands on a
//! wait-free queue. The callback applies them and does not know the controller.

use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use cpal::traits::{DeviceTrait, StreamTrait};
use dj_controllers::{Output, Session};
use dj_engine::{Command, Engine};
use rtrb::RingBuffer;

use crate::midi::connect_first;
use crate::output::{render_engine, Directed};
use crate::{clock, clock_total, f32_config, find_device, HostError, MixOptions};

const DEFAULT_MAP: &str = "mappings/ddj-flx4.toml";

struct Live {
    tempo: [AtomicU64; 2],
    gain: [AtomicU64; 2],
    position: [AtomicU64; 2],
    duration: [AtomicU64; 2],
    crossfader: AtomicU64,
    playing: AtomicU8,
    headphone_cue: AtomicU8,
}

impl Live {
    fn new() -> Self {
        Self {
            tempo: [
                AtomicU64::new(1.0f64.to_bits()),
                AtomicU64::new(1.0f64.to_bits()),
            ],
            gain: [
                AtomicU64::new(1.0f64.to_bits()),
                AtomicU64::new(1.0f64.to_bits()),
            ],
            position: [AtomicU64::new(0), AtomicU64::new(0)],
            duration: [AtomicU64::new(0), AtomicU64::new(0)],
            crossfader: AtomicU64::new(0.5f64.to_bits()),
            playing: AtomicU8::new(0),
            headphone_cue: AtomicU8::new(0),
        }
    }

    fn publish(&self, engine: &Engine) {
        let mut playing = 0u8;
        let mut cued = 0u8;
        for index in 0..2 {
            let Some(deck) = engine.deck(index) else {
                continue;
            };
            self.tempo[index].store(deck.tempo().to_bits(), Ordering::Relaxed);
            self.gain[index].store(f64::from(engine.gain(index)).to_bits(), Ordering::Relaxed);
            self.position[index].store(deck.position_frames().to_bits(), Ordering::Relaxed);
            self.duration[index].store(deck.duration_frames().to_bits(), Ordering::Relaxed);
            if deck.is_playing() {
                playing |= 1u8 << index;
            }
            if engine.headphone_cue(index) {
                cued |= 1u8 << index;
            }
        }
        self.crossfader
            .store(f64::from(engine.crossfader()).to_bits(), Ordering::Relaxed);
        self.playing.store(playing, Ordering::Relaxed);
        self.headphone_cue.store(cued, Ordering::Relaxed);
    }

    fn tempo(&self, deck: u8) -> f64 {
        self.tempo
            .get(deck as usize)
            .map(|tempo| f64::from_bits(tempo.load(Ordering::Relaxed)))
            .unwrap_or(1.0)
    }

    fn gain(&self, deck: u8) -> f64 {
        self.gain
            .get(deck as usize)
            .map(|gain| f64::from_bits(gain.load(Ordering::Relaxed)))
            .unwrap_or(1.0)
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

    fn crossfader(&self) -> f64 {
        f64::from_bits(self.crossfader.load(Ordering::Relaxed))
    }

    fn playing(&self, deck: u8) -> bool {
        let Some(bit) = 1u8.checked_shl(u32::from(deck)) else {
            return false;
        };
        (self.playing.load(Ordering::Relaxed) & bit) != 0
    }

    fn headphone_cue(&self, deck: u8) -> bool {
        let Some(bit) = 1u8.checked_shl(u32::from(deck)) else {
            return false;
        };
        (self.headphone_cue.load(Ordering::Relaxed) & bit) != 0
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
    engine.apply(0, Command::Play);
    engine.apply(1, Command::Play);

    let live = Arc::new(Live::new());
    live.publish(&engine);

    let (producer, mut consumer) = RingBuffer::<Directed>::new(1024);
    let midi = if options.midi {
        let mut producer = producer;
        let map_path = options
            .map
            .clone()
            .unwrap_or_else(|| std::path::PathBuf::from(DEFAULT_MAP));
        let text =
            fs::read_to_string(&map_path).map_err(|err| HostError::Io(map_path.clone(), err))?;
        let map = dj_controllers::Map::parse(&text).map_err(HostError::Map)?;
        let query = options.port.clone().unwrap_or_else(|| map.port.clone());
        let published = Arc::clone(&live);
        let mut session = Session::new(map);
        let connection = connect_first(&query, move |_stamp, bytes, _| {
            let Some(message) = dj_controllers::parse_midi(bytes) else {
                return;
            };
            let outputs = session.handle(
                message,
                |deck| published.playing(deck),
                |deck| published.tempo(deck),
                |deck| published.gain(deck),
                |deck| published.headphone_cue(deck),
                published.crossfader(),
            );
            for output in outputs {
                let message = match output {
                    Output::Deck { deck, command } => Directed { deck, command },
                    Output::Crossfader(position) => Directed {
                        deck: 0,
                        command: Command::SetCrossfader(position),
                    },
                };
                let _ = producer.push(message);
            }
        })?;
        Some(connection)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_headphone_cue_is_published_for_the_mapping() {
        let live = Live::new();
        let mut engine = Engine::new(48_000);
        engine.apply(1, Command::SetHeadphoneCue(true));
        live.publish(&engine);
        assert!(live.headphone_cue(1));
        assert!(!live.headphone_cue(0));
        engine.apply(1, Command::SetHeadphoneCue(false));
        live.publish(&engine);
        assert!(!live.headphone_cue(1));
    }
}
