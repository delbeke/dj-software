# Hot cues, quantize, slip, and loop rolls

These are one mechanism wearing four names. A cue is a stored position. Quantize chooses which position gets stored or jumped to. Slip is a second playhead that keeps walking while the audible one does a trick. A loop roll is a loop that exists only for the length of a button, and slip is how the deck knows where to land when the button comes up.

Clones: Mixxx `4abcd9b`, openDJ `ce6e6cc`.

## The problem

- A cue set "where I pressed" is late. A cue set on the nearest beat can be early or late depending on which side of the beat the press fell.
- A jump that waits for the next beat must not stop the audio that is already playing. The press is a promise, not a seek.
- A loop roll that does not restore the original timeline traps the mix. A loop roll that restores too early throws the DJ out of the phrase they were in.
- Slip has to survive seeks that are part of the trick (the roll, the cue hold) and must not treat a normal pause as a trick.

## Mixxx

### Cues

`CueControl` (`src/engine/controls/cuecontrol.cpp`). Up to 36 hot cues (`kMaxNumberOfHotcues` in `src/util/defs.h`). Index 36 is the main cue.

Each `HotcueControl` is a slot with status `Empty`, `Set`, or `Active` (a saved loop cue while that loop is enabled). The controls are the usual set: set, goto, goto-and-play, goto-and-stop, goto-and-loop, activate, preview, clear, colour. `HotcueSetMode` is Auto, Cue, or Loop. Auto stores a loop cue if a loop is set, otherwise a regular cue.

The main cue is `cue_point` on the track. Intro and outro each have a start and an end, with set, clear, and activate. `SeekOnLoadMode` chooses where a newly loaded track parks: main cue, 0:00, first sound, intro start, or the first hot cue. First-sound placement comes from `AnalyzerSilence` ([05-analysis](05-analysis.md)).

### Quantize

The control is `quantize`. `CueControl::quantizeCuePoint` snaps to `Beats::findClosestBeat` when quantize is on and that beat is still inside the file. **Stored** cue positions are never rewritten by quantize. The value shown while quantize is on is the snapped one; the saved position stays exact (comment in `cuecontrol.cpp`). Setting a cue uses the quantized play position. A jump to a cue while stopped and quantized is left to `EngineBuffer`, which phase-seeks more precisely than the cue's own snap.

### Slip

`SlipModeState` (`src/engine/slipmodestate.h`): `Disabled`, `Armed`, `Running`. Armed means slip was turned on during a loop; the hidden position starts running when that loop ends.

`EngineBuffer::processSlip` (`enginebuffer.cpp`): enabling `slip_enabled` copies the play position into `m_slipPos` and stores the rate. Each buffer adds `frames * slipRate`. If a normal loop or repeat was already on before slip, and this is not a loop roll, the slip position is wrapped by that loop and the state is `Armed` (loop) or `Running` (repeat). Otherwise the slip position runs free.

Disabling slip seeks back to `m_slipPos`, unless `slipQuitAndAdopt` was set, in which case the slipped position is kept. The audible playhead is what the scaler reads. The slip position is bookkeeping, plus the ghost marker on the waveform (`VisualPlayPosition` carries it).

### Loop rolls

Sizes match the beat-loop sizes (`LoopingControl::s_dBeatSizes`): 1/32 through 512. Each size has `beatlooproll_<size>_activate`, a reverse-anchored variant, and `beatlooproll_activate` for the current size.

`slotBeatLoopActivateRoll`: save the previous loop, turn slip on, start a beat loop of that size. Rolls can stack. Release pops the size. If the stack is empty, slip turns off — which seeks back to the hidden position — and the previous loop is restored. If another roll is still held, the deck returns to that size.

`slotBeatLoopToggle` while a roll is active calls `slipQuitAndAdopt`: the roll becomes an ordinary loop, and releasing the button does not seek back. That is the "I meant to keep this" gesture.

## openDJ

### Cues

Hot cues live on the deck controls and are restored from the library when the track loads (`apply_commands` in `engine.rs`). An empty pad, pressed while a loop is playing, saves that loop (`HOTCUE_LOOP` in `deck.rs`) unless another pad already holds the same loop. Pressing the pad of the loop that is currently playing turns the loop off. A cue outside the active loop seeks, and a seek that leaves the loop ends it (`seek`).

The main cue: on a paused deck, `cue_spot` snaps to `point_step` and moves the deck there. On a playing deck, CUE returns to `cue_point`. Holding CUE to preview is a separate control (`cue_previews_while_held_unless_set_and_return`).

