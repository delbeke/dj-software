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
```

`play` and `mix` use the default output when `--device` is left off. Ctrl+C stops them. `--tempo` is a speed ratio and `--seek` is a start position in seconds. `midi` lists inputs. `listen` prints the messages a controller sends, which is how `mappings/ddj-flx4.toml` gets its note numbers. `mix --midi` plays two decks and applies that file.

Local clones used for the research sit in `vendor/` and are gitignored. Refresh them with `scripts/clone-research-repos.ps1`.

Both projects are GPL. These notes describe mechanisms in our own words and cite their files. They do not copy source.
