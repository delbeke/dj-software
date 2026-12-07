# Lessons for our engine

Ranked from "build it this way" to "do not do this yet." Nothing here chooses a language or a UI toolkit. The chapters are the evidence: [audio](01-audio-callback.md), [loops](02-looping.md), [pitch](03-pitch-lock.md), [waveforms](04-waveforms.md), [analysis](05-analysis.md), [sync](06-sync.md), [cues](07-cues-quantize-slip.md), [controllers](08-controllers.md).

Clones this is based on: Mixxx `4abcd9b`, openDJ `ce6e6cc` (both 2026-12-07).

## Licence, first

Mixxx is GPLv2. openDJ is GPL-2.0-or-later, and its binaries are GPL-3 because of Slint. These notes are our words. Copying their source, their controller XML, their JavaScript mappings, or their shader would make this project a derivative work under the GPL.

Safe to carry across: the shape of the problem, the split between threads, the names of failure modes, and algorithms we reimplement (crossfade a loop join, proportional phase bend, peak-hold waveform buckets). Not safe: pasting files, wrapping their crates as our engine, or shipping their `res/controllers` tree.

openDJ's decision to speak Mixxx's `[Group],key` names is a compatibility idea, not a requirement to import Mixxx. Using the same names in our own control table is fine. Embedding their host so their files run is a later, explicit licence decision.

## Build these first

These are the contracts the rest of a DJ app hangs on. Both codebases agree.

1. **The callback is the only owner of playback.** Preallocate every mix buffer to a hard maximum. Decode on another thread. The callback reads published chunks and treats a miss as silence, not as a wait. Seeks and button edges are queued and applied at the start of the buffer. Count xruns; do not log them on this thread. See [01-audio-callback](01-audio-callback.md).

2. **One control table.** Group + name + atomic double. The UI, a test, and a future MIDI port write the same names. The callback holds pointers, it does not look names up per buffer, and it does not emit UI signals. See [08-controllers](08-controllers.md).

3. **Tempo and pitch are different numbers** from the first scaler, even if pitch is ignored at first. Scratch and extreme speeds use a linear interpolator. A stretcher is a mode, and it is reset on a real seek (crossfaded) but not on a loop wrap. See [03-pitch-lock](03-pitch-lock.md).

4. **Loops wrap the source read, then crossfade.** The stretcher consumes already-wrapped audio, or it wraps its own read head and treats that wrap as a continuation. Loop length stays exact across frame rounding. Beat-aligned points are either computed off the callback or read from a wait-free grid. A roll deletes itself. See [02-looping](02-looping.md) and [07-cues-quantize-slip](07-cues-quantize-slip.md).

5. **Publish position and velocity, let the UI extrapolate.** Cap the extrapolation. Wrap the drawn head inside an active loop. Store waveform peaks (and per-band energy) at analysis time; do not scan the file to paint. See [04-waveforms](04-waveforms.md).

## Build these as soon as two decks exist

6. **Sync is a seek once, then a small bend.** Match octave (70 vs 140). Process the leader first in the buffer. Stop correcting while the user nudges, and keep their offset. Quantize (where a cue lands) is a different switch from sync (who we follow), and a quantized jump should still land on the leader's phase. See [06-sync](06-sync.md).

7. **Cues store exact positions.** Quantize is applied at the gesture. A press in the second half of the beat schedules the jump and lets the current audio finish. Slip is a second playhead that integrates every buffer; release is one seek. Draw the ghost. See [07-cues-quantize-slip](07-cues-quantize-slip.md).

8. **Analysis is a pipeline on a worker, with a versioned result in the library.** Fast DSP grid first, heavier model second, and the deck must play if the model is missing. Fixed vs flexible grid is per track. Batch work yields to interactive work; it does not have to stop just because a deck is playing, but it must be able to. See [05-analysis](05-analysis.md).

9. **Nudge, touch-scratch, and absolute scratch are three engine inputs.** Mappings report the gesture. Soft takeover is part of the control table, including the fast-sweep exception. Lights are listeners of the same controls. See [08-controllers](08-controllers.md).

## Copy the idea, not the constants

