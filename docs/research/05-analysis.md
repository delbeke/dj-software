# Track analysis

Analysis is everything the deck needs before the first beat is trustworthy: a beat grid, a key, a waveform, a loudness. It is allowed to be slow. It is not allowed to steal the callback, and it should not be redone every time a track is loaded.

Clones: Mixxx `4abcd9b`, openDJ `ce6e6cc`.

## The problem

Beat trackers and key detectors want the whole file, in order, at a high sample rate. A DJ app also wants:

- a result that survives restart (database or a cache file)
- a result that can be corrected by hand (nudge the grid, lock the BPM)
- a first result quickly, and a better result later
- to back off when a deck is playing

Mixxx and openDJ both stream samples into a pipeline of analysers. They disagree on which detector is good enough, and on what "back off" means.

## Mixxx

### The interface

`Analyzer` (`src/analyzer/analyzer.h`): `initialize` (return false to skip), `processSamples` (return false to abort), `storeResults` (write the `Track`), `cleanup`. `AnalyzerWithState` calls `cleanup` if processing aborts, and `finish` calls `storeResults` then `cleanup`. The header's point: one pass over the song, not a thread per detector.

### Who runs it

`TrackAnalysisScheduler` (`src/analyzer/trackanalysisscheduler.cpp`) owns a pool of `AnalyzerThread`s, started already suspended. The caller `resume()`s after scheduling. `stop()` drops the queue.

Two pools:

| Caller | Threads | What runs |
|---|---|---|
| `PlayerManager::bindToLibrary` (`src/mixer/playermanager.cpp`) | about half the CPU | Waveform mode, for tracks as they are loaded |
| `AnalysisFeature::analyzeTracks` (`src/library/analysis/analysisfeature.cpp`) | about all the CPUs, low priority | Batch: beats, and waveform if the preference is on (default on) |

`AnalyzerThread::doRun` (`analyzerthread.cpp`) opens a `SoundSource`, forces stereo, and reads 4096-frame chunks (`kAnalysisFramesPerChunk`). The same chunk is fed to every active analyser. On success, `finish()`. On stop, `cancel()` (no `storeResults`).

The analysers, in order: optional waveform, optional ReplayGain 1.0 (`AnalyzerGain`), optional ReplayGain 2.0 (`AnalyzerEbur128`), always beats, always key, always silence.

### Backing off

This is the wiki mismatch. Batch analysis is **not** suspended because playback started. `Library::onPlayerManagerTrackAnalyzerProgress` (`src/library/library.cpp`) calls `suspendAnalysis()` when `PlayerManager` emits progress for an ad-hoc analysis of a track that was just loaded on a deck, sampler, or preview. It resumes on `trackAnalyzerIdle`. The worker checks an atomic between chunks (`WorkerThread::suspend`); it does not abort the current chunk.

So: a deck load jumps the queue and the batch job waits. Playback of an already-analysed track does not, by itself, pause the batch.

### Beats

`AnalyzerBeats` (`src/analyzer/analyzerbeats.cpp`). The default plugin is Queen Mary (`qm-tempotracker:0`), then the legacy SoundTouch detector. Preference key `AnalyserBeatPluginID`.

- **Queen Mary** (`analyzerqueenmarybeats.cpp`): complex spectral-difference onset, then `TempoTrackV2`. Step about 11.6 ms. Returns a vector of beat frames, so the result can be a variable-tempo beat map. Constant-tempo mode is supported.
- **SoundTouch** (`analyzersoundtouchbeats.cpp`): one average BPM. No beat positions. `supportsBeatTracking()` is false. Constant-tempo mode is not offered in the UI for this plugin.

`storeResults` asks `BeatFactory` (`src/track/beatfactory.cpp`):

- Fixed tempo (the default preference) → a `BeatGrid-2.0`: one BPM, phase shifted so the grid sits on the detected beats.
- Not fixed → a `BeatMap-1.0` of ironed beat positions.

Fast analysis uses the first 60 seconds, and only when fixed tempo is on. Re-analysis is skipped when the stored version already matches, unless the BPM is nonsense, the grid is a metadata BPM with the first beat at frame 0, or the user asked to redo old or imported grids. A locked BPM (`Track::isBpmLocked`) is left alone.

### Key, loudness, silence

`AnalyzerKey` defaults to Queen Mary `qm-keydetector:2`. KeyFinder is optional at compile time. Results go through `KeyFactory` onto the track. The same version-skip and fast-analysis pattern as beats.

