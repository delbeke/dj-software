# Guidelines for agents

Pieter is the only developer. Read [docs/direction.md](docs/direction.md), [docs/stack.md](docs/stack.md), and [docs/research/09-lessons.md](docs/research/09-lessons.md) before changing the engine. Those files are the product and the evidence. Do not restate them into new docs unless asked.

## Starting the app

[scripts/start-app.ps1](scripts/start-app.ps1) starts the catalogue host and the desktop window. The host is `dj-host screen` at `http://127.0.0.1:47321`. The window is the Tauri app in `ui/`, and it loads Vite at `http://127.0.0.1:47322`, next to the host's port so it does not meet another project's Vite on the default 5173. Run that script when the app should be open. A part that is already running is left as it is. Ctrl+C in that part's window stops it.

[scripts/build-app.ps1](scripts/build-app.ps1) makes the release app, `app/DJ.exe`, which starts `dj-host.exe screen --app` beside it without a console and stops it over `POST /api/quit` when the window closes. Only a host started with `--app` accepts that call.

[scripts/build-installer.ps1](scripts/build-installer.ps1) makes the installer that other people download. For a new version, change the number in `ui/src-tauri/tauri.conf.json`, `ui/src-tauri/Cargo.toml`, `ui/package.json`, and the workspace `Cargo.toml`. Once that is on `master`, a tag such as `v0.1.0` makes GitHub test, build, and put the installer in a draft release. Pieter pushes the tag and publishes the draft. The workflows are in `.github/workflows`, and both name the Rust version to use.

The catalogue and `dj.toml` that are in use are in `DJ Library` in the music folder, not in the repository. To try something without touching them, pass `--db` and `--config`, or set `USERPROFILE` to a scratch folder for that one process.

The script starts Vite from `ui/` and launches Tauri with an empty `beforeDevCommand`. The command in `ui/src-tauri/tauri.conf.json` runs in `ui/src-tauri`, so it does not keep the dev server up and the window waits with a blank page.

## Saving work

Each roadmap block is its own branch from current `origin/master`. Push the branch and open a pull request. A review happens before it merges. Pieter is the only person who merges. `master` stays fast-forward only. Do not force-push anything already on GitHub.

The branch that does a roadmap block ticks the lines that commit finishes, in the same pull request. A line that still needs the hardware stays open.

A commit message is one or two sentences about why the change exists. `cargo test` and `cargo clippy --workspace --all-targets -- -D warnings` should be clean before an engine commit.

## Licence

The project is MIT. Dependencies must stay on the allow list in [docs/stack.md](docs/stack.md) and `deny.toml`: MIT, Apache-2.0, BSD, zlib, MPL-2.0. No GPL or AGPL dependency, including Rubber Band, Essentia, and JUCE's AGPL edition.

`vendor/mixxx` and `vendor/opendj` are GPL research clones. They are gitignored. Paraphrase mechanisms and cite paths. Do not copy their source, shaders, controller XML, or JavaScript mappings into this tree. Reading a MIDI message number from their mapping files is fine.

## Engine

`dj-engine` renders into a buffer the caller provides. It does not open a sound card, a socket, or SQLite. `dj-host` opens the device.

The audio callback is the only owner of playback:

- Apply queued `Command`s at the start of the buffer. Commands stay `Copy`.
- Do not allocate, lock, log, or send network traffic on the callback.
- A miss is silence, not a wait.

Tempo and pitch are different numbers. Key lock uses our own phase vocoder in `crates/engine/src/keylock.rs` when the tempo is away from 1 and inside 0.25×–4×. Unity tempo stays on the plain reader so a file plays back exactly; the stretcher hands back to it after a second at unity. Files are usually 44.1 kHz and the card 48 kHz, so test a pitch with two different rates. Render a real track with `cargo run --release -p dj-engine --example keylock_render` before and after a change to the stretcher, and listen to both.