| Idea | Where it showed up | What not to freeze |
|---|---|---|
| Source-domain loop crossfade | Mixxx `ReadAheadManager`; openDJ `Declick` ~6 ms | The fade length. A few milliseconds, then listen |
| Stretcher read head wraps with the loop | openDJ `KeyShifter::render` | Their Signalsmith patch. Any stretcher needs the same rule |
| Spread FFT work across the block | openDJ `splitComputation` note | The library. The rule is "no deck may spend a whole FFT in one buffer" |
| Band colours use the EQ crossover | openDJ isolator at 246 Hz / 2484 Hz; Mixxx Bessel at 600 Hz / 4 kHz | The Hertz. The rule is "one crossover, shared" |
| Playhead latency compensation | Mixxx callback-to-DAC + vsync; openDJ 0.1 s cap | Which clock. Do compensate, and do cap |
| Octave sync | Both | The bend cap (Mixxx ±5% slew-limited, openDJ 3%). Start small |
| Pending cue when the press is early | openDJ `PendingHotcue` | |
| DSP grid, then a neural refine, with fallback | openDJ Beat This! after the Ellis tracker | The model file. Queen Mary-class DSP is a fine first grid |
| Yield policy with three settings | openDJ slow / pause / keep going; Mixxx "loaded track jumps the queue" | Use both: interactive outranks batch, and batch can be throttled while playing |

## Do not take

- **Mixxx's beat-loop lookup that may lock on the callback.** The comment in `loopingcontrol.cpp` is a bug report. Compute the points off-thread or make the grid immutable and wait-free, as openDJ requires of `Track::beat_at`.
- **Resetting the stretcher on every loop edit.** openDJ's test `loop_controls_do_not_interrupt_audio_before_the_loop_boundary` is the contract: an edit still ahead of the read head is inaudible.
- **Full-file decode as the only plan, or streaming as the only plan.** Mixxx's chunk cache scales to long recordings and keeps the callback small. openDJ's in-memory chunks make hot cues and sample-zoom simple and cost RAM (stereo float, the whole file). A deck that plays club tracks can start with published chunks and a bounded cache; sample-accurate zoom can demand the region it is showing. Pick the bound on purpose.
- **A phase vocoder under a scratching hand.** Both engines drop to linear interpolation while the platter is held. Rubber Band during scratch is an open TODO in Mixxx, which is evidence it is not the default.
- **Logging, heap growth, or a mutex shared with the UI inside the callback.** Both codebases document the leaks they still have (Rubber Band rate-change allocation, `KeyShifter` buffer resize on an oversized callback, Mixxx's load mutex). Treat those as the list of things to design out, not as permission.
- **Vendoring either engine.** A dependency on Mixxx's libraries or on `opendj-engine` is a GPL dependency and a coupling to their control names, their sample format, and their release cycle. Reimplement the contracts above in our tree.

## A shape that fits the lessons

Not a stack choice. A boundary choice.

```text
GUI / MIDI / tests
        |  atomic controls, queued commands
        v
   audio callback
        |-- drain commands (seek, cue, loop edit, sync engage)
        |-- read source chunks (miss = silence)
        |-- wrap loops and apply slip bookkeeping
        |-- stretch or interpolate
        |-- EQ, fader, crossfader, sum
        |-- publish position, velocity, meters
        v
   device output

workers (never the callback):
   decode, analysis, waveform peaks, controller scripts, library writes
```

Language is open. Mixxx shows the design survives C++ and a large legacy surface. openDJ shows the same design fits a single realtime type plus workers, with the compiler's help on "who owns the track." Either can host this boundary. The boundary is the part that is expensive to add later: once seeks happen on the UI thread, or the stretcher does not know about loops, every feature after that is a click.

## How to test, stolen from their tests

Write these before the UI exists. They are the ones both projects ended up needing:

- A sine through a tempo change with key lock on stays at the same frequency; with key lock off it moves. One semitone is `2^(1/12)`.
- A loop wrap, a cue jump, and a beat jump stay under a roughness ceiling, with and without the stretcher.
- Halving a loop before the playhead reaches the old end does not glitch a key-locked deck.
- Sync of 140 against 70 lands on double-time. After engage, drift is bent, not seeked, for a small error.
- A hot cue pressed just before the beat does not seek early; audio runs until the beat.
- A loop roll returns to where the track would have been, and it does not leave the loop enabled.
- A cache miss or a not-yet-decoded chunk is silence with a fade, not a block and not a click on the next hit.

## What this pass left open

- Library import (Rekordbox, Traktor, Serato) and USB export. openDJ's `crates/plugins` and `crates/export` are the tour when we care. Mixxx's cue and beat blobs in SQLite are the schema lesson.
- Stems, effects racks, automix, recording. They sit on the same callback contract; they do not change it.
- Our own layout and the accents that are the reason to write this software. Those come after the callback can loop, lock pitch, and stay in time. The chapters above are the parts that are not accents — they are the floor.
