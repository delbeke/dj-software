# Waveforms

The waveform is a picture of an analysis, drawn later, with a playhead that has to agree with what the speakers are doing. Mixing those two jobs — measuring the file, and painting pixels — is how waveforms stutter or drift.

Clones: Mixxx `4abcd9b`, openDJ `ce6e6cc`.

## The problem

A useful DJ waveform has to do all of this at once:

- Show the whole track (overview) and a few seconds around the playhead (detail).
- Colour low, mid, and high so the shape of a drop is visible before it is heard.
- Draw beat lines, cues, and the loop region on top.
- Stay locked to the audio callback even though painting happens on another thread, at another rate, after the sound has already been committed to the DAC.
- At high zoom, stop looking like a summary and start looking like the wave.

Neither project computes min/max peaks on the UI thread from the file. Both store a reduced waveform during analysis and only *position* it at draw time.

## Mixxx

### What is stored

`AnalyzerWaveform` (`src/analyzer/analyzerwaveform.cpp`) runs a 4th-order Bessel split at 600 Hz and 4000 Hz. Per stride it keeps the **peak** absolute sample, not the average. The comment says so: a peak is what a DJ reads as a transient.

Two buffers, both at 441 visual samples per second:

- Detail, full length.
- Summary, capped at `2 * 1920` visual samples, for the library column. The summary stride is the mean of the detail peaks.

Each visual frame is a left and a right `WaveformData` (`src/waveform/waveform.h`): unsigned-char low, mid, high, and all, plus optional stem bytes. `storeResults` marks both `SavePending`, versions them (`Waveform-5.0`, or `Waveform-6.1` when stems are compiled — `waveformfactory.h`), writes through `AnalysisDao`, then sets them on the `Track`. The track is updated only after the database write so the overview cache does not observe a summary that was never stored.

Waveform blobs are not columns on the library row. They are `track_analysis` rows (types waveform and wave summary) plus a compressed file named by analysis id (`analysisdao.cpp`). Caching can be turned off; then the save is skipped.

### How it is drawn

Renderers live in `src/waveform/renderers/`. `WaveformWidgetRenderer` (`waveformwidgetrenderer.cpp`) is the deck view:

- Before paint it calls `VisualPlayPosition::getPlaySlipAtNextVSync`. It does not read the engine playhead.
- Zoom is a factor from 1 to 10. Visual samples per pixel scale with that factor and the ratio of visual rate to audio rate. One visual sample can span on the order of a hundred pixels; the floor is arbitrary.
- The window is centred on the playhead. Zoom changes how much track is on screen, not a separate scroll position.
- The playhead x is rounded to device pixels to avoid shimmer.

`WaveformRendererRGB::draw` maps pixels to visual-sample indices, takes the max low/mid/high/all over the samples that pixel covers, multiplies by the EQ gains, and mixes skin-defined RGB weights. A full-scale pink-noise reference is treated as a known height so colours stay comparable between tracks. There are also filtered, HSV, simple, and all-shader renderers. The overview uses the summary image (`waveformoverviewrenderer.h`).

`WaveformRenderBeat` walks `track->getBeats()` across the visible range and draws lines. Alpha 0 skips the work. Cues and loops are a separate mark renderer.

### How the playhead stays honest

`VisualPlayPosition` (`src/waveform/visualplayposition.h`) is the bridge.

The engine callback calls `set` from `EngineBuffer::updateIndicators` (`enginebuffer.cpp`) with fractional position, rate, slip position, slip rate, slip state, and loop bounds. That `set` is engine-thread only. The UI reads only `getPlaySlipAtNextVSync`, documented as main-thread.

The queue is `DelayRing<VisualPlayPositionData, 16>` (`src/util/delayring.h`): one producer, one consumer, atomics, a memcpy of a trivially copyable snapshot. The UI never touches engine memory.

To land on the right video frame, the sound device records how long it takes from callback entry until the first sample hits the DAC. The vsync source reports time until the next swap. The UI extrapolates `playPos + offset * playRate`, then wraps that position inside an active loop so the marker does not draw past the out-point (`determinePlayPosInLoopBoundries`). The newest snapshot is skipped if it has not reached the DAC yet (issue 15886, noted in the reader). The slip marker is extrapolated only while slip is `Running`.

