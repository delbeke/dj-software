# Seamless looping

A loop that clicks, or that drifts by a fraction of a beat every bar, is unusable. The wrap has to happen inside the buffer that is already being filled, on the same samples the time-stretcher will read, and the splice has to be crossfaded.

Clones: Mixxx `4abcd9b`, openDJ `ce6e6cc`.

## The problem

Three things go wrong if looping is "seek when the UI notices we passed the end":

1. The seek lands a buffer late, so the loop is long by one period and then short, and it walks.
2. The time-stretcher has already been fed samples from past the out-point. The playhead draws a loop; the speakers play straight through.
3. A hard splice at the join clicks, especially with key lock on, because the stretcher's window was seeded with a discontinuity.

Both codebases wrap in the source-sample domain, before (or inside) the stretcher, and both crossfade the join.

## Mixxx

### Who owns the loop

`LoopingControl` (`src/engine/controls/loopingcontrol.cpp`) does not move audio in `process`. It stores the in and out points and answers one question for the reader: "if I keep going, where is the next trigger, and where do I jump?"

`nextTrigger` (`readaheadmanager.cpp` calls it):

- Forward: trigger at loop-out, target loop-in.
- Reverse: trigger at loop-in, target loop-out.
- Repeat with no loop: trigger at the file end (or the start, in reverse).

Beat loops (`slotBeatLoop`) use sizes from 1/32 to the max beat size. Negative beat loops are rejected. Halve and double only change `beatloop_size`; a size-change slot rebuilds the loop. `slotLoopScale` refuses a result shorter than `kMinimumAudibleLoopSizeFrames` (150) or past the file end. A loop under 150 frames is treated as inaudible — easy to create with quantize — and is pushed to the next beat or forced to 150 frames. Zero-length loops are forced to one frame so they can still be edited. Inverted loops (end before start) are reset and disabled.

Reloop (`slotReloopToggle`): if the loop is on, turn it off (and if it was a roll, also turn slip off). If it is off, turn it on. If the playhead is already past the out-point, jump to the in-point. A loop that sits entirely ahead of the playhead is armed and does not jump.

A seek that leaves the loop disables it, unless slip is on and the loop is not a roll (`notifySeek`: "Leave loop alone if we're in slip mode").

`setBeatLoop` looks up the beat grid with a call the file itself marks as not realtime-safe (`Beats` can lock). The points are then plain numbers for the reader.

### The wrap is a clamp, then a jump, then a fade

`ReadAheadManager::getNextSamples` (`src/engine/readaheadmanager.cpp`) is the only way a scaler reads source samples.

- If a loop or cue trigger falls inside the requested read, the read is shortened to the trigger. Scalers are told they may get fewer samples than they asked for and must call again (`enginebufferscale` comments, linear scaler).
- On the trigger, the position jumps to the target. Rounding up to a frame can overshoot by one frame; that overshoot is added to the new position so the loop length stays exact. The comment walks a 2.2-frame loop.
- Click avoidance is a source-domain crossfade: `preseek_samples` from before the loop-in are read into `m_pCrossFadeBuffer`, and `SampleUtil::linearCrossfadeBuffersOut` blends them into the samples that end at the loop-out. If the fade would start where there is no audio, the fade is shortened. If nothing can be faded, the buffer ramps to zero.
- A cache miss writes silence, then the next successful read ramps up from zero, because a hard edge against that silence pops.

The scaler never resamples across the boundary as a special case. Linear, SoundTouch, and Rubber Band all call `getNextSamples` for unscaled samples, then stretch what they were given. SoundTouch and Rubber Band treat a single zero-length read as normal (a reloop, or a loop that just moved) and only pad silence if zeros repeat.

`EngineBuffer` maps consumed frames back through a read log (`getFilePlaypositionFromLog`), so the playhead follows the wrap even though the scaler saw one continuous buffer.

Repeat at the file boundary does not crossfade on purpose: the code assumes the track's own samples already head toward zero (`enginebuffer.cpp`).

### Quantize and reverse

- A reverse beat loop is placed one length to the left, so the out-point sits nearest the playhead.
- Quantize can put the in-point on a beat ahead of the playhead (a "catching loop").
- While adjusting the in-point in reverse, releasing the button jumps to the out-point so the loop is not disabled. That jump is skipped when quantize and a real grid would already have placed the point ahead in time. The forward case is symmetric.
- Phase sync inside a loop uses modulo (`getSyncPositionInsideLoop`) so a quantized seek does not land on the exact end, which `notifySeek` would treat as leaving the loop.

## openDJ

### Points are numbers by the time the callback sees them

Loop bounds are *applied* on the audio thread, but the UI only writes controls. At the start of each buffer, `Deck::handle_controls` (`crates/engine/src/engine/deck.rs`) turns button edges into `loop_start` / `loop_end` (seconds) and `loop_enabled`.

