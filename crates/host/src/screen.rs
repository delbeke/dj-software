//! The catalogue, on localhost, for the screen.
//!
//! The screen does not open the database. It asks this process. The bind
//! address has to be a loopback address, so a page on another machine cannot
//! read the library. Creating a playlist, and adding or removing a track,
//! are writes on this same port. The library pane's reads and writes are in
//! [`crate::pane`].
//!
//! The thread that sends deck state to the window also watches what is heard
//! on the main output. A track heard for `library.played_after_seconds` from
//! the config file is marked played and logged in this run's session.

use std::fs::File;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use dj_engine::{Command, Pad};
use dj_library::{CueKind, Error as LibraryError, Grid, Library, Query};
use rtrb::RingBuffer;
use serde::{Deserialize, Serialize};

use crate::analysis::Batch;
use crate::awake::Awake;
use crate::sticks::Sticks;
use crate::booth::{Output as DeckOutput, Prepared, Stage};
use crate::handover::LoadTicket;
use crate::config::{config_path, Config};
use crate::desk::{Desk, LoadedFrom, OnDeck};
use crate::gain::noise_level;
use crate::snapshot::DeckCues;
use crate::library::{database_path, engine_grid, memory_frames, pad_of};
use crate::output::Directed;
use crate::played::{crossfader_gain, DeckSample, PlayWatch};
use crate::plug::Plug;
use crate::ws::{accept_key, Client};
use crate::HostError;

pub const DEFAULT_PORT: u16 = 47321;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenOptions {
    pub db: PathBuf,
    pub config: PathBuf,
    pub port: u16,
    pub device: Option<String>,
    pub midi: bool,
    /// Started by the app, which stops it with `POST /api/quit`.
    pub app: bool,
}

#[derive(Clone)]
struct Gate {
    stage: Arc<Stage>,
    clients: Arc<Mutex<Vec<Client>>>,
    desk: Arc<Desk>,
    batch: Batch,
    /// Linear level of the first sound, or `None` when auto cue is off.
    auto_cue: Option<f32>,
    /// `deck.cue_snap_ms` in seconds. A first sound this close to a beat is
    /// that beat: the onset and the beat the analyser placed are one hit.
    cue_snap: f64,
    /// The loudness auto gain aims for, in LUFS.
    loudness: f64,
    sticks: Arc<Sticks>,
    /// Raised to end the host. Only the app that started it may.
    stop: Option<Arc<AtomicBool>>,
}

/// Two connections to the same file. Edits, loads, and the analyser use the
/// writer. The screen's reads use the reader, so a long search never makes a
/// LOAD wait for the catalogue lock.
#[derive(Clone)]
struct Catalogue {
    writer: Arc<Mutex<Library>>,
    reader: Arc<Mutex<Library>>,
}

impl Catalogue {
    /// One connection for both, for a database that only one connection can
    /// see, such as one in memory.
    #[cfg(test)]
    fn one(library: Arc<Mutex<Library>>) -> Self {
        Self {
            reader: Arc::clone(&library),
            writer: library,
        }
    }
}

/// How far into a track auto cue looks for the first sound. A quieter intro
/// than that waits at the start.
const AUTO_CUE_SECONDS: u64 = 60;

pub fn serve(options: &ScreenOptions) -> Result<(), HostError> {
    let config = Config::load(&options.config)?;
    println!("settings: {}", options.config.display());
    println!("catalogue: {}", options.db.display());
    let bind = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), options.port);
    // The writer opens first: it upgrades an older file before the reader
    // opens it.
    let library = Arc::new(Mutex::new(crate::library::open_catalogue(&options.db)?));
    let reader = Arc::new(Mutex::new(
        Library::open(&options.db).map_err(library_error)?,
    ));
    {
        let db = options.db.clone();
        thread::spawn(move || {
            crate::priority::background();
            match crate::backup::daily(&db) {
                Ok(Some(copy)) => println!("backup: {}", copy.display()),
                Ok(None) => {}
                Err(err) => eprintln!("the catalogue has no backup of today: {err}"),
            }
        });
    }
    let stage = Stage::new();
    stage.set_load_lock(config.deck.load_lock);
    let (mut producer, consumer) = RingBuffer::<Directed>::new(1024);
    // Queued before any load, so every hot cue set on the hardware sees it.
    let _ = producer.push(Directed {
        deck: 0,
        command: Command::SetCueSnap(config.deck.cue_snap_seconds()),
    });
    let _ = producer.push(Directed {
        deck: 0,
        command: Command::SetFxFeedback(config.effects.echo_feedback as f32),
    });
    let _ = producer.push(Directed {
        deck: 0,
        command: Command::SetNoiseLevel(noise_level(
            config.mixer.auto_gain_lufs + config.effects.noise_db,
        )),
    });
    let _ = producer.push(Directed {
        deck: 0,
        command: Command::SetCrossfaderOn(config.mixer.crossfader),
    });
    let _ = producer.push(Directed {
        deck: 0,
        command: Command::SetAutoGainOn(config.mixer.auto_gain),
    });
    let stop = Arc::new(AtomicBool::new(false));
    let map = controller_map();
    let mut decks = DeckOutput::open(
        options.device.as_deref(),
        map.as_ref().map(|map| map.port.as_str()),
        Arc::clone(&stage),
        consumer,
    );
    let producer = Arc::new(Mutex::new(producer));
    let mut plug = map.filter(|_| options.midi).map(|map| {
        let with_sound = options.device.is_none() || decks.is_on(&map.port);
        Plug::new(map, Arc::clone(&producer), Arc::clone(&stage), with_sound)
    });
    if let Some(plug) = plug.as_mut() {
        plug.look(&mut decks);
        if !plug.is_connected() {
            println!("{} is not connected. It can be plugged in later.", plug.port());
        }
    }
    let clients = Arc::new(Mutex::new(Vec::new()));
    let desk = Arc::new(Desk::new(
        Arc::clone(&stage),
        Arc::clone(&library),
        producer,
    ));
    let batch = {
        let stage = Arc::clone(&stage);
        Batch::start(Arc::clone(&library), move || stage.any_playing())
    };
    let sticks = {
        let stage = Arc::clone(&stage);
        Arc::new(Sticks::new(
            config.library.imports_folder(),
            Arc::clone(&library),
            batch.clone(),
            move |track| (0..2).any(|deck| stage.track(deck) == track),
        ))
    };
    let publishing = {
        let stage = Arc::clone(&stage);
        let clients = Arc::clone(&clients);
        let stop = Arc::clone(&stop);
        let library = Arc::clone(&library);
        let threshold = config.library.played_after_seconds;
        let desk = Arc::clone(&desk);
        let analysis = batch.clone();
        thread::spawn(move || publish_loop(stage, clients, stop, library, threshold, desk, analysis))
    };
    let listener = TcpListener::bind(bind).map_err(|err| HostError::Library(err.to_string()))?;
    listener
        .set_nonblocking(true)
        .map_err(|err| HostError::Library(err.to_string()))?;
    let address = listener
        .local_addr()
        .map_err(|err| HostError::Library(err.to_string()))?;
    println!("http://{address}");
    let flag = Arc::clone(&stop);
    let _ = ctrlc::set_handler(move || flag.store(true, Ordering::Release));
    crate::close::watch(Arc::clone(&stop));
    while !stop.load(Ordering::Acquire) {
        if let Some(plug) = plug.as_mut() {
            plug.look(&mut decks);
        }
        if decks.check_sound(Instant::now()) {
            if let Some(plug) = plug.as_mut() {
                plug.card_lost();
            }
        }
        match listener.accept() {
            Ok((stream, _)) => {
                let catalogue = Catalogue {
                    writer: Arc::clone(&library),
                    reader: Arc::clone(&reader),
                };
                let gate = Gate {
                    stage: Arc::clone(&stage),
                    clients: Arc::clone(&clients),
                    desk: Arc::clone(&desk),
                    batch: batch.clone(),
                    auto_cue: config.deck.auto_cue_level(),
                    cue_snap: config.deck.cue_snap_seconds(),
                    loudness: config.mixer.auto_gain_lufs,
                    sticks: Arc::clone(&sticks),
                    stop: options.app.then(|| Arc::clone(&stop)),
                };
                thread::spawn(move || session(stream, catalogue, Some(gate)));
            }
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(20));
            }
            Err(err) => {
                eprintln!("{err}");
                break;
            }
        }
    }
    stop.store(true, Ordering::Release);
    drop(plug);
    let xruns = decks.errors();
    drop(decks);
    let _ = publishing.join();
    // Before the workers, which can take seconds to finish a track.
    remember([0, 1].map(|deck| stage.held(deck)), &desk.loaded, &options.db);
    sticks.shutdown();
    batch.shutdown();
    // Leave the catalogue whole in its file, so copying the file alone is a
    // complete backup once the host has stopped.
    if let Ok(library) = library.lock() {
        if let Err(err) = library.checkpoint() {
            eprintln!("the catalogue log was not written back: {err}");
        }
    }
    crate::close::stored();
    if xruns > 0 {
        eprintln!("{xruns} audio callback error(s)");
    }
    match stage.late() {
        0 => {}
        1 => eprintln!("1 buffer reached the sound card too late"),
        late => eprintln!("{late} buffers reached the sound card too late"),
    }
    Ok(())
}

pub fn parse_screen(args: &[String]) -> Result<ScreenOptions, HostError> {
    let mut db = None;
    let mut config = None;
    let mut port = DEFAULT_PORT;
    let mut device = None;
    let mut midi = true;
    let mut app = false;
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--db" => {
                db = Some(PathBuf::from(next_value(&mut rest, "--db")?));
            }
            "--config" => {
                config = Some(PathBuf::from(next_value(&mut rest, "--config")?));
            }
            "--port" => {
                let text = next_value(&mut rest, "--port")?;
                port = text.parse().map_err(|_| {
                    HostError::Usage(format!("--port needs a number, got \"{text}\""))
                })?;
            }
            "--device" => {
                device = Some(next_value(&mut rest, "--device")?);
            }
            "--no-midi" => midi = false,
            "--app" => app = true,
            other => return Err(HostError::Usage(format!("unknown flag \"{other}\""))),
        }
    }
    Ok(ScreenOptions {
        db: database_path(db),
        config: config_path(config),
        port,
        device,
        midi,
        app,
    })
}

fn next_value(args: &mut std::slice::Iter<'_, String>, flag: &str) -> Result<String, HostError> {
    args.next()
        .cloned()
        .ok_or_else(|| HostError::Usage(format!("{flag} needs a value")))
}

fn library_error(err: dj_library::Error) -> HostError {
    HostError::Library(err.to_string())
}

fn session(mut stream: TcpStream, catalogue: Catalogue, gate: Option<Gate>) {
    // On Windows an accepted socket does not block when its listener does not.
    // A read before the request has arrived would then end the session.
    if stream.set_nonblocking(false).is_err() {
        return;
    }
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let Some((request, body)) = read_message(&mut stream) else {
        return;
    };
    if websocket(&request) {
        if let Some(gate) = gate {
            accept_live(stream, &request, &gate.clients);
        }
        return;
    }
    let reply = match request_method(&request) {
        Some("POST") | Some("DELETE") | Some("PATCH") => {
            write_catalogue(&catalogue.writer, gate.as_ref(), &request, &body)
        }
        _ => {
            let analysis = gate
                .as_ref()
                .map(|gate| gate.batch.view())
                .unwrap_or_default();
            match catalogue.reader.lock() {
                Ok(library) => respond_with(&library, &analysis, &request),
                Err(_) => Reply::text(500, "Internal Server Error", "catalogue lock"),
            }
        }
    };
    let _ = write_reply(&mut stream, &reply);
}