That is the whole trick: the audio thread publishes position and velocity; the UI integrates velocity across the gap between "we rendered these samples" and "the screen is about to show them."

## openDJ

### What is stored

The finest level is **1000 slices per second** (`WAVEFORM_RATE` in `crates/engine/src/track.rs`). Each slice is eight bytes (`WaveformBin`): peaks of low, mid, high, and full signal, then RMS in the same order. Values are `sqrt(level / track peak) * 255` (`summarise_at` in `analysis.rs`). Coarser mip levels (`Waveform::from_finest`) merge pairs: peaks by max, RMS by mean power, down to a single slice.

Bands come from the mixer's own `Isolator::split` (`dsp.rs`): Linkwitz–Riley at **246 Hz** and **2484 Hz**, the same crossovers the EQ uses, with a small gain trim so mids and highs read on screen. A waveform whose "low" colour was a different filter from the Low knob would lie.

`Analyser::feed` accumulates peak and power while audio is decoded. The UI can be handed a partial waveform every 200 ms during load, so the overview appears before the file has finished. Library mini-waves are a separate overview (`Waveform::overview`). Live decks use the same layout as floats, one slice per millisecond (`live_wave.rs`).

### How it is drawn

`crates/waveform` does not analyse. `waveform.wgsl` is one fullscreen triangle. The summary is uploaded once as a GPU texture (`GpuTrack`: two texels per slice, peaks then RMS). Each frame, `WaveformView::render` updates uniforms: play position, zoom, colours, the beat sections, cues, the loop.

- Scrolling mode: width is `visible_seconds`, playhead fixed, texture moves.
- Overview mode: the whole track across the width.

Zoom selects a mip so a pixel reads a few texels, not thousands of slices.

### Real samples when zoomed in

`detail.rs`: when a scrolling view is finer than 4 slices per pixel (`DETAIL_FROM_BINS_PER_PIXEL`) and the style is not the stacked-band or stems look, the CPU reads real min/max from the decoded audio (the louder channel) into columns. Budget is `1 << 19` frames per frame; columns that are not ready yet stay as the summary. The shader fades that detail in between 4 and 1 slices per pixel. The overview never does this.

That depends on the decode-to-memory choice in [01-audio-callback](01-audio-callback.md). Mixxx can do a similar zoom from its cache, but it does not assume the whole file is addressable.

### Playhead

The audio thread calls `VisualPositions::publish` once per buffer (`engine.rs`) with seconds, speed, and a timestamp, through a seqlock of atomics (`visual.rs`). The UI reads `position(deck, shown_at)` each frame and extrapolates `seconds + speed * dt`, capped at 0.1 s so a stalled publisher cannot throw the marker across the screen. The shader receives `play_bin` in slices. Slip is a second ghost (`slip_bin`).

### Colour, grid, phrases

`Style` in `crates/waveform/src/lib.rs`: RGB (band balance, in the spirit of Mixxx), stacked 3-band, a mono scrubber, blue, stems, and a tone view. Stem peaks are extra texels, not part of the 8-byte bucket. Up to five stems, named the way NI and Demucs name them, drawn stacked or in three lanes (drums, bass+music, vocals).

The same shader draws the beat grid. `Frame.grid` carries up to 64 sections (start, BPM, beat index) and the shader places bar lines from those, so a tempo change does not need a new draw path. Phrases (up to 32) sit on the overview and as flags on the scrolling view. Cues, 16 hot cues, the loop, and minute marks are uniforms too.

## Comparison

| | Mixxx | openDJ |
|---|---|---|
| Rate | 441 visual samples/s | 1000 slices/s, plus mips |
| Per bucket | Peak low/mid/high/all, L and R, optional stems | Peak and RMS for low/mid/high/all. Mono summary |
| Band split | Bessel 600 Hz / 4 kHz | The mixer's isolator, 246 Hz / 2484 Hz |
| Draw | CPU renderers (and shaders) in Qt | One WGSL shader, texture uploaded once |
| Playhead | Delay ring + callback-to-DAC time + vsync | Seqlock + extrapolate, cap 0.1 s |
| High zoom | More pixels per visual sample | Crossfade to real sample columns |
| Beat lines | Separate renderer walking the beat map | Grid sections in the same shader |

