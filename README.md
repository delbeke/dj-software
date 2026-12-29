# DJ software

A DJ player for two decks, made to be played from a controller. Your hands stay on the hardware. The screen shows what the hardware can't: the waveforms, the beats, your cues, and your music library.

It is free and open source, and still in development. You can mix with it today on a **Pioneer DDJ-FLX4** and Windows, but there is no installer yet, so you have to [build it yourself](#try-it).

## The idea

**The screen doesn't copy your controller.** Most DJ software draws a second mixer on the laptop, with knobs, faders, and play buttons you already have under your fingers. This one leaves them out. If the waveform moves, the deck is playing.

**You see a problem before you hear it.** Tempo, key, and time left are coloured boxes. Teal is a plain fact, green fits the other deck, orange needs attention, and red is wrong or about to be. You can read them from the corner of your eye.

**The lights should know the music.** The long-term goal is to tell lighting and visuals which track is playing and exactly where in the bar it is, so a show can follow the DJ. This part is not built yet.

```text
┌──────────┬────────────────────────────────────────────┐
│ title    │                                            │
│ bpm  key │              waveform, deck 1              │
│ time     │                                            │
├──────────┼────────────────────────────────────────────┤
│ title    │                                            │
│ bpm  key │              waveform, deck 2              │
│ time     │                                            │
├──────────┴────────────────────────────────────────────┤
│  settings for the beat grid, cues, and tempo          │
├───────────────────────────────────────────────────────┤
│  your library: playlists, search, history             │
└───────────────────────────────────────────────────────┘
```

## What it can do

### Mixing

- **Beat sync** with three modes. *On* keeps tempo and beats together, *semi* keeps only the tempo and leaves the beats where you put them, and *off* leaves both to you. A track you load or start adapts to the one that is playing, never the other way round.
- **Key lock** changes the tempo without changing the pitch.
- **Jog wheels** to scratch, nudge, and search through a track.
- **EQ, TRIM, and headphone cue** on each channel.
- **Filter or noise** on the knob under the EQ. A list on the screen chooses which one, and SMART CFX switches the knobs on and off.
- **Low Cut Echo**, an echo without the bass that follows the beat, on one channel or the whole mix.
- **Auto gain** brings tracks to the same loudness, and a limiter keeps the mix from clipping.
- **Start on next cue** lets a waiting deck start by itself when the playing track reaches its next cue.
- **Load lock** stops you from loading a track onto a deck that is playing.

### Cues and loops

- A main cue and eight hot cues per track, saved in your library. Memory cues from a rekordbox stick are kept and shown too.
- **Auto cue:** a track without a main cue waits on its first sound.
- Loops from 1/4 beat to 32 beats, or set by hand. You can halve and double them while they play.
- **Hot loops:** save a loop on a pad. It can also start by itself when the track gets there.
- **Loop roll:** hold a pad to repeat a beat. When you let go, the track continues where it would have been.
- **Beat jump** forward or back by 1, 2, 4, or 8 beats.
- **Quantize** keeps your cues, jumps, and loops on the beat.

### Waveforms

- An overview of the whole track beside a close-up around the playhead, which you can zoom.
- Both overviews share one time scale, so you can see how two tracks will fall together before you start the second one.
- Colours that match the EQ: red is bass, amber is mids, blue is highs.
- Beats, cues, and loops drawn on the waveform. If the beat grid is wrong, you can correct it on the spot.

### Library

- Finds the tempo, beats, key, and loudness of your tracks.
- Playlists in folders, and smart playlists that fill themselves by genre, key, tempo, and more. Pin the ones you need tonight, and step through them with the browse knob.
- Search that forgives accents and word order: `celine` finds *Céline*, and `acdc` finds *AC/DC*.
- Marks tracks you have played, and keeps a history of every session.
- Recognises a track when you rename or move its file, so its cues and grid stay with it.
- Imports playlists from a rekordbox USB stick, with their cues, loops, and beat grids.
- Exports a playlist to a USB stick for CDJ and XDJ players, with cues, loops, beat grids, and waveforms. An exported stick opens in rekordbox, but has not been tried on a player yet.
- Plays MP3, WAV, FLAC, OGG, and M4A (AAC).

## What to know before you try it

- It is new to live sets. The protection against gaps in the sound and lost cues is built, but no whole set has been played with it yet.
- Your library and settings are in `DJ Library` in your music folder. A copy of the library is made there every day, and the last five are kept. They are on the same disk, so back up that folder yourself too.
- The DDJ-FLX4 is the only controller with a mapping. The sampler, keyboard, key shift, and pad FX modes on its pads do nothing yet.
- It is developed and used on Windows. macOS and Linux are untested.
- Automatic beat detection expects a steady tempo. A live drummer or a tempo change can throw it off.
- You can't import from Traktor or Serato.
- Recording, stems, and the lighting feed are not built.

The [roadmap](docs/roadmap.md) shows what is finished and what comes next.

## Try it

You need Windows, [Git](https://git-scm.com/), [Rust](https://rustup.rs/) with the Microsoft C++ Build Tools it asks for, and [Node.js](https://nodejs.org/). Then run this in PowerShell:

```powershell
git clone https://github.com/delbeke/dj-software.git
cd dj-software
.\scripts\start-app.ps1
```

If Windows refuses to run the script, start it with `powershell -ExecutionPolicy Bypass -File .\scripts\start-app.ps1`.

The first start takes a while, because everything is built on your computer. After that:

1. Plug in the DDJ-FLX4, before or after the start. The sound moves to its main and headphone outputs. Without a controller, the sound goes to your default output, and a right-click on a deck opens a menu with play, cue, jump, and loop.
2. Drag music files into the window to add them to your library.
3. Pick a track with the browse knob, press LOAD, and play.
4. When you are done, close the "DJ host" window.

### To play with it

The script above is for working on the code. For a set, build the app once:

```powershell
.\scripts\build-app.ps1
```

Then start `app\DJ.exe`. It has no console windows, and closing it stops everything. Run the script again after you get a newer version.

### Settings

Some settings are in `dj.toml`, in `DJ Library` in your music folder, with an explanation beside each one. The crossfader is switched off in that file. You can turn it on in the row between the decks and the library, or set `crossfader = true` to start with it on.

## How it is built

The player is made of separate parts, each with one job. The **audio engine** plays and mixes the sound, and never waits for anything else, so a slow search or a busy screen should not interrupt the music. The **library** keeps your tracks, cues, and playlists in one database file. The **analyser** listens to new tracks and works out their tempo, beats, key, and waveform. The **controller** part translates buttons and knobs using a [mapping file](mappings/ddj-flx4.toml), so another controller can be added mostly by writing another file. The **host** ties these together in one program, and the **screen** is a separate app that talks to it. Lighting will connect as another listener that can follow the music but never touch the mix.

The audio and library parts are written in Rust. The screen uses Tauri, Svelte, and TypeScript. [docs/stack.md](docs/stack.md) has the details and the reasons.

## For developers

The tests run without a sound card or a controller:

```sh
cargo test
cargo clippy --workspace --all-targets -- -D warnings
```

The host also has commands of its own, such as scanning a whole music folder or listing what a controller sends:

```sh
cargo run -p dj-host -- library scan path/to/music
cargo run -p dj-host -- library analyse
cargo run -p dj-host -- devices
cargo run -p dj-host -- listen --port FLX4
```

- [Product direction](docs/direction.md): how everything should behave, and why
- [Screen style](docs/style.md): how the screen looks
- [Stack](docs/stack.md): languages, libraries, and licences
- [Roadmap](docs/roadmap.md): what is built and what comes next
- [Research](docs/research/README.md): how Mixxx and openDJ solve the hard audio problems

## Licence

[MIT](LICENSE). You can use, change, and share it freely. Dependencies have to fit the [allow list](docs/stack.md#licence), and no code is copied from the GPL projects we studied.