fn read_message(stream: &mut TcpStream) -> Option<(String, Vec<u8>)> {
    let mut buf = Vec::new();
    let mut byte = [0u8; 1];
    while buf.len() < 8192 {
        match stream.read(&mut byte) {
            Ok(0) => break,
            Ok(_) => {
                buf.push(byte[0]);
                if buf.ends_with(b"\r\n\r\n") {
                    let head = String::from_utf8(buf).ok()?;
                    // A file list for an import can be long.
                    let length = header(&head, "content-length")
                        .and_then(|text| text.parse::<usize>().ok())
                        .unwrap_or(0)
                        .min(4 << 20);
                    let mut body = vec![0u8; length];
                    if length > 0 && stream.read_exact(&mut body).is_err() {
                        return None;
                    }
                    return Some((head, body));
                }
            }
            Err(_) => return None,
        }
    }
    None
}

fn request_method(request: &str) -> Option<&str> {
    request.lines().next()?.split_whitespace().next()
}

fn request_target(request: &str) -> Option<&str> {
    request.lines().next()?.split_whitespace().nth(1)
}

fn websocket(request: &str) -> bool {
    request_method(request) == Some("GET")
        && request_target(request)
            .is_some_and(|target| target.split('?').next() == Some("/api/live"))
        && header(request, "upgrade").is_some_and(|value| value.eq_ignore_ascii_case("websocket"))
}

fn accept_live(mut stream: TcpStream, request: &str, clients: &Mutex<Vec<Client>>) {
    let origin = header(request, "origin");
    if let Some(origin) = origin.as_deref() {
        if !local_page(origin) {
            let reply = Reply::text(403, "Forbidden", "that page cannot read the catalogue");
            let _ = write_reply(&mut stream, &reply);
            return;
        }
    }
    let Some(key) = header(request, "sec-websocket-key") else {
        let reply = Reply::text(400, "Bad Request", "missing websocket key");
        let _ = write_reply(&mut stream, &reply);
        return;
    };
    let accept = accept_key(&key);
    let mut head = format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n"
    );
    if let Some(origin) = &origin {
        head.push_str("Access-Control-Allow-Origin: ");
        head.push_str(origin);
        head.push_str("\r\nVary: Origin\r\n");
    }
    head.push_str("\r\n");
    if stream.write_all(head.as_bytes()).is_err() {
        return;
    }
    let _ = stream.flush();
    let _ = stream.set_read_timeout(None);
    let _ = stream.set_write_timeout(None);
    let _ = stream.set_nodelay(true);
    let _ = stream.set_nonblocking(true);
    if let Ok(mut clients) = clients.lock() {
        clients.push(Client::new(stream));
    }
}