| Control | Behaviour |
|---|---|
| Beat loop of N | If starting, snap the start (`snap`), end is N beats along the grid. The same size again turns the loop off |
| Halve / double | Change `beatloop_size`. If the loop is on, move the end only |
| Loop in / out | In disables, snaps a start, and waits. Out snaps an end past that start and enables. `beatloop_size` is not rewritten |
| Reloop | On turns it off. Off re-enables, and seeks to the start if the playhead is outside |
| Move / scale | Move shifts both ends (a playing loop uses `jump`, which carries the loop). Scale moves the end |
| Seek outside | A jump that leaves the loop turns the loop off |

`snap` uses the beat grid when quantize is on. `point_step` is the quantize size clamped to at most one beat, so a loop start is not pulled back a whole bar.

The grid lookup is the part that must not allocate. `Track::beat_at` is written so the callback can call it (`track.rs`). Mixxx made the opposite call: beat-loop placement may lock, and the comment admits it.

### Audible head

In the per-frame loop of `Engine::process` (`engine.rs`): forward playback that reaches `loop_end` subtracts the loop length; reverse playback that crosses `loop_start` adds it. That is a modulo, not a "subtract until inside" loop, so a very short loop cannot ask for hundreds of iterations in one buffer.

If the stretcher is not running, a `Declick` of about 6 ms (`DECLICK_SECONDS`) fades the audio that would have continued past the boundary.

### Stretcher head — the part that makes key lock loop

`KeyShifter::render` (`crates/engine/src/keyshift.rs`) wraps reads at the loop end itself. The comment at the wrap helper: reads wrap at the loop's end and fade the same way the deck does.

When the audible position jumps backward by one loop length, the stretcher's `read_pos` is carried back with it ("The loop wrapped: carry the read position back with it") instead of treating the jump as a seek. A seek would reset the stretcher and click.

A loop *edit* (halve, double, move the out-point) resets the stretcher only if the old or new end has already been fed into it. If every affected end is still ahead of `read_pos`, the buffered audio is identical and a reset would skip for a change the listener has not reached yet. `loop_controls_do_not_interrupt_audio_before_the_loop_boundary` in `engine/tests.rs` locks that: halve, double, and loop-in before the boundary change a key-locked signal by less than `1e-4`.

`jumps_and_loops_do_not_click` checks beat jumps, cues, and loops stay under a roughness ceiling with and without key lock.

### Rolls, and what scratch does

A loop roll (`deck.rs`) is a beat-quantized loop held for the lifetime of the button, with slip storing where the track would have been. Release clears `loop_enabled` and, in slip, jumps back. `reverseroll_and_loop_rolls_return_to_the_slip_position` asserts the return and that the roll does not leave the loop on. Details are in [07-cues-quantize-slip](07-cues-quantize-slip.md).

Scratch does **not** disable the loop. The wrap still runs, so a scratch inside a loop stays inside it. Scratch does bypass the stretcher (`can_shift` requires the platter not held). In slip mode the platter is a "trick": letting go returns to the shadow playhead. Without slip, the scratched position is kept and the loop keeps wrapping it.

`looper.rs` is a different feature: a deck with no track records bars of the mix into a ring. It is not the beat-loop implementation.

## Comparison

| | Mixxx | openDJ |
|---|---|---|
| Where the wrap is decided | `ReadAheadManager`, before any scaler | Audible head in `Engine::process`; stretcher head in `KeyShifter::render` |
| How the join is hidden | Linear crossfade of source samples around the trigger | ~6 ms declick, also inside the stretcher's `Wrap` |
| Short-loop cost | Read is clamped; scaler calls again | Modulo (`rem_euclid` on the stretcher read) |
| Beat grid on the callback | `setBeatLoop` may lock; comment says so | Grid lookup is required to be allocation-free |
| Loop edit while key-locked | Scaler sees already-wrapped, already-faded samples | Stretcher is not reset if the edit is still ahead of its read head |
| Scratch inside a loop | Scratch forces the linear scaler; the loop trigger still clamps the read | Loop stays on; stretcher turns off |

## What we should take

- Wrap the source read, not the output buffer. The stretcher must be fed already-wrapped audio, or it must wrap its own read head and *not* treat that wrap as a seek.
- Crossfade the join in source samples. A few milliseconds is enough; a hard splice is not.
- Keep loop length exact across frame rounding. Mixxx's one-frame overshoot correction is the bug to remember.
- Compute beat-aligned points before the callback, or make the grid read wait-free. Do not lock the beat map from the audio thread.
- Do not reset a time-stretcher for a loop edit the playhead has not reached. openDJ's "change is still ahead" test is the right contract, and it is worth a unit test that compares the signal.
- Modulo, not a subtract loop. A 1/32-beat loop at a slow tempo can otherwise spin inside one buffer.
- A roll is a loop plus a hidden playhead, and it must remove itself. Leaving it on traps the deck. See the slip chapter.
