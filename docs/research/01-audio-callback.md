# Audio callback and realtime safety

The operating system asks for a few milliseconds of samples, hundreds of times a second. If the answer is late, the listener hears a gap (an xrun). Everything else in a DJ app — loops, key lock, sync, the waveform — is a guest in that deadline.

Clones: Mixxx `4abcd9b`, openDJ `ce6e6cc`.

## The problem

A 1 ms buffer at 44.1 kHz stereo is about 88 samples. A 10 ms buffer is about 880. Inside that window the engine must:

- read the right source samples (including a loop wrap or a cue jump that lands mid-buffer)
- change tempo and, if asked, hold pitch
- EQ, fade, and sum every audible deck
- publish a playhead the UI can draw later

It must not: open a file, take a lock the GUI might hold, allocate in a way that waits on the heap, or log under a mutex. Both projects say this in comments. Both still have a few documented exceptions.

## Mixxx

### Who calls the engine

The clock-reference PortAudio callback is `SoundDevicePortAudio::callbackProcessClkRef` (`src/soundio/sounddeviceportaudio.cpp`). It raises the thread priority, turns on flush-to-zero (on Windows, every callback, because some drivers clear the SSE flags), then:

1. Pull inputs first, so a control change from an input is visible in the same buffer (`SoundManager::pushInputBuffers`).
2. Call `SoundManager::onDeviceOutputCallback`, which calls `EngineMixer::process` with a stereo sample count (`src/soundio/soundmanager.cpp`).
3. Write the output buffer.

Devices that are not the clock do not run the engine. They move samples through FIFOs (`callbackProcess`, `callbackProcessDrift`). Drift compensation sleeps in small steps and pads with silence if it falls behind.

### How big is the buffer?

`SoundManagerConfig` stores an index, not a millisecond value (`src/soundio/soundmanagerconfig.h`). Index 1 is the first power-of-two frame count at or above 1 ms; each higher index doubles it, so the same index is roughly the same latency at different sample rates. JACK uses the server period, capped at 1024 frames.

The engine itself is sized for a hard maximum: `kMaxEngineFrames = 8192` (`src/util/defs.h`), about 80 ms at 96 kHz. `EngineMixer::process` asserts the callback is within that. Main, booth, headphone, sidechain, and per-channel buffers are allocated to that maximum at construction (`enginemixer.cpp`, `addChannel`), not in the callback.

### The mix

`EngineObject::process` (`src/engine/engineobject.h`) is in-place: one buffer, a sample count. `EngineMixer::process` (`enginemixer.cpp`):

1. `EngineSync::onCallbackStart`.
2. `processChannels`: skip inactive channels; run the sync leader first; each active channel writes a preallocated buffer. Local BPM is updated for every channel *before* sync post-processing, so sync does not depend on channel order.
3. Headphone (PFL) is mixed from those buffers without destroying them, because the same memory is then used for the main mix. A single PFL'd channel reuses its features so a tempo-synced effect in the headphones matches what it will do on the main bus.
4. Talkover / microphones, with ducking modes (off, auto, manual).
5. Crossfader: left, centre, and right buses are summed with per-channel gain (`EngineXfader::getXfadeGains`), then post-fader effects, then summed to main.
6. Main gain, optional mono, per-output delay, balance, VU.
7. Sidechain (recording / broadcast) copies the main mix, with a latency-compensation delay in direct-monitor mode so the recording matches what a mic user heard.

`EngineDeck::process` (`src/engine/channels/enginedeck.cpp`): `EngineBuffer` → pregain (speed and scratching flags) → pre-fader effects → VU. Post-fader deck effects run later, in the mixer, so effect tails survive a fader cut. Passthrough decks skip the buffer and copy the input.

### Streaming, not a full decode

