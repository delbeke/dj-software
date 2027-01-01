//! The host process. A worker publishes decoded chunks, and the deck starts
//! from the first one. Playback commands cross over a wait-free queue. The
//! callback reads chunks that are already published.

mod analysis;
mod autoplay;
mod awake;
mod backup;
mod booth;
mod close;
pub mod config;
mod controller;
mod desk;
mod gain;
mod handover;
mod heard;
mod home;
#[cfg(test)]
#[path = "../../engine/tests/heap/mod.rs"]
mod heap;
#[cfg(test)]
#[path = "../../engine/tests/solo/mod.rs"]
#[allow(dead_code)]
mod solo;
mod latest;
mod library;
mod load;
mod midi;
mod mix;
mod output;
mod pane;
mod panel;
mod played;
mod mappings;
mod plug;
mod priority;
mod screen;
mod snapshot;
mod sticks;
mod strain;
mod wake;
mod ws;

use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, SampleRate, StreamConfig, SupportedStreamConfig};
use dj_engine::{decode_streaming, Audio, Command, DecodeError, Engine};
use rtrb::RingBuffer;

use latest::Latest;
use snapshot::{DeckShot, Snapshot};

pub use library::{analyse as library_analyse, list as library_list, scan as library_scan};
pub use midi::{listen, print_midi_inputs};
pub use mix::mix;
pub use output::{render_engine, Directed};
pub use screen::{serve as serve_screen, ScreenOptions};

/// The mapping used when none is named, relative to the working directory.
pub(crate) const DEFAULT_MAP: &str = "mappings/ddj-flx4.toml";

pub(crate) const BUILT_IN_MAP: &str = include_str!("../../../mappings/ddj-flx4.toml");

/// The text of [`DEFAULT_MAP`]. The file wins, so an edit works without a
/// build. The app outside this repository has the one it was built with.
pub(crate) fn default_map() -> String {
    std::fs::read_to_string(DEFAULT_MAP)
        .unwrap_or_else(|_| BUILT_IN_MAP.into())
}

pub const USAGE: &str = "\
dj-host devices
dj-host midi
dj-host listen [--port <name>]
dj-host play <file> [--device <name>] [--tempo <ratio>] [--seek <seconds>]
dj-host mix <file-a> <file-b> [--device <name>] [--midi] [--port <name>] [--map <file>]
dj-host library scan <folder> [--db <file>]
dj-host library analyse [--db <file>]
dj-host library list [--db <file>]
dj-host screen [--db <file>] [--config <file>] [--port <number>] [--device <name>] [--no-midi] [--app]

play and mix use the default output, or the device whose name contains
<name>. midi lists inputs. listen prints messages so a mapping can be filled
in. mix plays two decks and, with --midi, applies the mapping (the DDJ-FLX4
file when --map is left off). Ctrl+C stops playback. A file that is already
in the catalogue starts with its grid and cues. Cue edits and a latched
loop are written back when playback stops. Loading leaves a saved loop
stored. library scan reads a music folder into the catalogue.
library analyse stores a beat grid for tracks that do not have one yet, and
rewrites an old waveform picture without measuring the tempo again. A track
loaded onto a deck is analysed before the rest of that queue. The database
is dj-library.sqlite in the folder \"DJ Library\" of your music folder when
--db is left off. dj.toml, with the settings, is there too.
screen serves that catalogue at http://127.0.0.1:47321, opens the decks, and
lets the window load a track onto one. The same queue runs in the background,
off the audio callback, and a deck still starts from the first decoded chunk.
The playhead follows the deck. MIDI uses the file in Controllers, beside the
settings, that fits the connected port, or the one for the DDJ-FLX4. That
controller can be plugged in before or after the start, and the sound goes to
its sound card. --device names another one. Without the controller it is the
default output. --app is for the desktop app, which stops the host it started.";

pub fn version_line() -> String {
    format!(
        "dj-host {} — engine {} — protocol {}",
        env!("CARGO_PKG_VERSION"),
        dj_engine::VERSION,
        dj_protocol::PROTOCOL_VERSION
    )
}

#[derive(Debug)]
pub enum CommandLine {
    Version,
    Devices,
    Midi,
    Listen(ListenOptions),
    Play(PlayOptions),
    Mix(MixOptions),
    Library(LibraryCommand),
    Screen(ScreenOptions),
}

#[derive(Debug)]
pub enum LibraryCommand {
    Scan { folder: PathBuf, db: PathBuf },
    Analyse { db: PathBuf },
    List { db: PathBuf },
}

#[derive(Debug)]
pub struct ListenOptions {
    pub port: Option<String>,
}

