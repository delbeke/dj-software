//! The catalogue, on localhost, for the screen.
//!
//! The screen does not open the database. It asks this process. The bind
//! address has to be a loopback address, so a page on another machine cannot
//! read the library.

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use dj_controllers::{Output, Session};
use dj_engine::{decode, Command};
use dj_library::{CueKind, Error as LibraryError, Grid, Library, Query};
use rtrb::RingBuffer;
use serde::{Deserialize, Serialize};

use crate::booth::{Output as DeckOutput, Prepared, Stage};
use crate::library::{database_path, engine_grid, memory_frames};
use crate::midi::connect_first;
use crate::output::Directed;
use crate::ws::{accept_key, Client};
use crate::HostError;

pub const DEFAULT_PORT: u16 = 47321;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenOptions {
    pub db: PathBuf,
    pub port: u16,
    pub device: Option<String>,
    pub midi: bool,
}

#[derive(Clone)]
struct Gate {
    stage: Arc<Stage>,
    clients: Arc<Mutex<Vec<Client>>>,
    paths: Arc<Mutex<[Option<PathBuf>; 2]>>,
}

pub fn serve(options: &ScreenOptions) -> Result<(), HostError> {
    let bind = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), options.port);
    let library = Arc::new(Mutex::new(
        Library::open(&options.db).map_err(library_error)?,
    ));
    let stage = Stage::new();
    let (producer, consumer) = RingBuffer::<Directed>::new(1024);
    let stop = Arc::new(AtomicBool::new(false));
    let decks = DeckOutput::open(
        options.device.as_deref(),
        Arc::clone(&stage),
        consumer,
        Arc::clone(&stop),
    );
    let midi = if options.midi {
        attach_midi(producer, Arc::clone(&stage))
    } else {
        drop(producer);
        None
    };
    let clients = Arc::new(Mutex::new(Vec::new()));
    let paths = Arc::new(Mutex::new([None, None]));
    let publishing = {
        let stage = Arc::clone(&stage);
        let clients = Arc::clone(&clients);
        let stop = Arc::clone(&stop);
        thread::spawn(move || publish_loop(stage, clients, stop))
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
    while !stop.load(Ordering::Acquire) {
        match listener.accept() {
            Ok((stream, _)) => {
                let library = Arc::clone(&library);
                let gate = Gate {
                    stage: Arc::clone(&stage),
                    clients: Arc::clone(&clients),
                    paths: Arc::clone(&paths),
                };
                thread::spawn(move || session(stream, library, Some(gate)));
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
    drop(midi);
    let mirrors = decks.cues().clone();
    let xruns = decks.errors();
    drop(decks);
    let _ = publishing.join();
    remember(&mirrors, &paths, &options.db);
    if xruns > 0 {
        eprintln!("{xruns} audio callback error(s)");
    }
    Ok(())
}

pub fn parse_screen(args: &[String]) -> Result<ScreenOptions, HostError> {
    let mut db = None;
    let mut port = DEFAULT_PORT;
    let mut device = None;
    let mut midi = true;
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--db" => {
                db = Some(PathBuf::from(next_value(&mut rest, "--db")?));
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
            other => return Err(HostError::Usage(format!("unknown flag \"{other}\""))),
        }
    }
    Ok(ScreenOptions {
        db: database_path(db),
        port,
        device,
        midi,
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

fn session(mut stream: TcpStream, library: Arc<Mutex<Library>>, gate: Option<Gate>) {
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
    let reply = if request_method(&request) == Some("POST") {
        match &gate {
            Some(gate) => load_deck(&library, gate, &request, &body),
            None => Reply::text(503, "Service Unavailable", "the decks are not running"),
        }
    } else {
        match library.lock() {
            Ok(library) => respond(&library, &request),
            Err(_) => Reply::text(500, "Internal Server Error", "catalogue lock"),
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
                    let length = header(&head, "content-length")
                        .and_then(|text| text.parse::<usize>().ok())
                        .unwrap_or(0)
                        .min(8192);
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

fn publish_loop(stage: Arc<Stage>, clients: Arc<Mutex<Vec<Client>>>, stop: Arc<AtomicBool>) {
    while !stop.load(Ordering::Acquire) {
        stage.drain();
        let body = serde_json::to_string(&stage.snapshot()).unwrap_or_else(|_| "{}".into());
        if let Ok(mut clients) = clients.lock() {
            clients.retain_mut(|client| client.pump() && client.send_text(&body));
        }
        thread::sleep(Duration::from_millis(16));
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LoadRequest {
    track_id: i64,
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
    let prepared = match prepare(library, asked.track_id) {
        Ok(prepared) => prepared,
        Err(reply) => return cors(reply, origin),
    };
    let path = prepared.1.clone();
    gate.stage.offer(deck, prepared.0);
    let started = Instant::now();
    loop {
        if gate.stage.track(deck) == asked.track_id {
            let revision = gate.stage.revision();
            if gate.stage.track(deck) == asked.track_id {
                if let Ok(mut paths) = gate.paths.lock() {
                    paths[deck] = Some(path);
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

fn prepare(library: &Mutex<Library>, track_id: i64) -> Result<(Prepared, PathBuf), Reply> {
    let (path, grid, main, hot, memory) = {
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
                        *place = Some(cue.position_frame);
                    }
                }
                // Packed below. This arm keeps a new kind from disappearing here.
                CueKind::Memory => {}
            }
        }
        let memory = memory_frames(&cues);
        (path, grid.as_ref().and_then(engine_grid), main, hot, memory)
    };
    let bytes =
        std::fs::read(&path).map_err(|_| Reply::text(404, "Not Found", "the file is missing"))?;
    let audio = decode(&bytes).map_err(|err| Reply::text(400, "Bad Request", &err.to_string()))?;
    Ok((
        Prepared {
            track_id,
            audio,
            grid,
            main,
            hot,
            memory,
        },
        path,
    ))
}

fn attach_midi(
    mut producer: rtrb::Producer<Directed>,
    stage: Arc<Stage>,
) -> Option<midir::MidiInputConnection<()>> {
    let path = PathBuf::from("mappings/ddj-flx4.toml");
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) => {
            eprintln!("{}: {err}", path.display());
            return None;
        }
    };
    let map = match dj_controllers::Map::parse(&text) {
        Ok(map) => map,
        Err(err) => {
            eprintln!("{err}");
            return None;
        }
    };
    let query = map.port.clone();
    let mut session = Session::new(map);
    match connect_first(&query, move |_stamp, bytes, _| {
        let Some(message) = dj_controllers::parse_midi(bytes) else {
            return;
        };
        let outputs = session.handle(
            message,
            |deck| stage.playing(deck),
            |deck| stage.tempo(deck),
            |deck| stage.gain(deck),
            |deck| stage.headphone_cue(deck),
            stage.crossfader(),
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
    }) {
        Ok(connection) => {
            println!("{query}");
            Some(connection)
        }
        Err(err) => {
            eprintln!("{err}");
            None
        }
    }
}

fn remember(
    cues: &[Arc<crate::library::CueMirror>; 2],
    paths: &Mutex<[Option<PathBuf>; 2]>,
    db: &Path,
) {
    let Ok(paths) = paths.lock() else {
        return;
    };
    for (index, mirror) in cues.iter().enumerate() {
        let Some(path) = paths[index].as_ref() else {
            continue;
        };
        let Some(stored) = mirror.load() else {
            continue;
        };
        crate::library::remember(&stored, db, path);
    }
}

struct Reply {
    status: u16,
    reason: &'static str,
    content_type: &'static str,
    body: Vec<u8>,
    cors: Option<String>,
}

impl Reply {
    fn json(status: u16, reason: &'static str, body: Vec<u8>, cors: Option<String>) -> Self {
        Self {
            status,
            reason,
            content_type: "application/json",
            body,
            cors,
        }
    }

    fn text(status: u16, reason: &'static str, message: &str) -> Self {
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

fn respond(library: &Library, request: &str) -> Reply {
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
        return Reply::text(405, "Method Not Allowed", "the screen only reads");
    }
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    match route(library, path, query) {
        Err(reply) if reply.status == 403 => reply,
        Ok(reply) | Err(reply) => Reply {
            cors: origin,
            ..reply
        },
    }
}

fn route(library: &Library, path: &str, query: &str) -> Result<Reply, Reply> {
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
    Ok(TrackView {
        id: track.id,
        title: track.title,
        artist: track.artist,
        album: track.album,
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
            })
            .collect(),
        loops: loops
            .into_iter()
            .map(|loop_| LoopView {
                start_frame: loop_.start_frame,
                end_frame: loop_.end_frame,
            })
            .collect(),
    })
}

fn parse_query(query: &str) -> Result<Query, &'static str> {
    let mut text = None;
    let mut musical_key = None;
    let mut min_bpm = None;
    let mut max_bpm = None;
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
            "key" => musical_key = Some(value),
            "minBpm" | "min_bpm" => min_bpm = Some(parse_bpm(&value)?),
            "maxBpm" | "max_bpm" => max_bpm = Some(parse_bpm(&value)?),
            _ => {}
        }
    }
    Ok(Query {
        text,
        musical_key,
        min_bpm,
        max_bpm,
    })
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
            "\r\nAccess-Control-Allow-Methods: GET, POST, OPTIONS\r\nAccess-Control-Allow-Headers: Content-Type\r\nVary: Origin\r\n",
        );
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes())?;
    stream.write_all(&reply.body)?;
    Ok(())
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
    musical_key: Option<String>,
    bpm: Option<f64>,
    origin_frame: Option<f64>,
    grid: Option<&'static str>,
    duration_frames: Option<i64>,
    sample_rate: Option<u32>,
    waveform_bytes: usize,
    cues: Vec<CueView>,
    loops: Vec<LoopView>,
}

#[derive(Serialize)]
struct CueView {
    kind: &'static str,
    slot: Option<u8>,
    frame: f64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LoopView {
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
        let (prepared, _) = match prepare(&library, id) {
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
            session(stream, held, None);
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
        stage.set_output_rate(48_000);
        let mut engine = Engine::new(48_000);
        let (mut producer, mut consumer) = RingBuffer::<Directed>::new(32);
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
        let paths = Arc::new(Mutex::new([None, None]));
        let publishing = {
            let stage = Arc::clone(&stage);
            let clients = Arc::clone(&clients);
            let stop = Arc::clone(&stop);
            thread::spawn(move || publish_loop(stage, clients, stop))
        };
        let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).unwrap();
        let address = listener.local_addr().unwrap();
        let library = Arc::new(Mutex::new(Library::open(&db).unwrap()));
        let accepting = {
            let library = Arc::clone(&library);
            let gate = Gate {
                stage: Arc::clone(&stage),
                clients: Arc::clone(&clients),
                paths,
            };
            let stop = Arc::clone(&stop);
            thread::spawn(move || {
                listener.set_nonblocking(true).unwrap();
                while !stop.load(Ordering::Acquire) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let library = Arc::clone(&library);
                            let gate = gate.clone();
                            thread::spawn(move || session(stream, library, Some(gate)));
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

        producer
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

        stop.store(true, Ordering::Release);
        let _ = pumping.join();
        let _ = publishing.join();
        let _ = accepting.join();
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn post(address: SocketAddr, id: i64, origin: &str) -> String {
        let body = format!(r#"{{"trackId":{id}}}"#);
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
