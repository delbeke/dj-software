# Stack

Decisions for building the player described in [direction.md](direction.md). The reasons come from the engine research in [research/09-lessons.md](research/09-lessons.md).

## Licence

The project is released under MIT ([LICENSE](../LICENSE)). Every dependency must allow that: MIT, Apache-2.0, BSD, zlib, or MPL-2.0. MPL-2.0 is copyleft per file. We may depend on it, but changes to those files themselves stay MPL.

Not allowed, because they would make the combined program GPL or AGPL:

| Library | Why it is tempting | What we do instead |
|---|---|---|
| Rubber Band | High-quality time stretch | Our own phase vocoder |
| Ableton Link | Tempo and phase with other music software | Our own OSC show stream; Link only if Ableton grants a separate licence |
| libKeyFinder, aubio, Essentia | Key and beat detection | Our own DSP, then permissively licensed models |
| JUCE (AGPL edition) | Complete audio framework | The Rust libraries below |
| Mixxx, openDJ, their mappings | Working reference code | Read for ideas only; see [research](research/README.md) |

Check the licence of every new dependency when it is added. `cargo deny` can enforce the allow list in CI.

The Steinberg ASIO SDK is not GPL, but it cannot be redistributed in this repository. ASIO is an optional build feature that downloads the SDK on the build machine. The default Windows build uses WASAPI, which works with the DDJ-FLX4.

## Blocks

The player is a set of blocks. A block is defined by the messages it speaks, not by its code. Any block can be replaced by another implementation, in another language or on another machine, as long as it speaks the same messages.

| Block | Job | Example replacement |
|---|---|---|
| `engine` | Audio callback, decks, mixer, loops, key lock, sync, cues | Rarely replaced; it is the core |
| `library` | SQLite, search, playlists, cues and grids, REST/WebSocket API, waveform blobs | A shared library server for a venue |
| `analyser` | Beat grid, key, loudness, waveform peaks | A GPU or neural analyser in Python |
| `controllers` | MIDI and HID devices and mapping files (DDJ-FLX4 first) | A DIY controller, a tablet, a microcontroller over serial |
| `show` | Track info and timecode for lighting, over OSC | Art-Net/sACN, a lighting vendor's protocol |
| UI | The Tauri screen | Another layout, a phone, a second screen |
| `host` | Reads the config, starts the blocks, watches and restarts them | — |

The engine is not split further. Loops, key lock, sync, and cues touch the same audio buffer, so they stay inside one block and never wait on a message from another block.

```text
controllers ──control──▶ engine ──state, timecode──▶ show ──OSC──▶ lighting
                          │  ▲
                   state  │  │ track, grid, cues on load
                          ▼  │
    UI ──search, lists──▶ library ◀──results── analyser
    UI ◀──state───────── engine               ▲
                          library ──jobs───────┘
```

- The engine never opens SQLite. When a track is loaded it asks the library for the file, the grid, and the cues.
- The analyser takes jobs from the library and writes results back to it. It never touches the engine.
- The show block only listens to engine state. It cannot control playback.
- The audio callback stays inside the engine. No audio travels between blocks.

### In-process or external

The `host` runs each block one of two ways, chosen in the config file:

- **In-process (default).** Our own blocks are Rust crates. The host links them into one program and passes messages over internal queues. One executable starts, and it is easy to debug.
- **External.** A block in another language, or on another machine, runs as its own process. It connects to the host, says which block it is, and takes over that role. The messages are the same ones, sent over the network.

Rule of thumb: Rust blocks share the host process. A block in another language runs as its own process. C, C++, or Zig code can be linked in through a C interface when it has no runtime of its own. WebAssembly can run in-process in a sandbox (for example `wasmtime`), which makes it a good later fit for controller mapping scripts: a slow or broken script cannot stop the audio. Python is not embedded. It would add its runtime to every install, its global lock serialises Python threads, and a crash in a native extension would stop the music.

Controller input has a latency budget. A jog wheel needs updates every millisecond or so while scratching. Our built-in controller host runs in-process. An external controller should send jog and platter data over OSC/UDP, not over the WebSocket, because the WebSocket's TCP connection can hold a message back to resend a lost packet, which shows up as stutter.

### Handshake

Every block, in-process or external, starts with the same handshake: block name, protocol version, and capabilities. The host refuses a block with an incompatible protocol version instead of letting it half-work.

### Start order and failures

The host starts the library, then the engine and the analyser, then the controller host, the show block, and the UI.

A crashed analyser, show block, controller host, or UI is restarted without stopping playback. The engine keeps its current state; a restarted controller host gets the current values and re-lights the LEDs. An engine crash is a real failure. The engine is kept small so that stays rare.

## Our blocks: Rust

Rust has no garbage collector, so nothing pauses the audio callback, and ownership rules catch the "who frees this buffer" bugs that C++ engines document in comments. openDJ shows a complete DJ engine is practical in Rust. The other blocks we write ourselves are Rust too, so the default install is one executable plus the UI.