#[derive(Debug)]
pub struct MixOptions {
    pub paths: [PathBuf; 2],
    pub device: Option<String>,
    /// Apply a mapping. Set by `--midi`, or by giving `--port` or `--map`.
    pub midi: bool,
    pub port: Option<String>,
    pub map: Option<PathBuf>,
}

#[derive(Debug)]
pub struct PlayOptions {
    pub path: PathBuf,
    pub device: Option<String>,
    pub tempo: f64,
    pub seek_seconds: f64,
}

#[derive(Debug)]
pub enum HostError {
    Usage(String),
    Io(PathBuf, io::Error),
    Decode(dj_engine::DecodeError),
    NoDevice,
    UnknownDevice { query: String, names: Vec<String> },
    NotF32,
    Queue,
    Stream(String),
    Midi(String),
    Map(String),
    UnknownMidi { query: String, names: Vec<String> },
    Library(String),
}

impl std::fmt::Display for HostError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HostError::Usage(message) => write!(f, "{message}"),
            HostError::Io(path, err) => write!(f, "{}: {err}", path.display()),
            HostError::Decode(err) => write!(f, "{err}"),
            HostError::NoDevice => write!(f, "no output device"),
            HostError::UnknownDevice { query, names } => {
                write!(f, "no output device matching \"{query}\"")?;
                if !names.is_empty() {
                    write!(f, ". Devices: {}", names.join(", "))?;
                }
                Ok(())
            }
            HostError::NotF32 => write!(f, "the output device has no f32 format"),
            HostError::Queue => write!(f, "command queue is full"),
            HostError::Stream(err) => write!(f, "{err}"),
            HostError::Midi(err) => write!(f, "{err}"),
            HostError::Map(err) => write!(f, "{err}"),
            HostError::UnknownMidi { query, names } => {
                write!(f, "no MIDI input matching \"{query}\"")?;
                if !names.is_empty() {
                    write!(f, ". Inputs: {}", names.join(", "))?;
                }
                Ok(())
            }
            HostError::Library(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for HostError {}

pub fn parse(args: &[String]) -> Result<CommandLine, HostError> {
    let Some(command) = args.first().map(String::as_str) else {
        return Ok(CommandLine::Version);
    };
    match command {
        "help" | "--help" | "-h" => Err(HostError::Usage(USAGE.into())),
        "devices" => Ok(CommandLine::Devices),
        "midi" => Ok(CommandLine::Midi),
        "listen" => Ok(CommandLine::Listen(parse_listen(&args[1..])?)),
        "play" => Ok(CommandLine::Play(parse_play(&args[1..])?)),
        "mix" => Ok(CommandLine::Mix(parse_mix(&args[1..])?)),
        "library" => Ok(CommandLine::Library(parse_library(&args[1..])?)),
        "screen" => Ok(CommandLine::Screen(screen::parse_screen(&args[1..])?)),
        other => Err(HostError::Usage(format!("unknown command \"{other}\""))),
    }
}

fn parse_play(args: &[String]) -> Result<PlayOptions, HostError> {
    let mut path = None;
    let mut device = None;
    let mut tempo = 1.0;
    let mut seek_seconds = 0.0;
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--device" => {
                device = Some(next_value(&mut rest, "--device")?);
            }
            "--tempo" => {
                tempo = parse_number(&next_value(&mut rest, "--tempo")?, "tempo")?;
                if tempo < 0.0 {
                    return Err(HostError::Usage("tempo must be zero or positive".into()));
                }
            }
            "--seek" => {
                seek_seconds = parse_number(&next_value(&mut rest, "--seek")?, "seek")?;
                if seek_seconds < 0.0 {
                    return Err(HostError::Usage("seek must be zero or positive".into()));
                }
            }
            other if other.starts_with('-') => {
                return Err(HostError::Usage(format!("unknown flag \"{other}\"")));
            }
            other => {
                if path.is_some() {
                    return Err(HostError::Usage("play takes one file".into()));
                }
                path = Some(PathBuf::from(other));
            }
        }
    }
    let path = path.ok_or_else(|| HostError::Usage("play needs a file".into()))?;
    Ok(PlayOptions {
        path,
        device,
        tempo,
        seek_seconds,
    })
}

fn parse_listen(args: &[String]) -> Result<ListenOptions, HostError> {
    let mut port = None;
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--port" => port = Some(next_value(&mut rest, "--port")?),
            other => return Err(HostError::Usage(format!("unknown flag \"{other}\""))),
        }
    }
    Ok(ListenOptions { port })
}