### Quantize, including the late press

`resolve_hotcue_launches` (`engine.rs`): if quantize or sync is on and the press falls in the second half of the quantize step — the *next* point is nearer — the old audio keeps playing and the cue is stored as `PendingHotcue` until that time. A play or CUE version change cancels it. Otherwise `launch_hotcue` seeks immediately.

That pending launch is the behaviour DJs mean by "the cue caught the beat" when they pressed slightly early. `a_playing_deck_runs_on_while_its_hot_cue_waits` and `a_synced_hot_cue_waits_for_the_upcoming_quantize_point` lock it. A saved loop waits the same way (`a_synced_saved_loop_waits_for_the_upcoming_quantize_point`).

`point_step` clamps the quantize size to one beat for *setting* a point, so a cue is not stored a bar away. Jumps while another deck plays still use the full quantize size and then slide at most half a step onto the leader (`land_in_phase`, [06-sync](06-sync.md)).

### Slip

`slip: Option<f64>` on the deck (`deck.rs`) is the silent playhead in source frames. It advances only while the deck was playing (`slip_moving`). `process` adds `forward_speed` each buffer and publishes `slip_position` (−1 when idle) for the waveform ghost.

`slip_trick` is true for scratch, scrub, reverse, an enabled loop, a held slip cue, or a pause that is not the end of the track. When the trick ends, `set_seconds` jumps back to the shadow. Turning slip off mid-loop jumps back and clears the loop if the shadow is outside it (`slip_switched_off_mid_loop_returns_and_ends_the_loop`).

`slip_mode_leaves_a_paused_deck_and_plain_jumps_alone`: a scratch on a paused deck, and a plain beat jump, do not slip. The shadow is for tricks, not for navigation.

In slip mode, holding a hot cue on a playing deck sets `slip_cue` and returns to the shadow on release.

### Rolls

Rolls are in `deck.rs`, not in `looper.rs`. A roll pad sets a beat-quantized loop, sets `rolling`, and enables the loop while the button is held. Release clears `loop_enabled`. With slip on, the return position is the shadow, which has been advancing at the pre-roll speed the whole time. `reverseroll_and_loop_rolls_return_to_the_slip_position` checks a reverse roll and a half-beat roll, and checks that the roll does not leave `loop_enabled` set.

Loop rolls, reverse-roll, freeze, and the slicer all set a loop, so they count as slip tricks when slip mode is on.

## Comparison

| | Mixxx | openDJ |
|---|---|---|
| Hot cues | Up to 36 slots, plus main / intro / outro | Pads on the deck, restored from the library; a pad can store the current loop |
| What quantize rewrites | The position used to *set* or *show*, not the stored sample | The snap used to set; a late press becomes a pending launch |
| Early press | Nearest beat at the moment of the set | If the next point is closer, audio continues until that point |
| Slip clock | `m_slipPos += frames * rate` on the callback | Shadow frame advanced by `forward_speed` while the deck was playing |
| Roll | Enables slip, stacks sizes, restores the previous loop | Held beat loop; release clears it; slip supplies the return |
| Keep the roll | `slipQuitAndAdopt` | Not the same control; turning the loop into a normal loop is the nearby gesture |
| Paused scratch | Slip position still exists, but transport is stopped | Explicitly not a trick |

## What we should take

- Store cues as exact positions. Quantize at the moment of the gesture. Do not bake a snap into the saved cue, or turning quantize off cannot recover the original point. Mixxx is strict about this.
- A press in the second half of a beat should schedule the cue, not seek late. The deck keeps playing until the boundary. openDJ's `PendingHotcue` is the behaviour to copy, and it needs a cancel when play state changes.
- Slip is a second integrator, not a bookmark. It moves every buffer at the speed the track *would* have had. The audible head is allowed to loop, reverse, or sit on a cue. On release, one seek.
- A roll must remove its own loop. Restoring the previous loop (Mixxx) is better than leaving the deck wherever the roll ended.
- Give the user a way to adopt the trick position (`slipQuitAndAdopt`). Without it, the only way to keep a roll is to turn slip off at the right moment, which is a race.
- Do not slip a paused deck or a deliberate beat jump. Those are navigation.
- Draw the shadow. Both projects publish it next to the real playhead ([04-waveforms](04-waveforms.md)). A slip the user cannot see gets released into the wrong phrase.