Cues store the exact playhead. The one exception is a main or hot cue set within `deck.cue_snap_ms` of a beat, which is stored on that beat; auto cue uses the same snap. A mark placed from the settings strip is stored exactly where it was put. Quantize decides when a gesture fires, and a press in the second half of the division waits. Beat sync is one state for both decks, on, semi, or off, in `crates/engine/src/sync.rs`; read [direction.md](docs/direction.md#beat-sync) before changing it. Sync seeks once when a deck adapts, then bends by at most 3%, and a deck that plays is never moved by a load or a start. The host calls `Engine::loaded` after it puts a track on a deck. A 140 BPM track following 70 stays at double-time.

New behaviour needs an offline test: a sine for pitch and clicks, a loop that does not click, a late cue that does not seek early, sync that does not jump on every buffer.

## Library

A track is the audio hash and the metadata for those bytes. A location is a library root plus a relative path. Moving a music folder changes the root. A renamed file is found again by the hash. The hash covers the audio payload, so rewriting tags keeps the track and a re-encode starts a new one. Modification time can skip a rehash; it is not the identity.

The catalogue file is in write-ahead mode: while the host runs, recent edits sit in `dj-library.sqlite-wal` beside it. The host writes them back when it stops, so copy the file by hand with the host stopped, or copy all three files. `crates/host/src/backup.rs` makes a dated copy every day and before an upgrade, in `backups` beside it.

The host runs the analyser and writes the grid back. The library crate does not decode, and the analyser does not open the database. That batch estimate is too slow for a real library. Speed it up in a later pass, and do not block the library or the screen on it. The stored picture is a peak, a body level, and three band levels for each slice, not one peak for the whole section. The bands split where the EQ splits. An old picture can be rewritten without measuring the tempo again.

When a file under a library root is played, the host copies the stored grid and the main and hot cues onto the deck before the callback starts, and writes those cues back when another track replaces it and after the sound card stops. A cue changed on a deck, and a grid or a mark edited in the settings strip, is written once the edits pause, by `crates/host/src/desk.rs`. The callback does not open the database. Saved loops stay stored and are not armed on load. A flexible grid is every beat with its number, and a number that divides by 4 is the first of a bar. The deck gets it as a `TempoMap` of straight stretches, and `Deck::grid` is the line of the stretch under the playhead, so code that reads it works in every part of the track. It is not edited from the deck: One tempo in the strip replaces it with a fixed grid. The analyser stores one only when `crates/analyser/src/changes.rs` is sure, and a doubt means a fixed grid.

## What is not built yet

[docs/roadmap.md](docs/roadmap.md) is the order of work. Tick an item when its commit is on `master`, and add an item there when new work comes up. Do not start the next block unless asked. The DDJ-FLX4 map is in. The SQLite library is in. The screen is in. The mixer and the FLX4 outputs are in. The controls the engine already had are on the FLX4. What can stop a live set is handled, except for a try on the FLX4. Block 28, the mapping screen, is being built. Block 16 comes after it, loading and analysis that keep up with a real library. The lighting OSC feed is last. The screen does not open the database or the sound card: the host serves the catalogue on localhost, loads a chosen file onto a deck, publishes that deck's position and speed, and takes the edits of the settings strip over the same socket. The screen does not draw a play button or a fake mixer. The bar of autoplay is the one exception for the play button. `crates/host/src/autoplay.rs` picks its tracks on a thread of its own, and every load goes through `crates/host/src/load.rs`.

## Screen style

Read [docs/style.md](docs/style.md) before adding or changing anything in `ui/`, and apply it without being asked. A fact that changes goes in a status box with one of its five states. Orange, red, and blinking are reserved for warnings. [design/status-boxes.html](design/status-boxes.html) is the working example. Try a new kind of element there first, and change the doc and the example together.

## Controller mappings

`crates/host/src/mappings.rs` chooses the file, and `crates/host/src/plug.rs` swaps it while the host runs. A file in `Controllers`, beside the settings, goes before `mappings/ddj-flx4.toml`, so look there first when an edit of ours seems to do nothing. `MapFile` is the file as text and can be changed and saved; `Map` is the checked form that runs. `crates/controllers/src/learn.rs` turns a gesture into a row. Shift on the wheel is not a row with `shift`: the wheel follows the shift button by itself.

MIDI message numbers come from the hardware vendor, so they can be looked up in vendor MIDI documentation, public references, or another project's mapping file, including GPL ones. Take the numbers only. Write our own rows and comments, and respect the licence of whatever you read. Then confirm the behaviour with `dj-host listen`, because documentation lists numbers and not the order of messages. Before binding anything that uses shift, read the FLX4 shift section in [docs/research/08-controllers.md](docs/research/08-controllers.md#shift-on-the-ddj-flx4). The FLX4 shifts in hardware: a shifted control sends a different number, which needs its own row.