fn parse_mix(args: &[String]) -> Result<MixOptions, HostError> {
    let mut paths = Vec::new();
    let mut device = None;
    let mut midi = false;
    let mut port = None;
    let mut map = None;
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--device" => device = Some(next_value(&mut rest, "--device")?),
            "--midi" => midi = true,
            "--port" => port = Some(next_value(&mut rest, "--port")?),
            "--map" => map = Some(PathBuf::from(next_value(&mut rest, "--map")?)),
            other if other.starts_with('-') => {
                return Err(HostError::Usage(format!("unknown flag \"{other}\"")));
            }
            other => paths.push(PathBuf::from(other)),
        }
    }
    if port.is_some() || map.is_some() {
        midi = true;
    }
    if paths.len() != 2 {
        return Err(HostError::Usage("mix needs two files".into()));
    }
    Ok(MixOptions {
        paths: [paths.remove(0), paths.remove(0)],
        device,
        midi,
        port,
        map,
    })
}

fn parse_library(args: &[String]) -> Result<LibraryCommand, HostError> {
    let Some(action) = args.first().map(String::as_str) else {
        return Err(HostError::Usage(
            "library needs scan, analyse, or list".into(),
        ));
    };
    let mut db = None;
    let mut folder = None;
    let mut rest = args[1..].iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--db" => db = Some(PathBuf::from(next_value(&mut rest, "--db")?)),
            other if other.starts_with('-') => {
                return Err(HostError::Usage(format!("unknown flag \"{other}\"")));
            }
            other => {
                if folder.is_some() {
                    return Err(HostError::Usage("library scan takes one folder".into()));
                }
                folder = Some(PathBuf::from(other));
            }
        }
    }
    let db = library::database_path(db);
    match action {
        "scan" => {
            let folder =
                folder.ok_or_else(|| HostError::Usage("library scan needs a folder".into()))?;
            Ok(LibraryCommand::Scan { folder, db })
        }
        "analyse" => {
            if folder.is_some() {
                return Err(HostError::Usage("library analyse takes no folder".into()));
            }
            Ok(LibraryCommand::Analyse { db })
        }
        "list" => {
            if folder.is_some() {
                return Err(HostError::Usage("library list takes no folder".into()));
            }
            Ok(LibraryCommand::List { db })
        }
        other => Err(HostError::Usage(format!(
            "unknown library command \"{other}\""
        ))),
    }
}

fn next_value(args: &mut std::slice::Iter<'_, String>, flag: &str) -> Result<String, HostError> {
    args.next()
        .cloned()
        .ok_or_else(|| HostError::Usage(format!("{flag} needs a value")))
}

fn parse_number(text: &str, flag: &str) -> Result<f64, HostError> {
    let value: f64 = text
        .parse()
        .map_err(|_| HostError::Usage(format!("{flag} must be a number")))?;
    if value.is_finite() {
        Ok(value)
    } else {
        Err(HostError::Usage(format!("{flag} must be a finite number")))
    }
}

pub fn print_devices() -> Result<(), HostError> {
    let host = cpal::default_host();
    let devices = host
        .output_devices()
        .map_err(|err| HostError::Stream(err.to_string()))?;
    let mut found = false;
    for device in devices {
        found = true;
        println!("{}", device.name().unwrap_or_else(|_| "(unnamed)".into()));
    }
    if !found {
        return Err(HostError::NoDevice);
    }
    Ok(())
}

