//! Two files, one mix. MIDI, when asked for, becomes engine commands on a
//! wait-free queue. The callback applies them and does not know the controller.

use std::fs;
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use cpal::traits::{DeviceTrait, StreamTrait};
use dj_engine::{Command, Engine};
use rtrb::RingBuffer;

use crate::output::{render_engine, Directed};
use crate::panel::Panel;
use crate::snapshot::{DeckShot, Snapshot};
use crate::{f32_config, find_device, progress, HostError, MixOptions};

pub fn mix(options: &MixOptions) -> Result<(), HostError> {
    let left = crate::open_streaming(&options.paths[0])?;
    let right = crate::open_streaming(&options.paths[1])?;

    let host = cpal::default_host();
    let device = find_device(&host, options.device.as_deref())?;
    let supported = f32_config(&device)?;
    let device_name = device.name().unwrap_or_else(|_| "output".into());
    let channels = supported.channels();
    let output_rate = supported.sample_rate().0;
    let config = supported.into();

    let mut engine = Engine::new(output_rate);
    engine.deck_mut(0).expect("deck 0").load(left);
    engine.deck_mut(1).expect("deck 1").load(right);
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

    let panel = Arc::new(Panel::new(&engine));

    let (producer, mut consumer) = RingBuffer::<Directed>::new(1024);
    let midi = if options.midi {
        let text = match &options.map {
            Some(path) => {
                fs::read_to_string(path).map_err(|err| HostError::Io(path.clone(), err))?
            }
            None => crate::default_map(),
        };
        let map = dj_controllers::Map::parse(&text).map_err(HostError::Map)?;
        if let Some(range) = map.tempo_range() {
            panel.set_tempo_range(range);
        }
        let query = options.port.clone().unwrap_or_else(|| map.port.clone());
        Some(crate::controller::attach(
            map,
            &query,
            Arc::new(std::sync::Mutex::new(producer)),
            Arc::clone(&panel),
        )?)
    } else {
        drop(producer);
        None
    };

    let finished = Arc::new(AtomicBool::new(false));
    let errors = Arc::new(AtomicU64::new(0));
    let finished_cb = Arc::clone(&finished);
    let errors_cb = Arc::clone(&errors);
    let panel_cb = Arc::clone(&panel);
    let mut raised = crate::priority::Raised::default();

    let stream = device
        .build_output_stream(
            &config,
            move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
                raised.once();
                render_engine(&mut engine, &mut consumer, data, channels);
                let shot = Snapshot::of(&engine);
                panel_cb.publish(shot);
                let done = shot.decks.iter().flatten().all(DeckShot::at_end);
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
        let (left, right) = panel.look(|shot| (progress(shot, 0), progress(shot, 1)));
        print!("\r  {left}    {right}   ");
        let _ = io::stdout().flush();
    }
    println!();
    drop(stream);
    drop(midi);
    for (index, path) in options.paths.iter().enumerate() {
        if let Some(stored) = panel.look(|shot| shot.cues(index)) {
            crate::library::remember(&stored, &db, path);
        }
    }

    let xruns = errors.load(Ordering::Relaxed);
    if xruns > 0 {
        eprintln!("{xruns} audio callback error(s)");
    }
    Ok(())
}