fn publish_loop(
    stage: Arc<Stage>,
    clients: Arc<Mutex<Vec<Client>>>,
    stop: Arc<AtomicBool>,
    library: Arc<Mutex<Library>>,
    played_after: f64,
    desk: Arc<Desk>,
    analysis: Batch,
) {
    let mut watch = PlayWatch::new(played_after, 2);
    let mut session = None;
    let mut last = Instant::now();
    let mut awake = Awake::default();
    while !stop.load(Ordering::Acquire) {
        stage.drain();
        let now = Instant::now();
        let elapsed = now.duration_since(last).as_secs_f64();
        last = now;
        let crossfader = stage.crossfader();
        let samples: Vec<DeckSample> = (0..2)
            .map(|deck| {
                let track = stage.track(deck);
                DeckSample {
                    track: (track >= 0).then_some(track),
                    playing: stage.playing(deck as u8),
                    gain: stage.gain(deck as u8) * crossfader_gain(deck, crossfader),
                }
            })
            .collect();
        for (deck, track) in watch.tick(elapsed, &samples) {
            log_play(&library, &mut session, deck, track);
        }
        let mut heard = Vec::new();
        if let Ok(mut clients) = clients.lock() {
            clients.retain_mut(|client| client.pump(&mut heard));
        }
        for text in &heard {
            desk.hear(text);
        }
        awake.follow(stage.any_playing());
        desk.watch();
        desk.store(false);
        let mut live = serde_json::to_value(stage.live()).unwrap_or_default();
        if let Some(object) = live.as_object_mut() {
            object.insert("catalogue".into(), crate::pane::catalogue_revision().into());
            object.insert(
                "analysis".into(),
                serde_json::to_value(analysis.progress()).unwrap_or_default(),
            );
            object.insert(
                "from".into(),
                serde_json::to_value(desk.sources()).unwrap_or_default(),
            );
        }
        let body = live.to_string();
        if let Ok(mut clients) = clients.lock() {
            clients.retain_mut(|client| client.send_text(&body));
        }
        thread::sleep(Duration::from_millis(16));
    }
    desk.watch();
    desk.store(true);
    if let (Some(id), Ok(mut library)) = (session, library.lock()) {
        let _ = library.end_session(id, now_ms());
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LoadRequest {
    track_id: i64,
    from: Option<LoadedFrom>,
}

/// A playlist edit does not need the decks. Loading a track still does.
fn write_catalogue(
    library: &Mutex<Library>,
    gate: Option<&Gate>,
    request: &str,
    body: &[u8],
) -> Reply {
    let origin = header(request, "origin");
    if let Some(origin) = origin.as_deref() {
        if !local_page(origin) {
            return Reply::text(403, "Forbidden", "that page cannot read the catalogue");
        }
    }
    let Some(target) = request_target(request) else {
        return cors(Reply::text(400, "Bad Request", "no path"), origin);
    };
    let path = target.split('?').next().unwrap_or(target);
    if request_method(request) == Some("POST") && deck_index(path).is_some() {
        return match gate {
            Some(gate) => load_deck(library, gate, request, body),
            None => cors(
                Reply::text(503, "Service Unavailable", "the decks are not running"),
                origin,
            ),
        };
    }
    let method = request_method(request).unwrap_or("");
    // The app asks this when its window closes. The cues are stored first.
    if method == "POST" && path == "/api/quit" {
        let reply = match gate.and_then(|gate| gate.stop.as_ref()) {
            Some(stop) => {
                stop.store(true, Ordering::Release);
                Reply::json(200, "OK", b"{}".to_vec(), None)
            }
            None => Reply::text(403, "Forbidden", "the app did not start this host"),
        };
        return cors(reply, origin);
    }
    if let Some(reply) = gate.and_then(|gate| gate.sticks.answer(method, path, body)) {
        return cors(reply, origin);
    }
    if let Some(reply) = crate::pane::write(library, gate.map(|gate| &gate.batch), method, path, body)
    {
        return cors(reply, origin);
    }
    let Ok(mut library) = library.lock() else {
        return cors(
            Reply::text(500, "Internal Server Error", "catalogue lock"),
            origin,
        );
    };
    let reply = edit_playlist(&mut library, request, body);
    if reply.status < 300 {
        crate::pane::catalogue_changed();
    }
    cors(reply, origin)
}

fn load_deck(library: &Mutex<Library>, gate: &Gate, request: &str, body: &[u8]) -> Reply {
    let origin = header(request, "origin");
    if let Some(origin) = origin.as_deref() {
        if !local_page(origin) {
            return Reply::text(403, "Forbidden", "that page cannot read the catalogue");
        }
    }
    let Some(target) = request_target(request) else {
        return cors(Reply::text(400, "Bad Request", "no path"), origin);
    };
    let path = target.split('?').next().unwrap_or(target);
    let Some(deck) = deck_index(path) else {
        return cors(Reply::text(404, "Not Found", "unknown deck"), origin);
    };
    let Ok(asked) = serde_json::from_slice::<LoadRequest>(body) else {
        return cors(
            Reply::text(400, "Bad Request", "trackId is missing"),
            origin,
        );
    };
    // Before anything is touched, so a refused load leaves the deck as it was.
    // A deck started after this still takes the track: the load came first.
    if gate.stage.refuses_load(deck as u8) {
        return cors(Reply::text(423, "Locked", "the deck is playing"), origin);
    }
    // Before the lookup: the same track may be coming back.
    write_back(gate, deck, asked.track_id);
    let looked = match lookup(library, asked.track_id) {
        Ok(looked) => looked,
        Err(reply) => return cors(reply, origin),
    };
    // Open before accept, so a missing file does not cancel another load that
    // is still on its way.
    let file = match File::open(&looked.path) {
        Ok(file) => file,
        Err(_) => {
            return cors(Reply::text(404, "Not Found", "the file is missing"), origin);
        }
    };
    // Queue the load before the decoder publishes the first chunk. Analysis
    // runs on its own worker. This request does not wait for it.
    if looked.needs_analysis {
        gate.batch.prioritize(asked.track_id);
    }
    let Some(ticket) = gate.stage.accept(deck) else {
        return cors(Reply::text(404, "Not Found", "unknown deck"), origin);
    };
    let audio = match stream_opened(file, &ticket) {
        Ok(audio) => audio,
        Err(reply) => return cors(reply, origin),
    };
    if !ticket.current() {
        return cors(replaced(), origin);
    }
    // A stored main cue wins. Without one, the deck waits on the first sound.
    let auto_cue = match (looked.main, gate.auto_cue) {
        (None, Some(level)) => first_sound(&audio, &ticket, level)
            .map(|frame| onto_beat(frame, looked.grid, audio.sample_rate, gate.cue_snap)),
        _ => None,
    };
    if !ticket.current() {
        return cors(replaced(), origin);
    }
    let path = looked.path.clone();
    gate.stage.offer(
        deck,
        &ticket,
        Prepared {
            track_id: asked.track_id,
            audio: Some(audio),
            grid: looked.grid,
            gain: crate::gain::auto_gain(looked.loudness, gate.loudness),
            measured: looked.loudness.is_some(),
            main: looked.main.or(auto_cue),
            hot: looked.hot,
            memory: looked.memory,
        },
    );
    let started = Instant::now();
    loop {
        if let Some(revision) = gate.stage.landed(deck, asked.track_id) {
            if let Ok(mut loaded) = gate.desk.loaded.lock() {
                loaded[deck] = Some(OnDeck {
                    track: asked.track_id,
                    from: asked.from,
                    path,
                    auto_cue,
                });
            }
            let body = serde_json::json!({
                "deck": deck,
                "trackId": asked.track_id,
                "revision": revision,
            })
            .to_string()
            .into_bytes();
            return cors(Reply::json(200, "OK", body, None), origin);
        }
        // Asked after the deck, because a load that was replaced can still have
        // made it onto the deck, and then its cues have to be written back.
        if !ticket.current() {
            return cors(replaced(), origin);
        }
        if started.elapsed() > Duration::from_secs(2) {
            return cors(
                Reply::text(
                    503,
                    "Service Unavailable",
                    "the deck did not take the track",
                ),
                origin,
            );
        }
        thread::sleep(Duration::from_millis(1));
    }
}

/// Write back what is about to be replaced on `deck`, and what the other deck
/// holds when it is the track being loaded.
fn write_back(gate: &Gate, deck: usize, track: i64) {
    gate.desk.store(true);
    let other = 1 - deck;
    if gate.stage.track(other) == track {
        gate.desk.keep(other);
    }
    gate.desk.keep(deck);
}

/// The first frame at `level` in the first [`AUTO_CUE_SECONDS`] of `audio`.
///
/// The worker is still decoding, so this reads what is published and waits
/// a millisecond for more. A silent opening is a few chunks, read far faster
/// than it plays. A newer load, the end of the file, the end of the window,
/// or two seconds of waiting give up and leave the deck at the start.
fn first_sound(audio: &dj_engine::Audio, ticket: &LoadTicket, level: f32) -> Option<f64> {
    let limit = AUTO_CUE_SECONDS * u64::from(audio.sample_rate);
    let started = Instant::now();
    let mut from = 0;
    loop {
        let (found, reached) = audio.first_above(level, from, limit);
        if let Some(frame) = found {
            return Some(frame as f64);
        }
        from = reached;
        let length = audio.duration_frames();
        let read_all = length > 0.0 && from as f64 >= length;
        if from >= limit || read_all || !ticket.current() {
            return None;
        }
        if started.elapsed() > Duration::from_secs(2) {
            return None;
        }
        thread::sleep(Duration::from_millis(1));
    }
}

/// The grid beat nearest `frame`, when it is within `snap` seconds and not
/// before the start of the file. Otherwise `frame` itself. A track that is
/// not analysed yet has no grid and keeps its first sound.
fn onto_beat(frame: f64, grid: Option<dj_engine::BeatGrid>, sample_rate: u32, snap: f64) -> f64 {
    grid.and_then(|grid| grid.beat_within(frame, sample_rate, snap * f64::from(sample_rate)))
        .unwrap_or(frame)
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok())
        .unwrap_or(0)
}

/// Mark the track played and log it. The session starts with the first play
/// of this run. A session deleted from the history while the host runs is
/// replaced by a new one.
fn log_play(library: &Mutex<Library>, session: &mut Option<i64>, deck: usize, track: i64) {
    let Ok(mut library) = library.lock() else {
        return;
    };
    for _ in 0..2 {
        let id = match *session {
            Some(id) => id,
            None => match library.start_session(now_ms()) {
                Ok(id) => {
                    *session = Some(id);
                    id
                }
                Err(err) => {
                    eprintln!("history: {err}");
                    return;
                }
            },
        };
        match library.record_play(id, track, u8::try_from(deck).ok(), now_ms()) {
            Ok(_) => {
                crate::pane::catalogue_changed();
                return;
            }
            Err(LibraryError::UnknownSession(_)) => *session = None,
            Err(err) => {
                eprintln!("history: {err}");
                return;
            }
        }
    }
}

fn cors(mut reply: Reply, origin: Option<String>) -> Reply {
    reply.cors = origin;
    reply
}

fn deck_index(path: &str) -> Option<usize> {
    let rest = path.strip_prefix("/api/decks/")?;
    let (index, action) = rest.split_once('/')?;
    if action != "load" {
        return None;
    }
    match index {
        "0" => Some(0),
        "1" => Some(1),
        _ => None,
    }
}

struct LookedUp {
    path: PathBuf,
    grid: Option<dj_engine::BeatGrid>,
    /// LUFS and sample peak, once the track is analysed.
    loudness: Option<(f64, f64)>,
    main: Option<f64>,
    hot: [Option<Pad>; 8],
    memory: [Option<f64>; dj_engine::MEMORY_CUES],
    needs_analysis: bool,
}

fn lookup(library: &Mutex<Library>, track_id: i64) -> Result<LookedUp, Reply> {
    let library = library
        .lock()
        .map_err(|_| Reply::text(500, "Internal Server Error", "catalogue lock"))?;
    let path = match library.existing_path(track_id) {
        Ok(Some(path)) => path,
        Ok(None) => {
            return Err(Reply::text(
                404,
                "Not Found",
                "the file is not in the library",
            ))
        }
        Err(LibraryError::UnknownTrack(_)) => {
            return Err(Reply::text(404, "Not Found", "unknown track"))
        }
        Err(err) => return Err(Reply::text(500, "Internal Server Error", &err.to_string())),
    };
    let grid = library
        .grid(track_id)
        .map_err(|err| Reply::text(500, "Internal Server Error", &err.to_string()))?;
    let loudness = library
        .loudness(track_id)
        .map_err(|err| Reply::text(500, "Internal Server Error", &err.to_string()))?;
    let cues = library
        .cues(track_id)
        .map_err(|err| Reply::text(500, "Internal Server Error", &err.to_string()))?;
    let mut main = None;
    let mut hot = [None; 8];
    for cue in &cues {
        match cue.kind {
            CueKind::Main => main = Some(cue.position_frame),
            CueKind::Hot(slot) => {
                if let Some(place) = hot.get_mut(slot as usize) {
                    *place = Some(pad_of(cue));
                }
            }
            // Packed below. This arm keeps a new kind from disappearing here.
            CueKind::Memory => {}
        }
    }
    let memory = memory_frames(&cues);
    let needs_analysis = crate::analysis::needs_work(&library, track_id)
        .map_err(|err| Reply::text(500, "Internal Server Error", &err.to_string()))?;
    Ok(LookedUp {
        path,
        grid: grid.as_ref().and_then(engine_grid),
        loudness,
        main,
        hot,
        memory,
        needs_analysis,
    })
}

#[cfg(test)]
fn prepare(
    library: &Mutex<Library>,
    track_id: i64,
    ticket: LoadTicket,
) -> Result<(Prepared, PathBuf), Reply> {
    let looked = lookup(library, track_id)?;
    let audio = stream_file(&looked.path, ticket.clone())?;
    if !ticket.current() {
        return Err(replaced());
    }
    let path = looked.path.clone();
    Ok((
        Prepared {
            track_id,
            audio: Some(audio),
            grid: looked.grid,
            gain: 1.0,
            measured: true,
            main: looked.main,
            hot: looked.hot,
            memory: looked.memory,
        },
        path,
    ))
}

fn replaced() -> Reply {
    Reply::text(409, "Conflict", "a newer load replaced this one")
}

#[cfg(test)]
fn stream_file(path: &Path, ticket: LoadTicket) -> Result<dj_engine::Audio, Reply> {
    let file =
        File::open(path).map_err(|_| Reply::text(404, "Not Found", "the file is missing"))?;
    stream_opened(file, &ticket)
}

fn stream_opened(file: File, ticket: &LoadTicket) -> Result<dj_engine::Audio, Reply> {
    let asked = ticket.clone();
    match crate::stream(file, move || asked.current()) {
        _ if !ticket.current() => Err(replaced()),
        Ok(audio) => Ok(audio),
        Err(err) => Err(Reply::text(400, "Bad Request", &err.to_string())),
    }
}

/// The mapping file, or nothing after saying what is wrong with it.
fn controller_map() -> Option<dj_controllers::Map> {
    match dj_controllers::Map::parse(&crate::default_map()) {
        Ok(map) => Some(map),
        Err(err) => {
            eprintln!("{}: {err}", crate::DEFAULT_MAP);
            None
        }
    }
}

/// Write back what the decks `held` when the sound stopped.
fn remember(
    held: [Option<(i64, DeckCues)>; 2],
    loaded: &Mutex<[Option<OnDeck>; 2]>,
    db: &Path,
) {
    let Ok(loaded) = loaded.lock() else {
        return;
    };
    for (held, on_deck) in held.into_iter().zip(loaded.iter()) {
        let (Some((track, mut cues)), Some(on_deck)) = (held, on_deck) else {
            continue;
        };
        // A load that was still being answered is not in this list yet.
        if track == on_deck.track {
            on_deck.drop_auto_cue(&mut cues);
            crate::library::remember(&cues, db, &on_deck.path);
        }
    }
}

pub(crate) struct Reply {
    pub(crate) status: u16,
    reason: &'static str,
    content_type: &'static str,
    pub(crate) body: Vec<u8>,
    cors: Option<String>,
}

impl Reply {
    pub(crate) fn json(status: u16, reason: &'static str, body: Vec<u8>, cors: Option<String>) -> Self {
        Self {
            status,
            reason,
            content_type: "application/json",
            body,
            cors,
        }
    }

    pub(crate) fn text(status: u16, reason: &'static str, message: &str) -> Self {
        let body = serde_json::json!({ "error": message })
            .to_string()
            .into_bytes();
        Self::json(status, reason, body, None)
    }

    fn bytes(body: Vec<u8>, cors: Option<String>) -> Self {
        Self {
            status: 200,
            reason: "OK",
            content_type: "application/octet-stream",
            body,
            cors,
        }
    }
}

#[cfg(test)]
fn respond(library: &Library, request: &str) -> Reply {
    respond_with(library, &crate::pane::AnalysisView::default(), request)
}

fn respond_with(library: &Library, analysis: &crate::pane::AnalysisView, request: &str) -> Reply {
    let Some(first) = request.lines().next() else {
        return Reply::text(400, "Bad Request", "empty request");
    };
    let mut parts = first.split_whitespace();
    let Some(method) = parts.next() else {
        return Reply::text(400, "Bad Request", "no method");
    };
    let Some(target) = parts.next() else {
        return Reply::text(400, "Bad Request", "no path");
    };
    let origin = header(request, "origin");
    if let Some(origin) = origin.as_deref() {
        if !local_page(origin) {
            return Reply::text(403, "Forbidden", "that page cannot read the catalogue");
        }
    }
    if method == "OPTIONS" {
        return Reply {
            status: 204,
            reason: "No Content",
            content_type: "text/plain",
            body: Vec::new(),
            cors: origin,
        };
    }
    if method != "GET" {
        return Reply::text(
            405,
            "Method Not Allowed",
            "that call does not read the catalogue",
        );
    }
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    match route(library, analysis, path, query) {
        Err(reply) if reply.status == 403 => reply,
        Ok(reply) | Err(reply) => Reply {
            cors: origin,
            ..reply
        },
    }
}

fn route(
    library: &Library,
    analysis: &crate::pane::AnalysisView,
    path: &str,
    query: &str,
) -> Result<Reply, Reply> {
    let parsed = parse_query(query).map_err(|err| Reply::text(400, "Bad Request", err))?;
    if let Some(reply) = crate::pane::read(library, analysis, path, &parsed, query) {
        return Ok(reply);
    }
    if path == "/api/tracks" {
        let query = parse_query(query).map_err(|err| Reply::text(400, "Bad Request", err))?;
        let hits = library
            .browse(&query)
            .map_err(|err| Reply::text(500, "Internal Server Error", &err.to_string()))?;
        let rows: Vec<TrackRow> = hits.into_iter().map(TrackRow::from).collect();
        let body = serde_json::to_vec(&rows)
            .map_err(|err| Reply::text(500, "Internal Server Error", &err.to_string()))?;
        return Ok(Reply::json(200, "OK", body, None));
    }
    if path == "/api/playlists" {
        return playlist_names(library);
    }
    if let Some(id) = playlist_tracks_id(path) {
        let query = parse_query(query).map_err(|err| Reply::text(400, "Bad Request", err))?;
        return playlist_track_rows(library, id, &query);
    }
    let Some(rest) = path.strip_prefix("/api/tracks/") else {
        return Err(Reply::text(404, "Not Found", "unknown path"));
    };
    let (id, waveform) = match rest.split_once('/') {
        Some((id, "waveform")) if !id.is_empty() && !id.contains('/') => (id, true),
        Some(_) => return Err(Reply::text(404, "Not Found", "unknown path")),
        None => (rest, false),
    };
    let id: i64 = id
        .parse()
        .map_err(|_| Reply::text(404, "Not Found", "unknown track"))?;
    if waveform {
        let track = library
            .track(id)
            .map_err(|err| Reply::text(500, "Internal Server Error", &err.to_string()))?
            .ok_or_else(|| Reply::text(404, "Not Found", "unknown track"))?;
        return Ok(Reply::bytes(track.waveform, None));
    }
    let view = track_view(library, id)?;
    let body = serde_json::to_vec(&view)
        .map_err(|err| Reply::text(500, "Internal Server Error", &err.to_string()))?;
    Ok(Reply::json(200, "OK", body, None))
}

#[derive(Deserialize)]
struct NameRequest {
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MembershipRequest {
    track_id: i64,
}

#[derive(Serialize)]
struct PlaylistName {
    id: i64,
    name: String,
}

enum PlaylistPath {
    Collection,
    One(i64),
    Tracks(i64),
    Member(i64, i64),
}

fn playlist_names(library: &Library) -> Result<Reply, Reply> {
    let rows = library
        .playlists()
        .map_err(|err| Reply::text(500, "Internal Server Error", &err.to_string()))?;
    let body = serde_json::to_vec(
        &rows
            .into_iter()
            .map(|playlist| PlaylistName {
                id: playlist.id,
                name: playlist.name,
            })
            .collect::<Vec<_>>(),
    )
    .map_err(|err| Reply::text(500, "Internal Server Error", &err.to_string()))?;
    Ok(Reply::json(200, "OK", body, None))
}

fn playlist_track_rows(library: &Library, id: i64, query: &Query) -> Result<Reply, Reply> {
    let hits = library
        .browse_playlist(id, query)
        .map_err(playlist_failure)?;
    let rows: Vec<TrackRow> = hits.into_iter().map(TrackRow::from).collect();
    let body = serde_json::to_vec(&rows)
        .map_err(|err| Reply::text(500, "Internal Server Error", &err.to_string()))?;
    Ok(Reply::json(200, "OK", body, None))
}

/// `/api/playlists/{id}` is the track list. Nested paths are edits, not reads.
fn playlist_tracks_id(path: &str) -> Option<i64> {
    let rest = path.strip_prefix("/api/playlists/")?;
    if rest.is_empty() || rest.contains('/') {
        return None;
    }
    rest.parse().ok()
}

fn playlist_path(path: &str) -> Option<PlaylistPath> {
    let rest = path.strip_prefix("/api/playlists")?;
    if rest.is_empty() {
        return Some(PlaylistPath::Collection);
    }
    let rest = rest.strip_prefix('/')?;
    let (id, tail) = match rest.split_once('/') {
        Some((id, tail)) => (id, Some(tail)),
        None => (rest, None),
    };
    let id: i64 = id.parse().ok()?;
    let Some(tail) = tail else {
        return Some(PlaylistPath::One(id));
    };
    if tail == "tracks" {
        return Some(PlaylistPath::Tracks(id));
    }
    let track = tail.strip_prefix("tracks/")?;
    if track.is_empty() || track.contains('/') {
        return None;
    }
    Some(PlaylistPath::Member(id, track.parse().ok()?))
}

fn edit_playlist(library: &mut Library, request: &str, body: &[u8]) -> Reply {
    let Some(target) = request_target(request) else {
        return Reply::text(400, "Bad Request", "no path");
    };
    let path = target.split('?').next().unwrap_or(target);
    let Some(route) = playlist_path(path) else {
        return Reply::text(404, "Not Found", "unknown path");
    };
    match (request_method(request), route) {
        (Some("POST"), PlaylistPath::Collection) => create_named(library, body),
        (Some("POST"), PlaylistPath::Tracks(id)) => add_member(library, id, body),
        (Some("DELETE"), PlaylistPath::One(id)) => match library.delete_playlist(id) {
            Ok(()) => json_body(200, "OK", &serde_json::json!({ "id": id })),
            Err(err) => playlist_failure(err),
        },
        (Some("DELETE"), PlaylistPath::Member(playlist, track)) => {
            match library.remove_from_playlist(playlist, track) {
                Ok(()) => json_body(
                    200,
                    "OK",
                    &serde_json::json!({ "playlistId": playlist, "trackId": track }),
                ),
                Err(err) => playlist_failure(err),
            }
        }
        _ => Reply::text(404, "Not Found", "unknown path"),
    }
}

fn create_named(library: &mut Library, body: &[u8]) -> Reply {
    let Ok(asked) = serde_json::from_slice::<NameRequest>(body) else {
        return Reply::text(400, "Bad Request", "a playlist needs a name");
    };
    match library.create_playlist(&asked.name) {
        Ok(id) => json_body(
            201,
            "Created",
            &serde_json::json!({ "id": id, "name": asked.name.trim() }),
        ),
        Err(err) => playlist_failure(err),
    }
}

fn add_member(library: &mut Library, playlist_id: i64, body: &[u8]) -> Reply {
    let Ok(asked) = serde_json::from_slice::<MembershipRequest>(body) else {
        return Reply::text(400, "Bad Request", "trackId is missing");
    };
    match library.add_to_playlist(playlist_id, asked.track_id) {
        Ok(()) => json_body(
            200,
            "OK",
            &serde_json::json!({ "playlistId": playlist_id, "trackId": asked.track_id }),
        ),
        Err(err) => playlist_failure(err),
    }
}

pub(crate) fn json_body(status: u16, reason: &'static str, value: &serde_json::Value) -> Reply {
    match serde_json::to_vec(value) {
        Ok(body) => Reply::json(status, reason, body, None),
        Err(err) => Reply::text(500, "Internal Server Error", &err.to_string()),
    }
}

fn playlist_failure(err: dj_library::Error) -> Reply {
    match err {
        dj_library::Error::UnknownPlaylist(_) | dj_library::Error::UnknownTrack(_) => {
            Reply::text(404, "Not Found", &err.to_string())
        }
        dj_library::Error::EmptyPlaylist => Reply::text(400, "Bad Request", &err.to_string()),
        dj_library::Error::DuplicatePlaylist => Reply::text(409, "Conflict", &err.to_string()),
        other => Reply::text(500, "Internal Server Error", &other.to_string()),
    }
}

fn track_view(library: &Library, id: i64) -> Result<TrackView, Reply> {
    let track = library
        .track(id)
        .map_err(|err| Reply::text(500, "Internal Server Error", &err.to_string()))?
        .ok_or_else(|| Reply::text(404, "Not Found", "unknown track"))?;
    let grid = library
        .grid(id)
        .map_err(|err| Reply::text(500, "Internal Server Error", &err.to_string()))?;
    let (bpm, origin_frame, mode) = match grid {
        Some(Grid::Fixed { bpm, origin_frame }) => (Some(bpm), Some(origin_frame), Some("fixed")),
        Some(Grid::Flexible { bpm, beats }) => (bpm, beats.first().copied(), Some("flexible")),
        None => (None, None, None),
    };
    let cues = library
        .cues(id)
        .map_err(|err| Reply::text(500, "Internal Server Error", &err.to_string()))?;
    let loops = library
        .loops(id)
        .map_err(|err| Reply::text(500, "Internal Server Error", &err.to_string()))?;
    let phrases = library
        .phrases(id)
        .map_err(|err| Reply::text(500, "Internal Server Error", &err.to_string()))?;
    let colour = library
        .colour(id)
        .map_err(|err| Reply::text(500, "Internal Server Error", &err.to_string()))?;
    let parts = track_parts(&track.waveform, track.sample_rate, bpm, origin_frame, mode);
    Ok(TrackView {
        id: track.id,
        title: track.title,
        artist: track.artist,
        album: track.album,
        colour,
        musical_key: track.musical_key,
        bpm,
        origin_frame,
        grid: mode,
        duration_frames: track.duration_frames,
        sample_rate: track.sample_rate,
        waveform_bytes: track.waveform.len(),
        cues: cues
            .into_iter()
            .map(|cue| CueView {
                kind: match cue.kind {
                    CueKind::Main => "main",
                    CueKind::Hot(_) => "hot",
                    CueKind::Memory => "memory",
                },
                slot: match cue.kind {
                    CueKind::Hot(slot) => Some(slot),
                    _ => None,
                },
                frame: cue.position_frame,
                end_frame: cue.end_frame,
                auto: cue.auto,
            })
            .collect(),
        loops: loops
            .into_iter()
            .map(|loop_| LoopView {
                start_frame: loop_.start_frame,
                end_frame: loop_.end_frame,
            })
            .collect(),
        parts,
        phrases: phrases
            .into_iter()
            .map(|phrase| PhraseView {
                kind: phrase.kind,
                start_frame: phrase.start_frame,
                end_frame: phrase.end_frame,
            })
            .collect(),
    })
}

/// Our own names for the parts of a track. They are worked out each time from
/// the stored picture and the grid, so they are never older than either. A
/// flexible grid has no tempo to count bars with.
fn track_parts(peaks: &[u8], rate: Option<u32>, bpm: Option<f64>, origin: Option<f64>, mode: Option<&str>) -> Vec<PartView> {
    let (Some(rate), Some(bpm), Some(origin), Some("fixed")) = (rate, bpm, origin, mode) else {
        return Vec::new();
    };
    let Some(wave) = dj_analyser::decode_waveform(peaks) else {
        return Vec::new();
    };
    dj_analyser::find_parts(&wave, rate, bpm, origin)
        .into_iter()
        .map(|part| PartView {
            kind: part.kind.name(),
            start_frame: part.start_frame,
            end_frame: part.end_frame,
        })
        .collect()
}

fn parse_query(query: &str) -> Result<Query, &'static str> {
    let mut text = None;
    let mut musical_key = None;
    let mut min_bpm = None;
    let mut max_bpm = None;
    let mut genre = None;
    let mut played = None;
    if query.is_empty() {
        return Ok(Query::default());
    }
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        let value = percent_decode(value);
        match name {
            "text" => text = Some(value),
            "key" => musical_key = blank_key(&value),
            "minBpm" | "min_bpm" => min_bpm = optional_bpm(&value)?,
            "maxBpm" | "max_bpm" => max_bpm = optional_bpm(&value)?,
            "genre" => genre = blank_key(&value),
            "played" => {
                played = match value.as_str() {
                    "true" => Some(true),
                    "false" => Some(false),
                    "" => None,
                    _ => return Err("played is true or false"),
                }
            }
            _ => {}
        }
    }
    Ok(Query {
        text,
        musical_key,
        min_bpm,
        max_bpm,
        genre,
        played,
    })
}

