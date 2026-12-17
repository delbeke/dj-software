# DJ software

A two-deck DJ player. The screen is waveforms and a library. The hands are a controller, the Pioneer DDJ-FLX4 first. The engine is a headless process other programs can drive, so lighting and other show tools can follow what is playing and where in the bar it is. Play, cue, loop, sync, and the mixer stay on the hardware. The screen shows the wave, the grid, the cues, and the library.

Built so far: the two-deck engine (key lock, loops, quantize, sync, cues), the FLX4 mapping, a SQLite catalogue, and a screen of two waveform strips over a library list. The open work, and the order of it, is [docs/roadmap.md](docs/roadmap.md).

## Docs

- [docs/direction.md](docs/direction.md) is the product.
- [docs/style.md](docs/style.md) is how the screen looks.
- [docs/stack.md](docs/stack.md) is the languages, crates, and licences.
- [docs/roadmap.md](docs/roadmap.md) is what is built and what comes next.
- [docs/research](docs/research/README.md) records how Mixxx and openDJ solve the hard audio problems. Those notes are the evidence under the decisions above.

## Build and test

Rust stable. The engine renders into a buffer the caller provides, so the tests run without a sound card. They cover one deck and a two-deck mix: key lock, quantize, sync, loop rolls, and a first beat-grid estimate.

```sh
cargo test
cargo clippy --workspace --all-targets -- -D warnings
```

`dj-host` opens the sound card and the catalogue:

```sh
cargo run -p dj-host -- devices
cargo run -p dj-host -- midi
cargo run -p dj-host -- listen --port FLX4
cargo run -p dj-host -- play path/to/track.flac --device FLX4
cargo run -p dj-host -- mix path/to/a.flac path/to/b.flac --midi
cargo run -p dj-host -- library scan path/to/music
cargo run -p dj-host -- library analyse
cargo run -p dj-host -- library list
cargo run -p dj-host -- screen
```

`play` and `mix` use the default output when `--device` is left off. Ctrl+C stops them. `--tempo` is a speed ratio and `--seek` is a start position in seconds. A file already in the catalogue loads its grid and cues, and cue edits are stored when playback stops. `midi` lists inputs. `listen` prints the messages a controller sends, which is how `mappings/ddj-flx4.toml` gets its note numbers. `mix --midi` plays two decks and applies that file. `library scan` reads a music folder into `dj-library.sqlite` in the working directory (`--db` picks another file). `library analyse` stores a beat grid for each track that does not have one yet, and rewrites an old waveform picture without measuring the tempo again. `library list` prints the catalogue.

`screen` serves that catalogue at `http://127.0.0.1:47321` and opens the decks. Sound goes to the controller's own sound card and to the default output while there is no controller. The controller can be plugged in before or after the start, and unplugged and plugged in again. `--device` names another one. The window is `ui/`. It asks the host for the catalogue and for each deck's position and speed. From `ui/`, with Node and pnpm, `pnpm dev` opens it at `http://127.0.0.1:47322`, and `pnpm app` opens the same window as a desktop app. Choosing a track loads it onto a deck.

## Licence

This project is [MIT](LICENSE). Dependencies stay on the allow list in [docs/stack.md](docs/stack.md).

`vendor/mixxx` and `vendor/opendj` are local GPL research clones, gitignored. Do not copy their source, shaders, or controller mappings into this tree. `scripts/clone-research-repos.ps1` refreshes them.