| Job | Crate | Licence |
|---|---|---|
| Sound devices: WASAPI, optional ASIO, CoreAudio, ALSA/JACK | `cpal` | Apache-2.0 |
| Decode MP3, FLAC, WAV, AAC, OGG | `symphonia` | MPL-2.0 |
| Wait-free queues between callback and workers | `rtrb` | MIT / Apache-2.0 |
| Time stretch for key lock, sample-rate conversion | Our own, on `rustfft` | MIT / Apache-2.0 |
| Library database | `rusqlite` (bundled SQLite) | MIT |
| Read and write the USB sticks of CDJ and XDJ players | `rekordcrate` | MPL-2.0 |
| The encryption of a OneLibrary, without OpenSSL | `aes`, `hmac`, `pbkdf2`, `sha2` | MIT / Apache-2.0 |
| Search that ignores accents: letters written as plain ASCII | `deunicode` | BSD-3-Clause |
| MIDI | `midir` | MIT |
| OSC show stream | `rosc` | MIT / Apache-2.0 |
| Control API | `tokio`, `axum` (WebSocket and HTTP) | MIT |
| Config file | `serde` + `toml` | MIT / Apache-2.0 |
| Neural beat grid (later) | `ort` (ONNX Runtime) | MIT / Apache-2.0 |
| Logging off the audio thread | `tracing` | MIT |

The stretcher is ours because the decks need things a streaming library does not offer: it reads the file around the playhead, so it adds no latency and follows a loop wrap, and it starts a cue on the exact frames of the recording. Its FFT work is the same for every 256 output frames, so there is no block boundary where one buffer pays for many ([research/03-pitch-lock.md](research/03-pitch-lock.md)). Signalsmith Stretch (MIT) is the yardstick to compare it with.

### Analyser: Python for research, Rust for shipping

Python has the best tools for trying analysis ideas (numpy, scipy, librosa, PyTorch), and most beat and key papers publish Python code. It is a poor thing to ship to DJs: a Python runtime plus numpy, and PyTorch for a model, adds hundreds of megabytes or more to every install, and environments break on Windows in ways a single executable does not.

So:

1. Research, compare, and train in Python, under `experiments/` in this repository.
2. Export finished neural models to ONNX.
3. The shipped analyser is Rust. It does the signal processing itself — an onset envelope, a dynamic-programming beat tracker, a chromagram key estimate — and runs ONNX models through `ort`. No Python at runtime.
4. Anyone can still run a Python analyser as an external block, for experiments or for a heavier model.

Published algorithms are fine to reimplement. Check the licence of every model before shipping it, including Beat This!. Watch for libraries whose code is permissive but whose pretrained models are not: madmom's models are non-commercial, and Essentia is AGPL.

### Crates in the workspace

| Crate | Responsibility |
|---|---|
| `engine` | Audio callback, decks, mixer, loops, stretch, sync. No sockets, no SQL, no files |
| `analyser` | Beat grid, key, loudness, waveform peaks. Runs on low-priority workers |
| `library` | SQLite schema, queries, playlists, migrations, the REST and blob API |
| `controllers` | MIDI and HID device matching and mapping files (DDJ-FLX4 first) |
| `show` | OSC show stream from engine state |
| `protocol` | Message types and the handshake, shared by every block and generated for the UI |
| `host` | The executable: config, starts blocks in-process or connects external ones, restarts them |

Each block crate depends on `protocol`, not on another block. Only `host` depends on all of them. That is what keeps a block replaceable.

`engine` must be testable with no sound card: render into a buffer, check the result. That is how both reference projects catch clicks, pitch errors, and sync drift. Each other block should be testable against a fake of the blocks it talks to, using the same `protocol` messages.

## UI: Tauri + TypeScript

The library table, search, and a clean modern look are much faster to build with web tools than with a native Rust toolkit, and the UI is only one client of the engine anyway.

| Part | Choice | Licence |
|---|---|---|
| Desktop shell | Tauri 2 (WebView2 on Windows, WebKit on macOS and Linux) | MIT / Apache-2.0 |
| Language | TypeScript | Apache-2.0 |
| UI framework | Svelte 5 | MIT |
| Waveforms | WebGL2 now; WebGPU when it is solid in every target web view | Browser API |
| Library table | Virtualised list in Svelte | MIT |
| Build | Vite | MIT |

Waveform peaks are fetched once per track as binary over HTTP and uploaded to the GPU. After that, only the playhead (position, speed, timestamp, roughly 60 times a second) crosses the socket. The UI extrapolates between updates, the way both reference projects do it ([research/04-waveforms.md](research/04-waveforms.md)).

The UI does not open the database or the sound card. If it needs something, the API gains it.

## Protocol

| Surface | Transport | Encoding | Direction |
|---|---|---|---|
| Control and state | WebSocket | JSON first; a binary encoding only if profiling asks for it | Both ways |
| Waveform and artwork blobs | HTTP | Binary | Engine to client |
| Show stream for lighting | OSC over UDP | OSC | Engine to listeners |
| Jog and platter from an external controller | OSC over UDP | OSC | Controller to engine |
| External block connection | WebSocket | Handshake, then the block's messages | Both ways |

Control binds to localhost by default. The show stream is off until the config turns it on. Message types are defined once in the `protocol` crate and generated for TypeScript, so the UI and the blocks cannot drift.

## Repository layout

```text
crates/        Rust workspace (engine, analyser, library, pioneer, controllers, show, protocol, host)
ui/            Tauri app and Svelte front end
mappings/      Controller mapping files we write ourselves (ddj-flx4 first)
experiments/   Python notebooks and scripts for analysis experiments; not shipped
docs/          Research, direction, this file
vendor/        Local reference clones, gitignored
```

## Toolchain

- Rust stable, `cargo fmt`, `cargo clippy`, `cargo test`, `cargo deny`
- Node LTS with pnpm for the UI
- Python with `uv` for `experiments/` only
- CI on GitHub: tests on Windows for every pull request, and an installer for a version tag. macOS and Linux later

## Open

- Whether the ASIO build ships as a separate download or a build flag only.
- Final binary encoding for the control API, if JSON is ever too slow. MessagePack and CBOR are both permissive.
- Whether WebGPU replaces WebGL2 for waveforms, once every target web view has it.