Mixxx spends more care on *when* the marker is shown (DAC time and vsync). openDJ spends more care on *what* is in the texture (RMS, mips, real samples, phrases) and on keeping the draw off the CPU. Both refuse to let the widget read the engine's playhead directly.

## Smooth movement in a web view

Our screen drew with WebGL2 from the start and still did not move evenly. The renderer was not the cause. Measured in Edge at 120 Hz and 175% scaling, on a WASAPI card, with the zoomed wave 1072 pixels wide:

| | Before | After |
|---|---|---|
| Position against its arrival at the page | up to 7 ms off | does not matter |
| Unevenness of the step between two frames, 95th percentile | 9% | 0.1% |
| Change in the picture after a move by whole pixels, against its contrast | 32% | 0 |
| Script time per frame, median | 0.7 ms | 0.3 to 0.4 ms |

- **Time.** The card asks for a buffer every 10 ms, the host sends every 16 ms, and a frame comes every 8 ms. A position without its moment is off by the beat between those three. The callback stamps the snapshot when it is asked for the buffer, and the page finds the distance between the two clocks from the quickest message of the last seconds (`HostClock` in `ui/src/lib/motion.ts`). What is left is under a millisecond and fades over half a second.
- **The frame's own time.** `requestAnimationFrame` hands the callback the time of the frame. `performance.now()` inside it has the jitter of the script. The frame's time can lie before the last message, so the line has to run backwards too.
- **Shimmer.** The slices in a window were grouped into one column per pixel, again for every position, so each group changed as the window moved. The whole track is now one texture, uploaded once, and the shader reads it at any fraction of a pixel. The overview creeps a pixel or two a second, where reading between two columns makes the peaks swell and shrink, so it moves by whole pixels.
- **Flashing details.** An even slide made another fault visible, which a comparison after moves by whole pixels cannot show. The level of a bass note has a tooth every 5 to 10 ms, 2 to 4 pixels wide, and the wave moves 2 to 3 pixels a frame. The teeth flash like the spokes of a wheel in a film, however exact each frame is. The zoomed wave now averages over 2 slices of 5 ms to each side. On six tracks of different genres, the part of the picture that moves more than half its own period per frame went from 2.9 to 1.0 (4.6 before all of this), and the contrast as a whole from 15.0 to 14.2. Averaging over pixels alone left twice as much. The edge of a band is also as soft as it is steep, which nearly halves what still flickers on the start of a kick.
- **Zoom.** The averaging is a time, 2 slices, and a frame lasts as long at every zoom, so it holds from 4 to 16 beats. Where a pixel is wider than 2 slices, the shader averages over that pixel instead.
- **Pixels.** At 175% a canvas is not a whole number of device pixels wide, and a rounded size gets stretched by the browser. `ResizeObserver` with `device-pixel-content-box` gives the size it really has.
- **Left alone.** `desynchronized: true` skips the compositor, which saves latency and not jitter, and can tear.

## What we should take

- Store peaks during analysis. Never scan the file to paint a frame.
- Store per-band energy with the *same* crossover the EQ uses, so colour and the knobs mean the same thing. openDJ's choice is the one to copy; the exact Hertz values can be ours.
- Publish position and velocity from the callback. Extrapolate on the UI thread. Account for output latency if the marker should sit on what the ear hears, not on what was just mixed (Mixxx's callback-to-DAC measurement).
- Cap extrapolation. A stuck audio thread must not fling the playhead.
- Wrap the drawn position inside an active loop, or the marker walks past the out-point for one frame.
- Keep a second, coarser waveform for lists. Do not ship the full-resolution buffer to every library row.
- High zoom should eventually show real samples. That is a product feature, and it falls out of having the decoded audio addressable — see the memory trade in the audio chapter.