ReplayGain is one of two algorithms, not both (`replaygainsettings.cpp`): the classic ReplayGain 1.0 gain, or EBU R128 integrated loudness (`AnalyzerEbur128`, reference −18 LUFS). Both write `Track::setReplayGain`.

`AnalyzerSilence` uses a frozen threshold of 0.001 (about −60 dB) — frozen because it also detects "the file changed." It stores the first and last audible sample, moves the main cue to the first sound only when the cue was unset, and writes intro start / outro end cues. It skips the track if those cues already exist.

### Where it lives

On the `Track`, then SQLite when the track is dirty (`trackdao.cpp`):

- Beats: a blob plus version strings.
- Keys: a blob, plus a text key.
- ReplayGain: ratio and peak.
- Cues: the `cues` table. Main cue position is a column.
- Waveforms: `track_analysis` rows and a compressed file, not the library row. See [04-waveforms](04-waveforms.md).

The scheduler drops its `TrackPointer` before signalling done, so the last reference — and the database write it triggers — is not destroyed on the worker (`analyzerthread.cpp`).

## openDJ

### One pass, then an optional better grid

`Analyser::feed` / `finish` (`crates/engine/src/analysis.rs`), fed by the same decode that fills the deck (`decode.rs`, Symphonia, stereo `f32`, native rate):

1. Per sample: loudness, the 3-band waveform slice, a Queen-Mary-style key detector, a KeyNet spectrogram (always, for the timeline), spectral flux, and onset energy around 200 Hz.
2. An onset envelope from bass energy and overall energy.
3. Tempo: a tag BPM between 40 and 250 is kept if it is steady; otherwise autocorrelation in a genre octave or in 60–180, refined to 0.01 BPM. The prior is the genre tempo or 120.
4. If that grid fits badly (share under 0.75), spectral flux gets a second vote.
5. An Ellis 2007 dynamic-programming beat tracker (`track_beats`), then `gridfit`.
6. Key: the neural score if the detector is set to neural, otherwise the chromagram. Short audio falls back to the chromagram.
7. `LoudnessMeter::finish`.

On deck load, the file is playable as soon as it is open. The analyser feeds during `Decoder::run`. A partial waveform is pushed to the UI about every 200 ms. `finish` and `cache::store` run when decode ends. **Beat This! runs after that.** Until it returns, the deck keeps the DSP grid. The background path (`analyse_file`) is: cache hit, or decode + `analyse`, then `beatthis::refine`, then phrase detection and key-change labelling.

### Grid modes

`GridMode` in `gridfit.rs`:

- **Fixed** — one tempo for the track.
- **Auto** (default) — one tempo until the beats leave the line, then a new section.
- **Flexible** — bar by bar (about 15 ms of slack, at least two bars).

`BeatGrid` (`beats.rs`) stores markers. Tempo is nudged so a whole number of beats fits between them. Lookups are read-only; the callback uses them for quantize and beat loops.

### Beat This! and KeyNet

`beatthis.rs` runs ONNX models (`beat-this-mel.onnx`, `beat-this-small.onnx`) through the `beat-this` crate. `refine` replaces the grid. `refit` rebuilds a grid from beats already stored, without listening again. A tag tempo stays a single tempo unless the mode is Flexible. If the models are missing or the feature is off, the DSP grid remains. That fallback matters: the deck is usable with no neural runtime.

`key.rs` is a chromagram, 3 bins per semitone, C3–C7, low and mid mixed down to about 11 kHz, correlated with the Noland/Sandler profiles Mixxx's Queen Mary detector also uses. `keynet.rs` is a neural net: 105 constant-Q bins, 2 per semitone from 65 Hz, 5 frames per second, weights in `models/keynet.bin`.

### Loudness

`loudness.rs` is EBU R128 / BS.1770: K-weighting, 400 ms blocks stepped by 100 ms, absolute gate then relative gate. The stored value is LUFS plus sample peak. `gain()` targets a LUFS, caps boost and cut, and will not push the peak through a ceiling. Live meters (`TruePeak`, `LiveLoudness`) are separate from the stored analysis.

### Cache

`cache.rs`: zlib files under an `analysis/` directory, magic `MXRSAN08`, keyed by path, size, and mtime. The blob holds the waveform, grid, key, which detector produced it, loudness, beats, downbeats, and grid mode. Change the file and the key misses. This is simpler than Mixxx's database rows, and it does not travel with an exported library unless something else copies it.

### While a deck is playing