fn blank_key(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() {
        None
    } else {
        Some(value.to_string())
    }
}

fn optional_bpm(value: &str) -> Result<Option<f64>, &'static str> {
    let value = value.trim();
    if value.is_empty() {
        Ok(None)
    } else {
        parse_bpm(value).map(Some)
    }
}

fn parse_bpm(value: &str) -> Result<f64, &'static str> {
    if value.is_empty() {
        return Err("bpm is empty");
    }
    let bpm: f64 = value.parse().map_err(|_| "bpm is not a number")?;
    if !bpm.is_finite() {
        return Err("bpm is not a number");
    }
    Ok(bpm)
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => {
                out.push(b' ');
                index += 1;
            }
            b'%' if index + 2 < bytes.len() => {
                let hex = &value[index + 1..index + 3];
                if let Ok(byte) = u8::from_str_radix(hex, 16) {
                    out.push(byte);
                    index += 3;
                } else {
                    out.push(b'%');
                    index += 1;
                }
            }
            byte => {
                out.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn header(request: &str, name: &str) -> Option<String> {
    for line in request.lines().skip(1) {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        if key.eq_ignore_ascii_case(name) {
            return Some(value.trim().to_string());
        }
    }
    None
}

fn local_page(origin: &str) -> bool {
    if matches!(
        origin,
        "tauri://localhost" | "http://tauri.localhost" | "https://tauri.localhost"
    ) {
        return true;
    }
    let rest = origin
        .strip_prefix("http://127.0.0.1:")
        .or_else(|| origin.strip_prefix("http://localhost:"))
        .or_else(|| origin.strip_prefix("https://127.0.0.1:"))
        .or_else(|| origin.strip_prefix("https://localhost:"));
    let Some(rest) = rest else {
        return false;
    };
    let port = rest.split(['/', '?', '#']).next().unwrap_or("");
    !port.is_empty() && port.bytes().all(|byte| byte.is_ascii_digit())
}

fn write_reply(stream: &mut TcpStream, reply: &Reply) -> std::io::Result<()> {
    let mut head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n",
        reply.status,
        reply.reason,
        reply.content_type,
        reply.body.len()
    );
    if let Some(origin) = &reply.cors {
        head.push_str("Access-Control-Allow-Origin: ");
        head.push_str(origin);
        head.push_str(
            "\r\nAccess-Control-Allow-Methods: GET, POST, PATCH, DELETE, OPTIONS\r\nAccess-Control-Allow-Headers: Content-Type\r\nVary: Origin\r\n",
        );
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes())?;
    stream.write_all(&reply.body)?;
    finish(stream);
    Ok(())
}