`CachingReader` (`src/engine/cachingreader/cachingreader.h`) is explicit: the callback only reads an LRU cache. `CachingReaderWorker` decodes on another thread. Chunks are 8192 frames (`cachingreaderchunk.h`), about 170 ms at 48 kHz. A miss returns unavailable; the caller writes silence. `hintAndMaybeWake` may be called only from the engine callback. It queues chunks the controls think they will need (loop in, loop out, the scaler's look-ahead). The scheduler's `wakeAll` runs at the *end* of `EngineMixer::process` (`EngineWorkerScheduler`), so workers run after the callback returns.

`ReadAheadManager` sits between that cache and the scaler. It is the only read API (`getNextSamples`). It is not thread-safe and is documented as engine-thread only. See [02-looping](02-looping.md) for why the scaler never sees a loop boundary itself.

### What is forbidden, and what leaks through

- File I/O on the callback. Decode is the worker.
- Heap traffic on the audio path. Hints use a stack `QVarLengthArray` because `QVector` copy-on-write reallocates (`cachingreader.h`). SoundTouch and Rubber Band preallocate for a slow tempo in `onSignalChanged` so playback does not allocate (`enginebufferscalest.cpp`, `enginebufferscalerubberband.cpp`). `SoundTouch::flush()` is forbidden: it allocates a temporary that may lock.
- Locks shared with the GUI. Device reconfiguration closes devices first because `SoundManager` is not safe against the callback (`soundmanager.cpp`). Underflow logging is off unless developer mode: "printing a warning is a locking function that will make the problem worse" (`soundmanager.h`).
- `EngineBuffer::setNewPlaypos` must not be called from outside the callback. Seeks are queued and applied in `processSeek`.

Known exceptions, called out in the code:

- Track load takes a mutex (`m_pause`). The callback `tryLock`s; if loading is in progress it writes silence (`enginebuffer.cpp`).
- `LoopingControl::setBeatLoop` calls `Beats::findNBeatsFromPosition` and comments that this is not realtime-safe, because the beat map can lock (`loopingcontrol.cpp`).
- Rubber Band's sample-rate reset can still allocate (`enginebufferscalerubberband.cpp`).

## openDJ

### Who calls the engine

The first master output device is the clock (`clock_device` in `crates/engine/src/output.rs`). Its cpal callback measures the frame count, `try_lock`s the engine, and calls `Engine::process`. If the mutex is already held it writes silence and does not wait. Other devices read lock-free rings and drop or pad so they stay near the clock. With no device, a timer thread runs 512-frame buffers and uses a blocking lock.

`sample_rate` is the requested rate if the clock device supports it, otherwise the device default, otherwise 44100. The callback's scratch `Vec` is pre-sized (`16384` frames times channel count) so a normal buffer does not allocate. It resizes only if a device asks for more than that.

`Engine::process` (`engine.rs`) splits any callback longer than the mixer's internal `BLOCK` into parts. Deck audio stays at the file's sample rate. Playback uses `ratio = source_rate / engine_rate`.

### The contract, in the file that does the work

The module comment at the top of `engine.rs`:

> Nothing here allocates or locks. Tracks arrive over a wait-free queue and replaced or ejected tracks go back over another, so they are freed off this thread.

Mechanics behind that sentence:

- Commands (`Load`, `Analysed`, …) arrive on an `rtrb` ring (`EngineInput`). The loader thread is the only one that locks; the callback only pops.
- A replaced `Arc<Track>` goes back as `Returned::Done` and is dropped on the loader thread (`collect_garbage`), not in the callback.
- Controls are `ControlHandle` reads: lock-free atomics (`crates/control`).
- `Track::beat_at` is documented as allocation-free so the callback may look up the grid (`track.rs`).
- Ableton Link on the callback only captures and commits a session state. Sockets are opened elsewhere (`link.rs`).
- Xruns are counted, not logged. The error callback can be the audio thread (`Health::stream_error` in `output.rs`).

### Loading without a stall

`loader::load` puts an `Audio` on the deck as soon as the file is open and the length is known (`Command::Load`). `Decoder::run` (`decode.rs`) keeps filling `OnceLock` chunks of 65536 frames while the deck plays. `AudioWriter::flush` publishes a chunk and bumps `decoded` with an atomic. `Audio::frame` returns silence for a chunk that is not ready. A newer load for the same deck wins via an `AtomicU64` generation (`Shared::is_latest`); the callback never waits to find out.

When analysis finishes, `Command::Analysed` replaces the `Track` only if the `Audio` arc is the same one, so a finished analysis cannot swap in a different recording under a playing deck.

### The mix

Per sample in `Engine::process`: pregain, then `Isolator` (Linkwitz–Riley, crossovers at 246 Hz and 2484 Hz, a band at gain 0 is a true kill — `dsp.rs`), then a filter crossfaded by the quick-effect amount, then sculpt, then a block of deck effects. Channel fader × crossfader × duck sum into main. Crossfader shapes are constant-power, linear, or a scratch curve that stays full until a cut-in. Orientation is left, right, or centre. An external-mixer mode skips EQ, faders, crossfader, cue blend, master effects, and the limiter: the controller's own mixer is doing that job.

Headphone outputs are a constant-power blend of cue and main, or split cue-left / main-right. Booth is the main mix before the master fader, through a room EQ.

### What still allocates

`KeyShifter` scratch buffers start at 4096 frames and can `resize` if a callback is larger (`keyshift.rs`). That is the same class of leak Mixxx documents for Rubber Band: the steady path is preallocated, a surprising buffer size is not. The engine mutex itself is try-locked from the callback; `process` does not lock it again.

## Comparison

| | Mixxx | openDJ |
|---|---|---|
| Clock | PortAudio clock-reference callback | First master cpal device |
| If the engine is busy | Not a try-lock; the callback *is* the engine | `try_lock` then silence |
| Buffer cap | 8192 frames, allocated up front | Scratch vec pre-sized; engine splits into `BLOCK`s |
| Source audio | LRU chunks from a decoder thread; miss = silence | In-memory chunks published while decoding; miss = silence |
| Seek / loop | Queued, applied only on the engine thread | Control edges handled at the start of `process` on the callback |
| UI playhead | `VisualPlayPosition` ring, engine thread writes | `VisualPositions` seqlock, engine thread writes (`visual.rs`) |
| Logging an xrun | Disabled unless developer mode | Counted, not printed |

The structural lesson is the same. The callback owns playback. Everyone else posts a message or writes an atomic. Memory the callback will touch is allocated before the callback starts, or published so the callback only reads it.

## What we should take

- Decide the maximum callback size and allocate every mix buffer to it at startup. Do not grow vectors because a device opened at a new latency.
- One clock device runs the engine. Every other output follows it. Do not run two engines.
- Decode off the callback. Publish samples in chunks the callback can miss (silence) rather than wait.
- Apply seeks, loop edits, and cue jumps on the callback, from a queue drained at the start of the buffer. The GUI never moves the playhead itself.
- Treat logging, heap allocation, and any lock the UI might hold as bugs on this thread. Count xruns; print them later.
- Try-lock plus silence (openDJ) is a reasonable way to survive a mistaken lock on the engine. Mixxx's approach — the callback is the only owner, so there is nothing to lock — is stricter and worth aiming at for the mix itself. Loading can be the one place a try-lock exists, as Mixxx does with `m_pause`.