Policy is `WhilePlaying` in `background.rs`, chosen in the UI (`background_while_playing`):

- **SlowDown** (default): extra workers are dropped, and the remaining worker sleeps about as long as the last track took, capped at 10 seconds, so analysis uses at most about half of one core (`analysis_queue.rs`).
- **Pause**: sleep until the decks stop.
- **KeepGoing**: no slowdown.

Workers run at below-normal priority. Deck-load analysis is *not* this queue; it runs with the load, because the waveform and the first grid are part of putting the track on the deck. A `deck-playing` file lets the command-line tools see the same policy.

## Comparison

| | Mixxx | openDJ |
|---|---|---|
| First beat answer | Queen Mary (positions) or SoundTouch (one BPM) | DSP tracker immediately; neural model replaces it if present |
| Variable tempo | Beat map when "fixed tempo" is off | Auto sections, or flexible bar-by-bar |
| Key | Queen Mary; KeyFinder optional | Chromagram or KeyNet; timeline either way |
| Loudness | ReplayGain 1 or EBU R128, one of them | EBU R128, plus a peak-limited replay gain |
| Waveform | 441 Hz peaks, Bessel bands | 1000 Hz peak and RMS, mixer isolator |
| Storage | SQLite blobs + analysis files | One zlib cache file per track, keyed by mtime |
| Yield to the performance | Batch waits while a *loaded* track is analysed | Background queue slows or pauses while any deck plays; load analysis does not |

## What we should take

- One streaming interface: init, chunk, commit, abort. Several detectors, one decode.
- Ship a fast DSP grid first and a heavier model second. The deck must be playable if the model is absent. openDJ's order (DSP, then Beat This!) is the right product shape; Mixxx's Queen Mary path is the right "no extra runtime" baseline.
- Store a version with the beats. Skip re-analysis when the version matches. Honour a user lock.
- Separate "fixed grid" from "follow the drummer." Dance music wants the first; live recordings want the second. Make it a per-track mode, as openDJ does.
- Persist analysis next to the library, not only in a cache that a copied database would lose. Mixxx putting beats and cues in SQLite is what makes controller export and library backup work. A file cache is fine as an extra.
- Decide the yield policy explicitly. "Pause all analysis during playback" wastes time between tracks. "Never yield" causes waveform stutter. openDJ's three-way setting is the design to copy; Mixxx's "loaded track jumps the queue" is the other half (interactive analysis outranks batch).
- Do not run the detector on the callback. Both projects already get this right.

## When the tempo changes

What we built is in `crates/analyser/src/changes.rs`. Every track first gets its fixed grid. A quick check then asks whether the beat is on that grid in at least 80% of the track, and most tracks end there.

For the rest, dynamic programming finds the run of beats that fits best when a beat may be a little longer or shorter than the last one, after Ellis 2007 and the bar pointer model. How well a beat fits at a place is the same learned pattern that places a fixed grid. The run is then judged in windows of 16 beats, and it replaces the fixed grid only when all of this holds:

- There is a clear beat in at least ten windows and 60% of the track.
- The fixed grid is more than 35 ms off in a quarter of them, and the followed beats fit much better there.
- The tempo itself varies, by 0.6% or more, and the best single tempo would be 35 ms out. A cut at the same tempo, or a fixed tempo that is a little wrong, is not a change.
- No more than 70% of the windows keep one tempo, or a part of the track keeps a clearly different one.
- A part at a far tempo keeps it for at least 16 bars, and is not at 3/4, 4/5, or 2/3 of the other, because a rhythm is easily read that way.

Measured in December 2026 on one collection:

| Test | Result |
|---|---|
| 1,415 tracks that played no part in setting the limits | 63 flexible. By title and tempo curve nearly all are live bands from the sixties to the nineties or tracks that do go to another tempo. One looks wrong |
| 25 steady tracks, tempo swaying by 1% | 17 found |
| The same, rising 3% from start to end | 20 found |
| The same, 6% faster from 45% on | 19 found |
| The same, 18% faster from 45% on | 17 found |
| The same, swaying by 0.3% | None, and the fixed grid is within 35 ms for nearly all beats |

On what was found, half the beats are within 4 ms of the right place and about 95% within 35 ms. The larger errors are in breaks without a beat. The collection has no grids of changing tracks made by hand, so the titles were judged from the tempo curve and not by listening to each one.

It misses a change of exactly 4:3, 5:4, or 3:2, a second tempo shorter than 16 bars, and a track with long parts that have no beat.