/// Ends the reply and takes in what the other side still sends. Closing a
/// socket with unread input resets it, and a reset can lose the reply.
fn finish(stream: &mut TcpStream) {
    if stream.shutdown(Shutdown::Write).is_err() {
        return;
    }
    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
    let until = Instant::now() + Duration::from_secs(2);
    let mut rest = [0u8; 8192];
    while Instant::now() < until && matches!(stream.read(&mut rest), Ok(count) if count > 0) {}
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TrackRow {
    id: i64,
    title: String,
    artist: String,
    album: String,
    musical_key: Option<String>,
    bpm: Option<f64>,
    duration_seconds: Option<f64>,
}

impl From<dj_library::BrowseHit> for TrackRow {
    fn from(hit: dj_library::BrowseHit) -> Self {
        Self {
            id: hit.id,
            title: hit.title,
            artist: hit.artist,
            album: hit.album,
            musical_key: hit.musical_key,
            bpm: hit.bpm,
            duration_seconds: seconds(hit.duration_frames, hit.sample_rate),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TrackView {
    id: i64,
    title: String,
    artist: String,
    album: String,
    colour: Option<String>,
    musical_key: Option<String>,
    bpm: Option<f64>,
    origin_frame: Option<f64>,
    grid: Option<&'static str>,
    duration_frames: Option<i64>,
    sample_rate: Option<u32>,
    waveform_bytes: usize,
    cues: Vec<CueView>,
    loops: Vec<LoopView>,
    /// What our analyser hears, and below it what rekordbox named.
    parts: Vec<PartView>,
    phrases: Vec<PhraseView>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CueView {
    kind: &'static str,
    slot: Option<u8>,
    frame: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    end_frame: Option<f64>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    auto: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LoopView {
    start_frame: f64,
    end_frame: f64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PhraseView {
    kind: String,
    start_frame: f64,
    end_frame: f64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PartView {
    kind: &'static str,
    start_frame: f64,
    end_frame: f64,
}

fn seconds(frames: Option<i64>, rate: Option<u32>) -> Option<f64> {
    let (frames, rate) = (frames?, rate?);
    if rate == 0 {
        return None;
    }
    Some(frames as f64 / f64::from(rate))
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::{Ipv4Addr, SocketAddr, TcpStream};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use dj_library::{CueKind, Grid, Library, TrackDraft};

    use super::*;

    #[test]
    fn the_parts_follow_the_grid_and_need_no_store() {
        // 48 bars at 120 BPM, a kick at the start of each beat, and no lows
        // in bars 17 to 24.
        let slices = 48 * 400;
        let kick = |at: usize| (at % 100 < 20 && !(16 * 400..24 * 400).contains(&at)) as u8;
        let band = |on: u8, off: u8| (0..slices).map(|at| if kick(at) > 0 { on } else { off }).collect::<Vec<u8>>();
        let wave = dj_analyser::Waveform {
            slices_per_second: dj_analyser::SLICES_PER_SECOND,
            peak: band(200, 40),
            body: band(120, 30),
            low: band(200, 0),
            mid: band(100, 90),
            high: band(60, 50),
        };
        let dir = std::env::temp_dir().join(format!("dj-parts-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("parts.wav"), wav(&[1, 2, 3, 4])).unwrap();
        let mut library = Library::memory().unwrap();
        let root = library.add_root(&dir).unwrap();
        let draft = TrackDraft {
            title: "Parts",
            artist: "",
            album: "",
            duration_frames: Some(96 * 48_000),
            sample_rate: Some(48_000),
        };
        let id = library.import(root, "parts.wav", draft).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        library.set_waveform(id, &dj_analyser::encode_waveform(&wave)).unwrap();
        let mut parts = |grid: Option<Grid>| {
            if let Some(grid) = grid {
                library.set_grid(id, &grid).unwrap();
            }
            let view = track_view(&library, id).unwrap_or_else(|_| panic!("a view"));
            view.parts
                .iter()
                .map(|part| (part.kind, part.start_frame / 96_000.0, part.end_frame / 96_000.0))
                .collect::<Vec<_>>()
        };
        assert!(parts(None).is_empty(), "no grid, no bars");
        let fixed = |origin_frame| Grid::Fixed { bpm: 120.0, origin_frame };
        let there = [("groove", 0.0, 16.0), ("breakdown", 16.0, 24.0), ("groove", 24.0, 48.0)];
        assert_eq!(parts(Some(fixed(0.0))), there);
        let moved = parts(Some(fixed(96.0)));
        assert_eq!(moved[1].1, 16.001, "0.001 of a bar later, with the grid");
        let flexible = Grid::Flexible { bpm: Some(120.0), beats: vec![0.0, 24_000.0, 48_000.0] };
        assert!(parts(Some(flexible)).is_empty(), "there is no one tempo");
    }

    #[test]
    fn loading_a_track_carries_its_memory_cues() {
        let dir = std::env::temp_dir().join(format!("dj-memory-load-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join("marks.wav");
        std::fs::write(&file, wav(&[0, 0, 0, 0])).unwrap();
        let db = dir.join("library.sqlite");
        let id = {
            let mut library = Library::open(&db).unwrap();
            let root = library.add_root(&dir).unwrap();
            let id = library
                .import(
                    root,
                    "marks.wav",
                    TrackDraft {
                        title: "Marks",
                        artist: "Ada",
                        album: "",
                        duration_frames: Some(4),
                        sample_rate: Some(48_000),
                    },
                )
                .unwrap();
            library.set_cue(id, CueKind::Memory, 30.0).unwrap();
            library.set_cue(id, CueKind::Memory, 90.5).unwrap();
            library.save_loop(id, 4.0, 8.0).unwrap();
            id
        };
        let library = Mutex::new(Library::open(&db).unwrap());
        let ticket = Stage::new().accept(0).unwrap();
        let (prepared, _) = match prepare(&library, id, ticket) {
            Ok(loaded) => loaded,
            Err(reply) => panic!("load failed: {} {}", reply.status, reply.reason),
        };
        assert_eq!(prepared.memory[0], Some(30.0));
        assert_eq!(prepared.memory[1], Some(90.5));
        assert!(prepared.memory[2].is_none());
        let loops = library.lock().unwrap().loops(id).unwrap();
        assert_eq!(loops.len(), 1);
        assert_eq!(loops[0].start_frame, 4.0);
        assert_eq!(loops[0].end_frame, 8.0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn auto_cue_finds_the_first_sound_past_the_first_chunk() {
        let dir = std::env::temp_dir().join(format!("dj-auto-cue-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join("intro.wav");
        // 40 000 silent frames span more than two chunks. 1 000 of 32 768
        // is about -30 dBFS, well above -60.
        let mut samples = vec![0i16; 40_000];
        samples.extend(std::iter::repeat_n(1_000i16, 8_000));
        std::fs::write(&file, wav(&samples)).unwrap();
        let ticket = Stage::new().accept(0).unwrap();
        let audio = match stream_file(&file, ticket.clone()) {
            Ok(audio) => audio,
            Err(reply) => panic!("load failed: {}", reply.status),
        };
        assert_eq!(first_sound(&audio, &ticket, 0.001), Some(40_000.0));
        assert_eq!(first_sound(&audio, &ticket, 0.5), None, "nothing that loud");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_auto_cue_close_to_a_beat_moves_onto_it() {
        use dj_engine::BeatGrid;

        // 120 BPM at 48 kHz is 24 000 frames a beat. 50 ms is 2 400 frames.
        let grid = Some(BeatGrid {
            bpm: 120.0,
            origin: 1_255.0,
        });
        assert_eq!(onto_beat(1_105.0, grid, 48_000, 0.05), 1_255.0, "just before the beat");
        assert_eq!(onto_beat(26_000.0, grid, 48_000, 0.05), 25_255.0, "just after a later beat");
        assert_eq!(onto_beat(13_000.0, grid, 48_000, 0.05), 13_000.0, "between beats");
        assert_eq!(onto_beat(5_000.0, grid, 48_000, 0.05), 5_000.0, "too far from any beat");
        assert_eq!(onto_beat(1_105.0, None, 48_000, 0.05), 1_105.0, "no grid yet");
        let early = Some(BeatGrid {
            bpm: 120.0,
            origin: -1_000.0,
        });
        assert_eq!(onto_beat(200.0, early, 48_000, 0.05), 200.0, "a beat before the file");
        assert_eq!(onto_beat(1_105.0, grid, 48_000, 0.0), 1_105.0, "a snap of 0 is off");
    }

    #[test]
    fn an_untouched_auto_cue_is_not_written_back_and_a_moved_one_is() {
        use dj_engine::{CueSlot, Deck};

        let dir = std::env::temp_dir().join(format!("dj-auto-keep-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join("intro.wav");
        std::fs::write(&file, wav(&[0; 64])).unwrap();
        let db = dir.join("library.sqlite");
        let id = {
            let mut library = Library::open(&db).unwrap();
            let root = library.add_root(&dir).unwrap();
            library
                .import(
                    root,
                    "intro.wav",
                    TrackDraft {
                        title: "Intro",
                        artist: "Ada",
                        album: "",
                        duration_frames: Some(64),
                        sample_rate: Some(48_000),
                    },
                )
                .unwrap()
        };
        let main = |deck_main: f64, track: i64| {
            let mut deck = Deck::new();
            deck.load(dj_engine::Audio::from_frames(48_000, vec![[0.0, 0.0]; 64]));
            deck.restore_cue(CueSlot::Main, deck_main);
            let loaded = Mutex::new([
                Some(OnDeck {
                    track: id,
                    from: None,
                    path: file.clone(),
                    auto_cue: Some(12.0),
                }),
                None,
            ]);
            remember([Some((track, DeckCues::of(&deck))), None], &loaded, &db);
            let library = Library::open(&db).unwrap();
            let cues = library.cues(id).unwrap();
            cues.iter()
                .find(|cue| cue.kind == CueKind::Main)
                .map(|cue| cue.position_frame)
        };
        assert_eq!(main(12.0, id), None, "the auto cue stays a guess");
        assert_eq!(main(30.0, id + 1), None, "the cues of another track");
        assert_eq!(main(20.0, id), Some(20.0), "a cue the DJ set is kept");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_screen_reads_a_track_and_refuses_another_origin() {
        let dir = std::env::temp_dir().join(format!("dj-screen-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join("warm.wav");
        std::fs::write(&file, wav(&[1, 2, 3, 4])).unwrap();
        let db = dir.join("library.sqlite");
        let id = {
            let mut library = Library::open(&db).unwrap();
            let root = library.add_root(&dir).unwrap();
            let id = library
                .import(
                    root,
                    "warm.wav",
                    TrackDraft {
                        title: "Warm",
                        artist: "Ada",
                        album: "Night",
                        duration_frames: Some(96_000),
                        sample_rate: Some(48_000),
                    },
                )
                .unwrap();
            library
                .set_grid(
                    id,
                    &Grid::Fixed {
                        bpm: 128.0,
                        origin_frame: 100.0,
                    },
                )
                .unwrap();
            library.set_cue(id, CueKind::Main, 12.25).unwrap();
            library.set_waveform(id, &[0, 10, 255]).unwrap();
            id
        };
        let library = Library::open(&db).unwrap();
        let listed = respond(
            &library,
            "GET /api/tracks?text=ada HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
        );
        assert_eq!(listed.status, 200);
        let text = String::from_utf8(listed.body).unwrap();
        assert!(text.contains("Warm"), "{text}");
        assert!(text.contains("128"), "{text}");
        assert!(
            !text.contains("255"),
            "the list does not carry peaks: {text}"
        );

        let detail = respond(
            &library,
            &format!("GET /api/tracks/{id} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"),
        );
        assert_eq!(detail.status, 200);
        let text = String::from_utf8(detail.body).unwrap();
        assert!(text.contains("\"frame\":12.25"), "{text}");
        assert!(text.contains("\"originFrame\":100"), "{text}");

        let wave = respond(
            &library,
            &format!("GET /api/tracks/{id}/waveform HTTP/1.1\r\n\r\n"),
        );
        assert_eq!(wave.status, 200);
        assert_eq!(wave.body, vec![0, 10, 255]);

        assert!(text.contains("\"parts\":[]"), "a picture that cannot be read has no parts: {text}");

        let missing = respond(&library, "GET /api/tracks/999999 HTTP/1.1\r\n\r\n");
        assert_eq!(missing.status, 404);

        let foreign = respond(
            &library,
            "GET /api/tracks HTTP/1.1\r\nOrigin: https://evil.example\r\n\r\n",
        );
        assert_eq!(foreign.status, 403);
        assert!(foreign.cors.is_none());

        let local = respond(
            &library,
            "GET /api/tracks?text=nope HTTP/1.1\r\nOrigin: http://127.0.0.1:5173\r\n\r\n",
        );
        assert_eq!(local.status, 200);
        assert_eq!(local.cors.as_deref(), Some("http://127.0.0.1:5173"));

        let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).unwrap();
        let address = listener.local_addr().unwrap();
        let held = Arc::new(Mutex::new(library));
        thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            session(stream, Catalogue::one(held), None);
        });
        let mut client = TcpStream::connect(address).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        client
            .write_all(b"GET /api/tracks?text=Warm HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
            .unwrap();
        let mut received = Vec::new();
        client.read_to_end(&mut received).unwrap();
        let received = String::from_utf8(received).unwrap();
        assert!(received.starts_with("HTTP/1.1 200 OK"), "{received}");
        assert!(received.contains("Warm"), "{received}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_screen_creates_lists_and_removes_a_playlist_without_the_track() {
        let dir = std::env::temp_dir().join(format!("dj-playlists-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        std::fs::write(dir.join("one.wav"), wav(&[1, 2, 3, 4])).unwrap();
        std::fs::write(dir.join("two.wav"), wav(&[4, 3, 2, 1])).unwrap();
        let db = dir.join("library.sqlite");
        let (first, second) = {
            let mut library = Library::open(&db).unwrap();
            let root = library.add_root(&dir).unwrap();
            let first = library
                .import(
                    root,
                    "one.wav",
                    TrackDraft {
                        title: "One",
                        artist: "Ada",
                        album: "Night",
                        duration_frames: Some(96_000),
                        sample_rate: Some(48_000),
                    },
                )
                .unwrap();
            let second = library
                .import(
                    root,
                    "two.wav",
                    TrackDraft {
                        title: "Two",
                        artist: "Bea",
                        album: "",
                        duration_frames: Some(48_000),
                        sample_rate: Some(48_000),
                    },
                )
                .unwrap();
            library.set_cue(first, CueKind::Main, 12.25).unwrap();
            library.set_cue(first, CueKind::Memory, 40.0).unwrap();
            library.set_cue(second, CueKind::Hot(0), 8.0).unwrap();
            library
                .set_grid(
                    first,
                    &Grid::Fixed {
                        bpm: 128.0,
                        origin_frame: 0.0,
                    },
                )
                .unwrap();
            library.set_waveform(first, &[7, 8, 9]).unwrap();
            (first, second)
        };
        let library = Arc::new(Mutex::new(Library::open(&db).unwrap()));

        let created = {
            let mut library = library.lock().unwrap();
            edit_playlist(
                &mut library,
                "POST /api/playlists HTTP/1.1\r\n\r\n",
                br#"{"name":"  Friday night  "}"#,
            )
        };
        assert_eq!(
            created.status,
            201,
            "{}",
            String::from_utf8_lossy(&created.body)
        );
        let created_body: serde_json::Value = serde_json::from_slice(&created.body).unwrap();
        let friday = created_body["id"].as_i64().unwrap();
        assert_eq!(created_body["name"], "Friday night");

        let empty = {
            let mut library = library.lock().unwrap();
            edit_playlist(
                &mut library,
                "POST /api/playlists HTTP/1.1\r\n\r\n",
                br#"{"name":"   "}"#,
            )
        };
        assert_eq!(empty.status, 400);
        let duplicate = {
            let mut library = library.lock().unwrap();
            edit_playlist(
                &mut library,
                "POST /api/playlists HTTP/1.1\r\n\r\n",
                br#"{"name":"Friday night"}"#,
            )
        };
        assert_eq!(duplicate.status, 409);

        let names = respond(
            &library.lock().unwrap(),
            "GET /api/playlists HTTP/1.1\r\n\r\n",
        );
        assert_eq!(names.status, 200);
        let names: serde_json::Value = serde_json::from_slice(&names.body).unwrap();
        assert_eq!(names[0]["id"], friday);
        assert_eq!(names[0]["name"], "Friday night");

        for track in [second, first, second] {
            let added = {
                let mut library = library.lock().unwrap();
                edit_playlist(
                    &mut library,
                    &format!("POST /api/playlists/{friday}/tracks HTTP/1.1\r\n\r\n"),
                    format!(r#"{{"trackId":{track}}}"#).as_bytes(),
                )
            };
            assert_eq!(
                added.status,
                200,
                "{}",
                String::from_utf8_lossy(&added.body)
            );
        }
        let missing_track = {
            let mut library = library.lock().unwrap();
            edit_playlist(
                &mut library,
                &format!("POST /api/playlists/{friday}/tracks HTTP/1.1\r\n\r\n"),
                br#"{"trackId":999999}"#,
            )
        };
        assert_eq!(missing_track.status, 404);

        let listed = respond(
            &library.lock().unwrap(),
            &format!("GET /api/playlists/{friday} HTTP/1.1\r\n\r\n"),
        );
        assert_eq!(listed.status, 200);
        let listed: Vec<serde_json::Value> = serde_json::from_slice(&listed.body).unwrap();
        assert_eq!(listed.len(), 3, "a playlist can hold a track twice");
        assert_eq!(listed[0]["id"], second);
        assert_eq!(listed[0]["title"], "Two");
        assert_eq!(listed[1]["id"], first);
        assert_eq!(listed[1]["bpm"], 128.0);
        assert_eq!(listed[2]["id"], second);
        assert_ne!(listed[0]["entryId"], listed[2]["entryId"]);
        for key in ["album", "artist", "bpm", "durationSeconds", "id", "musicalKey", "title", "played", "analysis"] {
            assert!(listed[1].get(key).is_some(), "row has {key}");
        }

        let removed = {
            let mut library = library.lock().unwrap();
            edit_playlist(
                &mut library,
                &format!("DELETE /api/playlists/{friday}/tracks/{second} HTTP/1.1\r\n\r\n"),
                b"",
            )
        };
        assert_eq!(removed.status, 200);
        let listed = respond(
            &library.lock().unwrap(),
            &format!("GET /api/playlists/{friday} HTTP/1.1\r\n\r\n"),
        );
        let listed: Vec<serde_json::Value> = serde_json::from_slice(&listed.body).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0]["id"], first);

        let catalogue = respond(&library.lock().unwrap(), "GET /api/tracks HTTP/1.1\r\n\r\n");
        let catalogue_text = String::from_utf8(catalogue.body).unwrap();
        assert!(catalogue_text.contains("One"), "{catalogue_text}");
        assert!(catalogue_text.contains("Two"), "{catalogue_text}");
        let second_view = respond(
            &library.lock().unwrap(),
            &format!("GET /api/tracks/{second} HTTP/1.1\r\n\r\n"),
        );
        let second_view = String::from_utf8(second_view.body).unwrap();
        assert!(second_view.contains("\"kind\":\"hot\""), "{second_view}");
        assert!(second_view.contains("\"frame\":8.0"), "{second_view}");

        let deleted = {
            let mut library = library.lock().unwrap();
            edit_playlist(
                &mut library,
                &format!("DELETE /api/playlists/{friday} HTTP/1.1\r\n\r\n"),
                b"",
            )
        };
        assert_eq!(deleted.status, 200);
        let names = respond(
            &library.lock().unwrap(),
            "GET /api/playlists HTTP/1.1\r\n\r\n",
        );
        let names = String::from_utf8(names.body).unwrap();
        assert_eq!(names, "[]");
        let gone = respond(
            &library.lock().unwrap(),
            &format!("GET /api/playlists/{friday} HTTP/1.1\r\n\r\n"),
        );
        assert_eq!(gone.status, 404);

        let kept = respond(
            &library.lock().unwrap(),
            &format!("GET /api/tracks/{first} HTTP/1.1\r\n\r\n"),
        );
        assert_eq!(kept.status, 200);
        let kept = String::from_utf8(kept.body).unwrap();
        assert!(kept.contains("\"frame\":12.25"), "{kept}");
        assert!(kept.contains("\"kind\":\"memory\""), "{kept}");
        assert!(kept.contains("\"frame\":40.0"), "{kept}");
        let catalogue = respond(&library.lock().unwrap(), "GET /api/tracks HTTP/1.1\r\n\r\n");
        assert_eq!(catalogue.status, 200);
        let catalogue = String::from_utf8(catalogue.body).unwrap();
        assert!(
            catalogue.contains("One") && catalogue.contains("Two"),
            "{catalogue}"
        );

        let foreign = write_catalogue(
            &library,
            None,
            "POST /api/playlists HTTP/1.1\r\nOrigin: https://evil.example\r\n\r\n",
            br#"{"name":"Nope"}"#,
        );
        assert_eq!(foreign.status, 403);
        assert!(foreign.cors.is_none());

        let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).unwrap();
        let address = listener.local_addr().unwrap();
        let held = Arc::clone(&library);
        thread::spawn(move || {
            for _ in 0..3 {
                let (stream, _) = listener.accept().unwrap();
                session(stream, Catalogue::one(Arc::clone(&held)), None);
            }
        });
        let options = exchange(
            address,
            b"OPTIONS /api/playlists HTTP/1.1\r\nOrigin: http://127.0.0.1:5173\r\n\r\n",
        );
        assert!(options.starts_with("HTTP/1.1 204"), "{options}");
        assert!(
            options.contains("Access-Control-Allow-Methods: GET, POST, PATCH, DELETE, OPTIONS"),
            "{options}"
        );
        let live = br#"{"name":"Live"}"#;
        let request = format!(
            "POST /api/playlists HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
            live.len(),
            std::str::from_utf8(live).unwrap()
        );
        let created = exchange(address, request.as_bytes());
        assert!(created.starts_with("HTTP/1.1 201 Created"), "{created}");
        assert!(created.contains("Live"), "{created}");
        let live_id =
            serde_json::from_str::<serde_json::Value>(created.split("\r\n\r\n").nth(1).unwrap())
                .unwrap()["id"]
                .as_i64()
                .unwrap();
        let removed = exchange(
            address,
            format!("DELETE /api/playlists/{live_id} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
                .as_bytes(),
        );
        assert!(removed.starts_with("HTTP/1.1 200 OK"), "{removed}");
        let names = respond(
            &library.lock().unwrap(),
            "GET /api/playlists HTTP/1.1\r\n\r\n",
        );
        assert_eq!(String::from_utf8(names.body).unwrap(), "[]");
        let kept = respond(
            &library.lock().unwrap(),
            &format!("GET /api/tracks/{first} HTTP/1.1\r\n\r\n"),
        );
        let kept = String::from_utf8(kept.body).unwrap();
        assert!(kept.contains("\"frame\":12.25"), "{kept}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_screen_filters_by_key_and_tempo_on_the_list_and_a_playlist() {
        let dir = std::env::temp_dir().join(format!("dj-filter-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        std::fs::write(dir.join("warm.wav"), wav(&[1, 2, 3, 4])).unwrap();
        std::fs::write(dir.join("cold.wav"), wav(&[4, 3, 2, 1])).unwrap();
        std::fs::write(dir.join("other.wav"), wav(&[1, 0, 1, 0])).unwrap();
        let db = dir.join("library.sqlite");
        let (warm, cold, other, friday) = {
            let mut library = Library::open(&db).unwrap();
            let root = library.add_root(&dir).unwrap();
            let warm = library
                .import(
                    root,
                    "warm.wav",
                    TrackDraft {
                        title: "Warm night",
                        artist: "Ada",
                        album: "",
                        duration_frames: Some(96_000),
                        sample_rate: Some(48_000),
                    },
                )
                .unwrap();
            let cold = library
                .import(
                    root,
                    "cold.wav",
                    TrackDraft {
                        title: "Cold night",
                        artist: "Bea",
                        album: "",
                        duration_frames: Some(48_000),
                        sample_rate: Some(48_000),
                    },
                )
                .unwrap();
            let other = library
                .import(
                    root,
                    "other.wav",
                    TrackDraft {
                        title: "Other",
                        artist: "Cy",
                        album: "",
                        duration_frames: Some(48_000),
                        sample_rate: Some(48_000),
                    },
                )
                .unwrap();
            library.set_key(warm, Some("Am")).unwrap();
            library.set_key(cold, Some("Am")).unwrap();
            library.set_key(other, Some("F#m")).unwrap();
            library
                .set_grid(
                    warm,
                    &Grid::Fixed {
                        bpm: 96.0,
                        origin_frame: 0.0,
                    },
                )
                .unwrap();
            library
                .set_grid(
                    cold,
                    &Grid::Fixed {
                        bpm: 140.0,
                        origin_frame: 0.0,
                    },
                )
                .unwrap();
            library
                .set_grid(
                    other,
                    &Grid::Fixed {
                        bpm: 100.0,
                        origin_frame: 0.0,
                    },
                )
                .unwrap();
            let friday = library.create_playlist("Friday").unwrap();
            library.add_to_playlist(friday, cold).unwrap();
            library.add_to_playlist(friday, warm).unwrap();
            library.add_to_playlist(friday, other).unwrap();
            (warm, cold, other, friday)
        };
        let library = Library::open(&db).unwrap();
        let ids = |body: &[u8]| -> Vec<i64> {
            let rows: Vec<serde_json::Value> = serde_json::from_slice(body).unwrap();
            rows.iter().map(|row| row["id"].as_i64().unwrap()).collect()
        };

        let matched = respond(
            &library,
            "GET /api/tracks?text=night&key=Am&minBpm=96&maxBpm=120 HTTP/1.1\r\n\r\n",
        );
        assert_eq!(matched.status, 200);
        assert_eq!(ids(&matched.body), vec![warm]);

        let range = respond(
            &library,
            "GET /api/tracks?key=Am&min_bpm=96&max_bpm=120 HTTP/1.1\r\n\r\n",
        );
        assert_eq!(ids(&range.body), vec![warm]);

        let listed = respond(
            &library,
            &format!("GET /api/playlists/{friday}?key=Am&minBpm=96&maxBpm=120 HTTP/1.1\r\n\r\n"),
        );
        assert_eq!(listed.status, 200);
        assert_eq!(ids(&listed.body), vec![warm]);

        let catalogue = respond(
            &library,
            "GET /api/tracks?key=&minBpm=&maxBpm= HTTP/1.1\r\n\r\n",
        );
        assert_eq!(catalogue.status, 200);
        assert_eq!(ids(&catalogue.body), vec![warm, cold, other]);
        let playlist = respond(
            &library,
            &format!("GET /api/playlists/{friday}?key=&minBpm=&maxBpm= HTTP/1.1\r\n\r\n"),
        );
        assert_eq!(playlist.status, 200);
        assert_eq!(ids(&playlist.body), vec![cold, warm, other]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A host that accepts the way [`serve`] does, from a listener that does
    /// not block, with one track whose waveform is `peaks`.
    fn with_waveform_host(name: &str, peaks: &[u8], check: impl FnOnce(SocketAddr, i64)) {
        let dir = std::env::temp_dir().join(format!("dj-{name}-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        std::fs::write(dir.join("warm.wav"), wav(&[1, 2, 3, 4])).unwrap();
        let mut library = Library::open(dir.join("library.sqlite")).unwrap();
        let root = library.add_root(&dir).unwrap();
        let draft = TrackDraft {
            title: "Warm",
            artist: "Ada",
            album: "",
            duration_frames: Some(4),
            sample_rate: Some(48_000),
        };
        let id = library.import(root, "warm.wav", draft).unwrap();
        library.set_waveform(id, peaks).unwrap();
        let catalogue = Catalogue::one(Arc::new(Mutex::new(library)));
        let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let accepting = {
            let stop = Arc::clone(&stop);
            thread::spawn(move || {
                while !stop.load(Ordering::Acquire) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let catalogue = catalogue.clone();
                            thread::spawn(move || session(stream, catalogue, None));
                        }
                        Err(_) => thread::sleep(Duration::from_millis(1)),
                    }
                }
            })
        };
        check(address, id);
        stop.store(true, Ordering::Release);
        let _ = accepting.join();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Asks for a waveform, with a pause between connecting and asking and
    /// another before reading. The answer is the body.
    fn waveform(address: SocketAddr, id: i64, ask: Duration, read: Duration) -> Result<Vec<u8>, String> {
        let mut client = TcpStream::connect(address).map_err(|err| err.to_string())?;
        client.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        thread::sleep(ask);
        client
            .write_all(format!("GET /api/tracks/{id}/waveform HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").as_bytes())
            .map_err(|err| err.to_string())?;
        thread::sleep(read);
        let mut received = Vec::new();
        client.read_to_end(&mut received).map_err(|err| err.to_string())?;
        if !received.starts_with(b"HTTP/1.1 200 OK") {
            return Err(format!("{} bytes and no status", received.len()));
        }
        let head = received.windows(4).position(|bytes| bytes == b"\r\n\r\n").unwrap();
        Ok(received.split_off(head + 4))
    }

    #[test]
    fn a_request_that_comes_after_the_connection_is_answered() {
        with_waveform_host("late", &[0, 10, 255], |address, id| {
            let answer = waveform(address, id, Duration::from_millis(100), Duration::ZERO);
            assert_eq!(answer, Ok(vec![0, 10, 255]));
        });
    }

    #[test]
    fn a_long_reply_reaches_a_reader_that_starts_late() {
        let peaks = vec![7u8; 16 << 20];
        with_waveform_host("long", &peaks, |address, id| {
            let answer = waveform(address, id, Duration::ZERO, Duration::from_millis(200));
            assert_eq!(answer.map(|body| body.len()), Ok(peaks.len()));
        });
    }

    #[test]
    fn many_short_requests_are_all_answered() {
        let peaks = vec![7u8; 40_000];
        with_waveform_host("many", &peaks, |address, id| {
            let ask = || waveform(address, id, Duration::ZERO, Duration::ZERO).map(|body| body.len());
            for _ in 0..50 {
                assert_eq!(ask(), Ok(peaks.len()));
            }
            let answers: Vec<_> = thread::scope(|scope| {
                let asking: Vec<_> = (0..8)
                    .map(|_| scope.spawn(|| (0..25).map(|_| ask()).collect::<Vec<_>>()))
                    .collect();
                asking.into_iter().flat_map(|thread| thread.join().unwrap()).collect()
            });
            let failed: Vec<_> = answers.iter().filter(|answer| **answer != Ok(peaks.len())).collect();
            assert!(failed.is_empty(), "{} of {}: {failed:?}", failed.len(), answers.len());
        });
    }

    #[test]
    fn a_reply_survives_input_the_host_did_not_read() {
        with_waveform_host("unread", &[1], |address, _| {
            let mut client = TcpStream::connect(address).unwrap();
            client.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            // Longer than the host takes in for one request.
            let length = (4 << 20) + 50_000;
            let head = format!("POST /api/playlists HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: {length}\r\n\r\n");
            client.write_all(head.as_bytes()).unwrap();
            client.write_all(&vec![b'x'; length]).unwrap();
            thread::sleep(Duration::from_millis(200));
            let mut received = Vec::new();
            client.read_to_end(&mut received).unwrap();
            assert!(received.starts_with(b"HTTP/1.1 4"), "{} bytes", received.len());
        });
    }

    fn exchange(address: SocketAddr, request: &[u8]) -> String {
        let mut client = TcpStream::connect(address).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        client.write_all(request).unwrap();
        let mut received = Vec::new();
        client.read_to_end(&mut received).unwrap();
        String::from_utf8(received).unwrap()
    }

    #[test]
    fn a_load_moves_the_playhead_on_the_feed() {
        use std::sync::atomic::Ordering;

        use dj_engine::{Command, Engine};

        use crate::booth::service;
        use crate::output::Directed;

        let dir = std::env::temp_dir().join(format!("dj-live-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join("tone.wav");
        std::fs::write(&file, wav(&vec![0i16; 48_000])).unwrap();
        let db = dir.join("library.sqlite");
        let id = {
            let mut library = Library::open(&db).unwrap();
            let root = library.add_root(&dir).unwrap();
            let id = library
                .import(
                    root,
                    "tone.wav",
                    TrackDraft {
                        title: "Tone",
                        artist: "Ada",
                        album: "",
                        duration_frames: Some(48_000),
                        sample_rate: Some(48_000),
                    },
                )
                .unwrap();
            library
                .set_grid(
                    id,
                    &Grid::Fixed {
                        bpm: 120.0,
                        origin_frame: 0.0,
                    },
                )
                .unwrap();
            library.set_cue(id, CueKind::Main, 24.0).unwrap();
            id
        };

        let stage = Stage::new();
        let mut engine = Engine::new(48_000);
        let (producer, mut consumer) = RingBuffer::<Directed>::new(32);
        let producer = Arc::new(Mutex::new(producer));
        let stop = Arc::new(AtomicBool::new(false));
        let pumping = {
            let stage = Arc::clone(&stage);
            let stop = Arc::clone(&stop);
            thread::spawn(move || {
                let mut data = vec![0.0f32; 512];
                while !stop.load(Ordering::Acquire) {
                    service(&mut engine, &stage, &mut consumer, &mut data, 2);
                    thread::sleep(Duration::from_millis(1));
                }
            })
        };
        let clients = Arc::new(Mutex::new(Vec::new()));
        let library = Arc::new(Mutex::new(Library::open(&db).unwrap()));
        let desk = Arc::new(Desk::new(
            Arc::clone(&stage),
            Arc::clone(&library),
            Arc::clone(&producer),
        ));
        let publishing = {
            let stage = Arc::clone(&stage);
            let clients = Arc::clone(&clients);
            let stop = Arc::clone(&stop);
            let library = Arc::clone(&library);
            let desk = Arc::clone(&desk);
            thread::spawn(move || publish_loop(stage, clients, stop, library, 30.0, desk, Batch::idle()))
        };
        let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).unwrap();
        let address = listener.local_addr().unwrap();
        let accepting = {
            let library = Arc::clone(&library);
            let gate = Gate {
                stage: Arc::clone(&stage),
                clients: Arc::clone(&clients),
                desk: Arc::clone(&desk),
                batch: Batch::idle(),
                auto_cue: None,
                cue_snap: 0.0,
                loudness: -11.0,
                sticks: Arc::new(Sticks::new(None, Arc::clone(&library), Batch::idle(), |_| false)),
                stop: None,
            };
            let stop = Arc::clone(&stop);
            thread::spawn(move || {
                listener.set_nonblocking(true).unwrap();
                while !stop.load(Ordering::Acquire) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let catalogue = Catalogue::one(Arc::clone(&library));
                            let gate = gate.clone();
                            thread::spawn(move || session(stream, catalogue, Some(gate)));
                        }
                        Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(5));
                        }
                        Err(_) => break,
                    }
                }
            })
        };

        let mut live = TcpStream::connect(address).unwrap();
        live.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        live.write_all(
            b"GET /api/live HTTP/1.1\r\nHost: 127.0.0.1\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n",
        )
        .unwrap();
        let opened = read_head(&mut live);
        assert!(opened.contains("101"), "{opened}");
        assert!(opened.contains("s3pPLMBiTxaQ9kYGzzhZRbK+xOo="), "{opened}");

        let blocked = post(address, id, "https://evil.example");
        assert!(blocked.starts_with("HTTP/1.1 403"), "{blocked}");

        let loaded = post(address, id, "http://127.0.0.1:5173");
        assert!(loaded.starts_with("HTTP/1.1 200"), "{loaded}");
        assert!(loaded.contains(&format!("\"trackId\":{id}")), "{loaded}");
        assert!(loaded.contains("\"revision\":"), "{loaded}");

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut saw_track = false;
        while Instant::now() < deadline {
            let frame = String::from_utf8(read_frame(&mut live)).unwrap();
            if frame.contains(&format!("\"trackId\":{id}")) {
                saw_track = true;
                break;
            }
        }
        assert!(saw_track, "the feed did not name the loaded track");

        // The playlist it came from is on the feed as soon as the load is answered.
        let named = Instant::now() + Duration::from_secs(2);
        let mut saw_playlist = false;
        while !saw_playlist && Instant::now() < named {
            let frame = String::from_utf8(read_frame(&mut live)).unwrap();
            saw_playlist = frame.contains(r#""from":[{"entryId":9,"playlistId":5},null]"#);
        }
        assert!(saw_playlist, "the feed did not name the playlist");

        // The screen answers on the same socket.
        let edits = [
            format!(r#"{{"do":"grid","deck":0,"trackId":{id},"grid":{{"bpm":121.5,"origin":480}}}}"#),
            format!(
                r#"{{"do":"mark","deck":0,"trackId":{id},"mark":{{"kind":"hot","slot":2}},"frame":960,"endFrame":9600,"auto":true}}"#
            ),
            r#"{"do":"grid","deck":0,"trackId":999,"grid":null}"#.to_string(),
            r#"{"do":"tempoRange","range":0.16}"#.to_string(),
            "not a message".to_string(),
        ];
        for edit in &edits {
            live.write_all(&masked(edit)).unwrap();
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut seen = serde_json::Value::Null;
        while Instant::now() < deadline
            && (seen["tempoRange"] != 0.16 || seen["decks"][0]["cues"][1]["auto"] != true)
        {
            seen = serde_json::from_slice(&read_frame(&mut live)).unwrap();
        }
        assert_eq!(seen["tempoRange"], 0.16, "{seen}");
        assert_eq!(seen["decks"][0]["grid"]["bpm"], 121.5, "{seen}");
        assert_eq!(seen["decks"][0]["cues"][1]["endFrame"], 9600.0, "{seen}");
        while Instant::now() < deadline {
            let stored = library.lock().unwrap().cues(id).unwrap();
            if stored.iter().any(|cue| cue.auto) {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        {
            let library = library.lock().unwrap();
            let stored = library.cues(id).unwrap();
            let pad = stored.iter().find(|cue| cue.kind == CueKind::Hot(2)).unwrap();
            assert_eq!(
                (pad.position_frame, pad.end_frame, pad.auto),
                (960.0, Some(9600.0), true)
            );
            assert_eq!(
                library.grid(id).unwrap(),
                Some(Grid::Fixed {
                    bpm: 121.5,
                    origin_frame: 480.0
                })
            );
            assert_eq!(library.grid_analyser(id).unwrap(), None);
        }

        // A cue set on the controller is kept when the deck takes a new file.
        producer
            .lock()
            .unwrap()
            .push(Directed {
                deck: 0,
                command: Command::ToggleCue(dj_engine::CueSlot::Hot(6)),
            })
            .unwrap();
        // It is stored on its own, before anything else asks for it.
        let stored = |slot: u8| {
            let cues = library.lock().unwrap().cues(id).unwrap();
            cues.iter().any(|cue| cue.kind == CueKind::Hot(slot))
        };
        let deadline = Instant::now() + Duration::from_secs(2);
        while !stored(6) {
            assert!(Instant::now() < deadline, "the cue waits for another load");
            thread::sleep(Duration::from_millis(20));
        }
        let again = post(address, id, "http://127.0.0.1:5173");
        assert!(again.starts_with("HTTP/1.1 200"), "{again}");
        let kept = library.lock().unwrap().cues(id).unwrap();
        assert!(kept.iter().any(|cue| cue.kind == CueKind::Hot(6)), "{kept:?}");

        producer
            .lock()
            .unwrap()
            .push(Directed {
                deck: 0,
                command: Command::Play,
            })
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut moved = false;
        while Instant::now() < deadline {
            let frame = String::from_utf8(read_frame(&mut live)).unwrap();
            let Ok(value) = serde_json::from_str::<serde_json::Value>(&frame) else {
                continue;
            };
            let deck = &value["decks"][0];
            let position = deck["position"].as_f64().unwrap_or(0.0);
            if deck["playing"] == true && position > 100.0 {
                let speed = deck["speed"].as_f64().unwrap_or(0.0);
                assert!((speed - 48_000.0).abs() < 1.0, "speed {speed}");
                moved = true;
                break;
            }
        }
        assert!(moved, "the playhead did not move");

        // A deck that plays keeps its track, until the lock is switched off.
        // The fader is up at the start, so the screen cannot move the playhead.
        let refused = post(address, id, "http://127.0.0.1:5173");
        assert!(refused.starts_with("HTTP/1.1 423"), "{refused}");
        assert!(stage.playing(0), "a refused load stopped the deck");
        let mut until = |ready: &dyn Fn(&serde_json::Value) -> bool| {
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline {
                let value = serde_json::from_slice(&read_frame(&mut live)).unwrap();
                if ready(&value) {
                    return Some(value);
                }
            }
            None
        };
        let first = until(&|_| true).unwrap();
        assert_eq!(first["loadLock"], true);
        assert_eq!(first["decks"][0]["faderDown"], false);
        let push = |command| producer.lock().unwrap().push(Directed { deck: 0, command }).unwrap();
        let seek = |track: i64, frame: f64| {
            desk.hear(&format!(r#"{{"do":"seek","deck":0,"trackId":{track},"frame":{frame}}}"#));
        };
        push(Command::Pause);
        until(&|value| value["decks"][0]["playing"] == false).expect("a paused deck");
        seek(id, 30_000.0);
        // The deck menu works a deck without a controller, with the fader up.
        let ask = |rest: &str, track: i64| {
            desk.hear(&format!(r#"{{"deck":0,"trackId":{track},{rest}}}"#));
        };
        ask(r#""do":"seek","frame":10000,"chosen":true"#, id);
        until(&|value| value["decks"][0]["position"] == 10_000.0).expect("a chosen seek on a paused deck");
        ask(r#""do":"play","on":true"#, id + 1);
        ask(r#""do":"play","on":true"#, id);
        until(&|value| value["decks"][0]["playing"] == true).expect("play from the screen");
        ask(r#""do":"seek","frame":40000,"chosen":true"#, id);
        ask(r#""do":"play","on":false"#, id + 1);
        ask(r#""do":"play","on":false"#, id);
        let paused = until(&|value| value["decks"][0]["playing"] == false).expect("pause from the screen");
        assert!(paused["decks"][0]["position"].as_f64().unwrap() < 40_000.0, "a cut the room hears");
        push(Command::SetGain(0.0));
        let down = until(&|value| value["decks"][0]["faderDown"] == true).expect("a closed fader");
        assert_ne!(down["decks"][0]["position"], 30_000.0, "a seek with the fader up");
        seek(id + 1, 31_000.0);
        seek(id, 20_000.0);
        until(&|value| value["decks"][0]["position"] == 20_000.0).expect("a seek with the fader down");

        push(Command::Play);
        until(&|value| value["decks"][0]["playing"] == true).expect("a playing deck");
        desk.hear(r#"{"do":"loadLock","on":false}"#);
        let taken = post(address, id, "http://127.0.0.1:5173");
        assert!(taken.starts_with("HTTP/1.1 200"), "{taken}");

        stop.store(true, Ordering::Release);
        let _ = pumping.join();
        let _ = publishing.join();
        let _ = accepting.join();
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn post(address: SocketAddr, id: i64, origin: &str) -> String {
        let body = format!(r#"{{"trackId":{id},"from":{{"playlistId":5,"entryId":9}}}}"#);
        let mut stream = TcpStream::connect(address).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let request = format!(
            "POST /api/decks/0/load HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: {origin}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(request.as_bytes()).unwrap();
        let mut received = Vec::new();
        stream.read_to_end(&mut received).unwrap();
        String::from_utf8(received).unwrap()
    }

    /// A text frame as a browser sends it, masked.
    fn masked(text: &str) -> Vec<u8> {
        let mut frame = vec![0x81];
        if text.len() < 126 {
            frame.push(0x80 | text.len() as u8);
        } else {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(text.len() as u16).to_be_bytes());
        }
        let mask = [7u8, 21, 99, 200];
        frame.extend_from_slice(&mask);
        frame.extend(text.bytes().enumerate().map(|(at, byte)| byte ^ mask[at % 4]));
        frame
    }

    fn read_head(stream: &mut TcpStream) -> String {
        let mut buf = Vec::new();
        let mut byte = [0u8; 1];
        while !buf.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).unwrap();
            buf.push(byte[0]);
        }
        String::from_utf8(buf).unwrap()
    }

    fn read_frame(stream: &mut TcpStream) -> Vec<u8> {
        let mut head = [0u8; 2];
        stream.read_exact(&mut head).unwrap();
        let len = (head[1] & 0x7f) as usize;
        let len = if len == 126 {
            let mut extra = [0u8; 2];
            stream.read_exact(&mut extra).unwrap();
            u16::from_be_bytes(extra) as usize
        } else {
            len
        };
        let mut body = vec![0u8; len];
        stream.read_exact(&mut body).unwrap();
        body
    }

    fn wav(samples: &[i16]) -> Vec<u8> {
        let mut data = Vec::new();
        for sample in samples {
            data.extend(sample.to_le_bytes());
        }
        let mut fmt = Vec::new();
        fmt.extend(1u16.to_le_bytes());
        fmt.extend(1u16.to_le_bytes());
        fmt.extend(48_000u32.to_le_bytes());
        fmt.extend((48_000u32 * 2).to_le_bytes());
        fmt.extend(2u16.to_le_bytes());
        fmt.extend(16u16.to_le_bytes());
        let mut body = Vec::new();
        push(&mut body, b"fmt ", &fmt);
        push(&mut body, b"data", &data);
        let mut file = Vec::new();
        file.extend(b"RIFF");
        file.extend((body.len() as u32).to_le_bytes());
        file.extend(b"WAVE");
        file.extend(body);
        file
    }

    fn push(out: &mut Vec<u8>, id: &[u8; 4], payload: &[u8]) {
        out.extend(id);
        out.extend((payload.len() as u32).to_le_bytes());
        out.extend(payload);
    }
}
