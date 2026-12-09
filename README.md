# DJ software

Research notes on how [Mixxx](https://github.com/mixxxdj/mixxx) and [openDJ](https://github.com/openwave-studio/opendj) solve the hard parts of a DJ engine: the audio callback, seamless loops, pitch lock, waveforms, analysis, sync, cues, and controllers.

How Mixxx and openDJ solve the engine problems is in [docs/research](docs/research/README.md). What we are building on top of that is in [docs/direction.md](docs/direction.md), and the languages and libraries are in [docs/stack.md](docs/stack.md).

This project is released under the [MIT licence](LICENSE).

## Build

The engine renders into a buffer and is tested without a sound card. The tests cover one deck, and a two-deck mix: key lock, quantize, sync, loop rolls, and a first beat-grid estimate.

```sh
cargo test
cargo run -p dj-host -- devices
cargo run -p dj-host -- midi
cargo run -p dj-host -- listen --port FLX4
cargo run -p dj-host -- play path\to\track.flac --device FLX4
cargo run -p dj-host -- mix path\to\a.flac path\to\b.flac --midi
cargo run -p dj-host -- library scan path\to\music
cargo run -p dj-host -- library analyse
cargo run -p dj-host -- library list
cargo run -p dj-host -- screen
```

`play` and `mix` use the default output when `--device` is left off. Ctrl+C stops them. `--tempo` is a speed ratio and `--seek` is a start position in seconds. When the file is already in the catalogue, they load its grid and cues, and they store cue edits when playback stops. `midi` lists inputs. `listen` prints the messages a controller sends, which is how `mappings/ddj-flx4.toml` gets its note numbers. `mix --midi` plays two decks and applies that file. `library scan` reads a music folder into `dj-library.sqlite` in the working directory. `library analyse` stores a beat grid for each track that does not have one yet. `library list` prints what that file holds. `screen` serves the catalogue at `http://127.0.0.1:47321` and opens the decks. The window is `ui/`. From that directory, `pnpm dev` opens it at `http://localhost:5173`, and `pnpm app` opens the same window as a desktop app. Choosing a track loads it onto a deck. The window does not open the database or the sound card.

Local clones used for the research sit in `vendor/` and are gitignored. Refresh them with `scripts/clone-research-repos.ps1`.

Both projects are GPL. These notes describe mechanisms in our own words and cite their files. They do not copy source.
