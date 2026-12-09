# Roadmap

What is built and what is next. [direction.md](direction.md) says what the player is, and [stack.md](stack.md) says how it is built. This file is the order of work.

Tick an item when its commit is on `master`. Add a new item under the block it belongs to when it comes up, even in the middle of other work. An item that is not decided yet goes under **Later**, not into a block. A block is finished when every item in it is ticked or moved out.

## Order

1. [x] Two-deck engine
2. [x] DDJ-FLX4 mapping
3. [x] SQLite library
4. [ ] Screen
5. [ ] Lighting OSC feed
6. [ ] Loading and analysis that keep up with a real library (current)
7. [ ] The rest of the controller
8. [ ] Config file and control API
9. [ ] Waveform look

The rest of the screen, and the lighting feed, wait. A deck has to start before the whole file is read. Blocks 7–9 stay unfixed until that load is in.

## 1. Two-deck engine

- [x] The audio callback owns playback. Commands are `Copy`, queued, and applied at the start of the buffer
- [x] The engine renders into a caller's buffer and does not open a device
- [x] Two decks summed with an equal-power crossfader and a gain per deck
- [x] Tempo and pitch are separate numbers
- [x] Key lock with the overlap-add stretcher between 0.25× and 4×, bypassed at unity tempo
- [x] Loops wrap the read and crossfade the join
- [x] Loop in and loop out snap to the grid
- [x] Loop roll with slip returns to the unheard playhead
- [x] Beat jump
- [x] Main cue and eight hot cues at the exact playhead
- [x] Quantize, with a press in the second half of the division waiting for the next one
- [x] Sync seeks once on engage, then bends by at most 3%
- [x] A 140 BPM track following 70 stays at double-time
- [x] Start on the master's next cue
- [x] Nudge, jog, and scratch are three separate inputs
- [ ] A decoded chunk that is not ready yet plays as silence with a fade (needs streaming load, block 6)
- [ ] Choose the master deck from a control, not only from the engine API
- [ ] Arm start-on-next-cue from a control
- [x] Slip ghost published with the playhead
- [ ] Signalsmith stretch replaces the overlap-add once libclang builds on this machine

## 2. DDJ-FLX4 mapping

- [x] Mapping is a TOML file, and the engine does not mention the controller
- [x] Play, cue, sync, sync off, loop in, loop out, loop exit
- [x] Jog touch scratches, a free jog nudges
- [x] Tempo fader, 14-bit, Pioneer direction, ±8%
- [x] Channel faders and crossfader
- [x] Soft takeover, with the fast-sweep exception
- [x] Hot cue pads: set while paused, jump while playing
- [x] `dj-host listen` prints messages so a mapping can be read from the device

## 3. SQLite library

- [x] A track is the audio hash plus metadata. Retagging keeps it and a re-encode starts a new one
- [x] A location is a library root plus a relative path. Moving the music folder changes the root
- [x] `library scan` reads tags and skips a file whose size and modification time did not change
- [x] `library analyse` stores a fixed beat grid and a waveform picture
- [x] An old waveform picture is rewritten without measuring the tempo again
- [x] Grid and main and hot cues are put on the deck at load
- [x] Cue edits are written back when playback stops
- [x] Search by words, key, and tempo range
- [x] Playlists keep their order
- [ ] Remove locations whose file is gone, without losing the track's cues
- [ ] Save a loop from the deck back to the catalogue

## 4. Screen

- [x] The host serves the catalogue on localhost. The window does not open the database
- [x] Two stacked deck strips: facts on the left, the waveform on the right
- [x] Library list with search, virtualised
- [x] Keyboard: arrows move, Ctrl+1 and Ctrl+2 load a deck, double-click loads deck 1
- [x] Choosing a track loads it onto the deck in the host
- [x] The host publishes each deck's position and speed over a WebSocket
- [x] Playhead and elapsed time follow the deck, extrapolated and capped at 0.1 s
- [x] Beat grid, cues, and loops are marks on the overview
- [x] The overview draws a body level and a peak per slice
- [x] Check on the hardware that the FLX4 drives the decks in `dj-host screen`, and the strip follows
- [x] Tauri desktop shell, so the window is an app and not a browser tab
- [x] The window says when the host is not running, and reconnects
- [x] A zoomed waveform centred on the playhead, next to the overview
- [x] Draw the slip ghost
- [ ] Mark the cue that start-on-next-cue will fire
- [ ] Playlists in the library pane

## 5. Lighting OSC feed

- [ ] A `show` crate that only listens to engine state and cannot control playback
- [ ] The callback publishes a lock-free snapshot; a network thread sends it
- [ ] Off until the config turns it on
- [ ] Per deck: playing, tempo, effective BPM, key, position in seconds and beats
- [ ] Beat phase and bar phase in `[0, 1)`
- [ ] Active loop and the next cue ahead of the playhead
- [ ] Title, artist, and library id repeated in the stream
- [ ] An event when a deck loads a new track or a cue changes
- [ ] 30–50 messages a second
- [ ] An offline test: a click track at a known tempo gives the right beat phase

## 6. Loading and analysis that keep up with a real library

- [ ] Decode on a worker and publish chunks, so a deck starts before the whole file is read
- [ ] A newer load on the same deck wins over a load still decoding
- [ ] Speed up the beat-grid estimate enough for a full library
- [ ] The loaded track is analysed before the batch queue
- [ ] Batch analysis yields to a playing deck
- [ ] Musical key
- [ ] Loudness (EBU R128) and peak, stored for replay gain
- [ ] A partial waveform while a track is still being read
- [ ] Flexible grids from the analyser, and grid editing that writes back

## 7. The rest of the controller

- [ ] Audio goes to the FLX4 when it is plugged in: main on 1–2, headphones on 3–4
- [ ] Headphone cue per deck
- [ ] EQ and filter on the hardware knobs, with the crossover the waveform bands will use
- [ ] Browse knob and load buttons
- [ ] Pad modes: beat loop, beat jump, and the rest the hardware has
- [ ] LEDs follow the engine
- [ ] Key lock and quantize from the hardware

## 8. Config file and control API

- [ ] One config file with a default for every key
- [ ] Live controls win over the file for the rest of the session
- [ ] Control over a WebSocket: load, seek, cues, loops, tempo, quantize, library queries
- [ ] Message types defined once in `protocol` and generated for TypeScript
- [ ] Handshake with a protocol version, and a refusal for the wrong version
- [ ] An external block can take over a role
- [ ] A crashed analyser, show block, controller host, or UI restarts without stopping playback
- [ ] `cargo deny` installed and run before a commit that adds a dependency

## 9. Waveform look

- [ ] Three frequency bands in colour, from the same crossover as the EQ
- [ ] Real samples at high zoom
- [ ] Playhead latency compensation from the sound card's delay
- [ ] Align track mode: both tracks zoomed out, a gesture moves the grid

## Later

- Import from Rekordbox, Traktor, and Serato
- USB export
- Effects, stems, automix, recording
- Ableton Link, if Ableton grants a separate licence
- MIDI clock out
- More decks than two
- Phrase detection, so phrase quantize is longer than one bar