/// Play `options.path`. The deck starts once the first chunk is published.
/// Returns when the track ends or the user hits Ctrl+C.
pub fn play(options: &PlayOptions) -> Result<(), HostError> {
    let audio = open_streaming(&options.path)?;
    let sample_rate = audio.sample_rate;

    let host = cpal::default_host();
    let device = find_device(&host, options.device.as_deref())?;
    let supported = f32_config(&device)?;
    let device_name = device.name().unwrap_or_else(|_| "output".into());
    let channels = supported.channels();
    let output_rate = supported.sample_rate().0;
    let config: StreamConfig = supported.into();

    let mut engine = Engine::with_decks(1, output_rate);
    let deck = engine.deck_mut(0).ok_or(HostError::Queue)?;
    // `--tempo` moves the pitch along, as a turntable does.
    deck.set_key_lock(false);
    deck.load(audio);
    if library::recall(deck, &library::database_path(None), &options.path) {
        if let Some(grid) = deck.grid() {
            println!("{:.1} bpm", grid.bpm);
        }
    }
    engine.loaded(0);

    let (mut producer, mut consumer) = RingBuffer::new(32);
    push(&mut producer, options, sample_rate)?;

    let latest = Arc::new(Latest::new(Snapshot::before(&engine)));
    let finished = Arc::new(AtomicBool::new(false));
    let errors = Arc::new(AtomicU64::new(0));
    let finished_cb = Arc::clone(&finished);
    let errors_cb = Arc::clone(&errors);
    let latest_cb = Arc::clone(&latest);
    let mut raised = priority::Raised::default();

    let stream = device
        .build_output_stream(
            &config,
            move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
                raised.once();
                render_engine(&mut engine, &mut consumer, data, channels);
                let shot = Snapshot::of(&engine);
                latest_cb.publish(shot);
                if shot.deck(0).is_some_and(DeckShot::at_end) {
                    finished_cb.store(true, Ordering::Release);
                }
            },
            move |_err| {
                errors_cb.fetch_add(1, Ordering::Relaxed);
            },
            None,
        )
        .map_err(|err| HostError::Stream(err.to_string()))?;

    // The handler can only be installed once per process. A second `play`
    // in the same process is not something the CLI does.
    let stop = Arc::clone(&finished);
    let _ = ctrlc::set_handler(move || {
        stop.store(true, Ordering::Release);
    });

    stream
        .play()
        .map_err(|err| HostError::Stream(err.to_string()))?;

    println!("{device_name} · {output_rate} Hz · {channels} ch");
    println!("{}", options.path.display());

    while !finished.load(Ordering::Acquire) {
        thread::sleep(Duration::from_millis(200));
        print!("\r  {}   ", latest.read(|shot| progress(shot, 0)));
        let _ = io::stdout().flush();
    }
    println!();
    drop(stream);
    if let Some(stored) = latest.read(|shot| shot.cues(0)) {
        library::remember(&stored, &library::database_path(None), &options.path);
    }

    let xruns = errors.load(Ordering::Relaxed);
    if xruns > 0 {
        eprintln!("{xruns} audio callback error(s)");
    }
    Ok(())
}

fn push(
    producer: &mut rtrb::Producer<Directed>,
    options: &PlayOptions,
    sample_rate: u32,
) -> Result<(), HostError> {
    let mut send = |command| producer.push(Directed { deck: 0, command });
    if options.seek_seconds > 0.0 {
        let frames = options.seek_seconds * sample_rate as f64;
        send(Command::SeekFrames(frames))
            .map_err(|_| HostError::Queue)?;
    }
    if options.tempo != 1.0 {
        send(Command::SetTempo(options.tempo))
            .map_err(|_| HostError::Queue)?;
    }
    send(Command::Play).map_err(|_| HostError::Queue)?;
    Ok(())
}

pub(crate) fn find_device(
    host: &cpal::Host,
    query: Option<&str>,
) -> Result<cpal::Device, HostError> {
    let Some(query) = query else {
        return host.default_output_device().ok_or(HostError::NoDevice);
    };
    let needle = query.to_lowercase();
    let devices = host
        .output_devices()
        .map_err(|err| HostError::Stream(err.to_string()))?;
    let mut names = Vec::new();
    for device in devices {
        let name = device.name().unwrap_or_else(|_| "(unnamed)".into());
        if name.to_lowercase().contains(&needle) {
            return Ok(device);
        }
        names.push(name);
    }
    Err(HostError::UnknownDevice {
        query: query.to_string(),
        names,
    })
}

pub(crate) fn f32_config(device: &cpal::Device) -> Result<SupportedStreamConfig, HostError> {
    let default = device
        .default_output_config()
        .map_err(|err| HostError::Stream(err.to_string()))?;
    if default.sample_format() == SampleFormat::F32 {
        return Ok(default);
    }

    let wanted = default.sample_rate();
    let channels = default.channels();
    let mut ranges = device
        .supported_output_configs()
        .map_err(|err| HostError::Stream(err.to_string()))?;
    let Some(range) = ranges.find(|range| {
        range.sample_format() == SampleFormat::F32
            && range.channels() == channels
            && range.min_sample_rate() <= wanted
            && wanted <= range.max_sample_rate()
    }) else {
        return Err(HostError::NotF32);
    };
    Ok(range.with_sample_rate(SampleRate(wanted.0)))
}

/// `position / length` of one deck, for the progress line.
pub(crate) fn progress(shot: &Snapshot, deck: usize) -> String {
    let Some(deck) = shot.deck(deck) else {
        return String::new();
    };
    let rate = deck.sample_rate.unwrap_or(0);
    let now = deck.position / f64::from(rate.max(1));
    format!("{} / {}", clock(now), clock_total(deck.duration, rate))
}

