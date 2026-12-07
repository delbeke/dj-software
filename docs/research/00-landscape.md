# Landscape

Clones: Mixxx `4abcd9b`, openDJ `ce6e6cc`. Both checked out 2026-12-07.

## What each project is for

**Mixxx** is a long-lived performance DJ application. The engine is a graph of small `EngineObject`s. Audio is streamed from disk through a chunk cache. Almost every behaviour (play, loop, cue, sync, jog) is a named control that skins and controllers share. The developer wiki ([Developer Guide](https://github.com/mixxxdj/mixxx/wiki/Developer-Guide)) is the map; the code is the authority when the wiki is stale. One example: the wiki describes batch analysis as pausing when playback starts. The code pauses batch analysis while a *loaded track's own analysis* is running (`Library::onPlayerManagerTrackAnalyzerProgress` in `src/library/library.cpp`).

**openDJ** is a 2026 Rust application that grew out of Mixxx's ideas and still speaks Mixxx's control names so Mixxx controller mappings work. The realtime mix is one type, `Engine`, in `crates/engine/src/engine.rs`. Tracks are decoded to memory in chunks while they already play. Waveforms are a GPU shader. Beat grids can be refined by a neural model (Beat This!) after a DSP first pass.

Use Mixxx when the question is "what are the failure modes of a feature that has been played in public for years?" Use openDJ when the question is "how would you split the same feature across a realtime callback, a loader thread, and a GPU, in one modern codebase?"

## Stack

| | Mixxx | openDJ |
|---|---|---|
| UI | Qt widgets + XML skins | Slint (`crates/ui`) |
| Audio devices | PortAudio, JACK | cpal (`crates/engine/src/output.rs`) |
| Decode | `SoundSource` per format, on a worker | Symphonia, whole file into chunked `f32` (`decode.rs`) |
| Time stretch | SoundTouch and Rubber Band, hot-swapped | Signalsmith Stretch, patched to spread FFT work (`third_party/signalsmith-stretch/OPENDJ.md`) |
| Beat detection | Queen Mary qm-dsp, or legacy SoundTouch BPM | DSP autocorrelation + Ellis tracker, then optional Beat This! ONNX |
| Key | Queen Mary key detector; optional KeyFinder | Chromagram (same QM profiles) or KeyNet |
| Waveform draw | CPU (and a shader path) from stored peaks | wgpu / WGSL (`crates/waveform`) |
| Controls | `ControlObject`, group + item | Same `[Group],key` names, lock-free atomics (`crates/control`) |
| Controllers | PortMidi, HID, USB bulk, JS | Mixxx XML + JS in QuickJS; own HID for some NI devices |
| Persistence | SQLite via Qt | SQLite (`crates/library`) plus a zlib analysis cache |

## Mixxx module map

Paths are under `vendor/mixxx/`.

| Area | Path | Role |
|---|---|---|
| OS callback | `src/soundio/soundmanager.cpp`, `sounddeviceportaudio.cpp` | Clock device runs the engine; other devices are FIFOs |
| Mix | `src/engine/enginemixer.cpp` | Channels, crossfader, main / booth / headphone, sidechain |
| Deck | `src/engine/channels/enginedeck.cpp` | Buffer, pregain, pre-fader effects, VU |
| Player | `src/engine/enginebuffer.cpp` | Rate, scaler choice, seeks, slip, playhead |
| Read-ahead | `src/engine/readaheadmanager.cpp` | Loop and cue triggers on the *source* stream |
| Cache | `src/engine/cachingreader/` | Worker decodes 8192-frame chunks; callback only hits RAM |
| Controls | `src/engine/controls/` | Loop, cue, key, rate, BPM, vinyl, clock |
| Scalers | `src/engine/bufferscalers/` | Linear, SoundTouch, Rubber Band |
| Sync | `src/engine/sync/` | Leader election, tempo, phase |
| Analysis | `src/analyzer/` | Beats, key, waveform, ReplayGain, silence |
| Waveform UI | `src/waveform/` | Renderers + `VisualPlayPosition` |
| Controllers | `src/controllers/`, `res/controllers/` | Manager, MIDI/HID, 164 shipped mappings |

The deck pipeline inside one callback, in order: `EngineBuffer` (decode, loop, resample, pitch) → `EnginePregain` → pre-fader effects → VU. The mixer then applies faders, the crossfader, and post-fader effects. Pregain is before effects on purpose: a paused deck's vinyl-style gain must not silence effect tails (`enginedeck.cpp`).

## openDJ crate map

Paths are under `vendor/opendj/crates/`. Descriptions match each crate's role in the tree we cloned.

| Crate | Role |
|---|---|
| `engine` | Decks, mixer, analysis, stretch, Link, decode. The callback is `output.rs` calling `Engine::process` |
| `control` | Named `[Group],key` values as lock-free atomics |
| `waveform` | GPU waveform. Does not compute the peaks; the engine does |
| `controllers` | MIDI and HID host that runs Mixxx mappings |
| `mapping` | Read Mixxx XML and openDJ's own mapping format |
| `script` | Short action lines (`loop 4`) that become Mixxx control names |
| `library` | Tracks, cues, grids, playlists |
| `ui` / `app` | Slint skin and the application that wires it to the engine |
| `separation` | Stems (fast and high-quality). Not required to understand the deck |
| `export` | Pioneer USB / Engine DJ export. Out of scope here |
| `plugins` | Library importers (Rekordbox, Traktor, and others). Out of scope here |

Inside `engine/src`, the files that matter for these notes:

| File | Role |
|---|---|
| `engine.rs` | Callback body. Module comment: nothing here allocates or locks |
| `engine/deck.rs` | Loop, cue, quantize, slip, beat loops, rolls |
| `output.rs` | Device callback, clock vs followers, xrun counts |
| `keyshift.rs` | Time stretch and loop wrap of the stretcher's read head |
| `decode.rs` / `track.rs` / `loader.rs` | Chunked in-memory audio, publish while decoding |
| `analysis.rs`, `beats.rs`, `gridfit.rs`, `beatthis.rs`, `key.rs`, `keynet.rs`, `loudness.rs` | Analysis |
| `visual.rs` | Playhead snapshot for the UI |
| `link.rs` | Ableton Link |
| `controls.rs` | Deck actions turned into control edges |
| `dsp.rs` | 3-band isolator used by both the mixer and the waveform colours |
| `looper.rs` | A live looper (record the mix), not the deck's beat loop |

`process.rs` in that crate starts helper programs. It is not the audio callback. The plan's first guess pointed at it; the clock path is `output.rs`.

## Two answers to "where does the audio live?"

Mixxx never puts a whole track on the callback. `CachingReader` serves an LRU of 8192-frame chunks (`cachingreaderchunk.h`). A cache miss becomes silence plus a fade-in on the next hit, and a worker is woken *after* the callback (`EngineWorkerScheduler::runWorkers`).

openDJ decodes the file into `Audio` chunks of 65536 frames (`track.rs`) and publishes each chunk with an atomic length. The deck can start before the file is finished; a chunk that is not ready yet reads as silence (`Audio::frame`). Random access (hot cue, scratch, loop) does not touch the disk and does not take a lock on the callback. Cost is about the size of a stereo float file: fine for club tracks, a different trade from a four-hour recording.

## Shared idea: one name for every knob

Both engines expose state as `[Group],item` doubles. A skin, a MIDI note, and a test all write `[Channel1],play` or `[Channel1],loop_in`. openDJ kept Mixxx's names (`crates/engine/src/controls.rs`) so a mapping file does not know which engine it is talking to.

That split — realtime engine on one side, everything else writing named controls — is the idea both codebases are built on. The rest of these notes are what those controls do inside one buffer.