pub(crate) fn clock(seconds: f64) -> String {
    let whole = seconds.max(0.0).floor() as u32;
    format!("{}:{:02}", whole / 60, whole % 60)
}

/// `frames / sample_rate`, or `--:--` while the length is still open.
pub(crate) fn clock_total(frames: f64, sample_rate: u32) -> String {
    if sample_rate == 0 || frames <= 0.0 {
        "--:--".into()
    } else {
        clock(frames / sample_rate as f64)
    }
}

/// Open `path` for a deck that nothing else loads. See [`stream`].
pub(crate) fn open_streaming(path: &Path) -> Result<Audio, HostError> {
    let file = File::open(path).map_err(|err| HostError::Io(path.to_path_buf(), err))?;
    stream(file, || true).map_err(HostError::Decode)
}

/// Decode `file` on a worker. The handle comes back once the first chunk is
/// published. The worker reads on for as long as someone holds that handle.
///
/// Once `wanted` answers no, a load that has no first chunk yet stops. That is
/// an error here, and the caller knows why.
pub(crate) fn stream(
    file: File,
    wanted: impl Fn() -> bool + Send + 'static,
) -> Result<Audio, DecodeError> {
    let (tx, rx) = mpsc::channel();
    thread::Builder::new()
        .name("decode".into())
        .spawn(move || {
            let first = tx.clone();
            let result = decode_streaming(file, wanted, move |audio| {
                let _ = first.send(Ok(audio));
            });
            if let Err(err) = result {
                let _ = tx.send(Err(err));
            }
        })
        .map_err(|_| DecodeError::Failed("the decoder did not start".into()))?;
    rx.recv()
        .unwrap_or_else(|_| Err(DecodeError::Failed("the decoder stopped".into())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn play_flags_parse_in_either_order() {
        let args = vec![
            "play".into(),
            "--tempo".into(),
            "1.25".into(),
            "track.wav".into(),
            "--device".into(),
            "FLX4".into(),
            "--seek".into(),
            "12.5".into(),
        ];
        let CommandLine::Play(options) = parse(&args).unwrap() else {
            panic!("expected play");
        };
        assert_eq!(options.path, PathBuf::from("track.wav"));
        assert_eq!(options.device.as_deref(), Some("FLX4"));
        assert!((options.tempo - 1.25).abs() < 1e-9);
        assert!((options.seek_seconds - 12.5).abs() < 1e-9);
    }

    #[test]
    fn play_without_a_file_is_rejected() {
        let err = parse(&["play".into()]).unwrap_err();
        assert!(err.to_string().contains("file"));
    }

    #[test]
    fn mix_turns_on_midi_when_a_port_or_a_map_is_given() {
        let args = vec![
            "mix".into(),
            "a.flac".into(),
            "--port".into(),
            "FLX4".into(),
            "b.flac".into(),
            "--device".into(),
            "Speakers".into(),
        ];
        let CommandLine::Mix(options) = parse(&args).unwrap() else {
            panic!("expected mix");
        };
        assert!(options.midi);
        assert_eq!(options.port.as_deref(), Some("FLX4"));
        assert_eq!(options.device.as_deref(), Some("Speakers"));
        assert_eq!(options.paths[0], PathBuf::from("a.flac"));
        assert_eq!(options.paths[1], PathBuf::from("b.flac"));
    }

    #[test]
    fn library_scan_takes_a_folder_and_an_optional_database() {
        let args = vec![
            "library".into(),
            "scan".into(),
            "--db".into(),
            "booth.sqlite".into(),
            "D:\\Music".into(),
        ];
        let CommandLine::Library(LibraryCommand::Scan { folder, db }) = parse(&args).unwrap()
        else {
            panic!("expected library scan");
        };
        assert_eq!(folder, PathBuf::from("D:\\Music"));
        assert_eq!(db, PathBuf::from("booth.sqlite"));
        let listed = parse(&["library".into(), "list".into()]).unwrap();
        let CommandLine::Library(LibraryCommand::List { db }) = listed else {
            panic!("expected library list");
        };
        assert!(db.ends_with("DJ Library/dj-library.sqlite"), "{}", db.display());
    }

    #[test]
    fn screen_defaults_to_the_catalogue_port() {
        let CommandLine::Screen(options) = parse(&["screen".into()]).unwrap() else {
            panic!("expected screen");
        };
        assert_eq!(options.port, 47321);
        assert!(options.db.ends_with("DJ Library/dj-library.sqlite"));
        assert!(options.config.ends_with("DJ Library/dj.toml"));
        assert!(options.device.is_none());
        assert!(options.midi);
    }
}
