# Pitch lock

Pitch lock (key lock) lets the tempo fader change speed while the musical key stays put. It is a time-stretch problem with a DJ-shaped constraint: the stretcher must be cheap enough for every playing deck, every buffer, and it must get out of the way the moment the user scratches.

Clones: Mixxx `4abcd9b`, openDJ `ce6e6cc`.

## The problem

A naive resample uses one ratio for both time and pitch. Moving the tempo fader then shifts the key, which is sometimes what a DJ wants (turntable style) and often not (beatmatch a vocal without chipmunking it).

Once stretch and resample are separate, new problems show up:

- The stretcher has latency and internal state. A seek, a loop wrap, or toggling key lock mid-phrase clicks if that state is thrown away at the wrong time.
- Scratching and very fast or very slow playback are outside what a phase vocoder sounds good at. Those paths need a cheap interpolator.
- "Lock" is ambiguous: lock the track's original key, or lock whatever key is sounding right now?

## Mixxx

### Two ratios

`KeyControl::PitchTempoRatio` (`src/engine/controls/keycontrol.h`):

- `tempoRatio` — the speed slider (or `vinylcontrol_rate` when vinyl control is on).
- `pitchRatio` — what `EngineBuffer` uses for pitch. Unlocked, it equals `tempoRatio`.
- `pitchTweakRatio` — the offset from the speed slider, driven by `pitch_adjust`.

`pitchRatio = pitchTweakRatio * speedSliderPitchRatio` (`keycontrol.cpp`). Modes in `src/engine/defs_keylock.h`:

- **Lock original key.** On enable, `speedSliderPitchRatio` becomes 1 and `pitch_adjust` is cleared. The fader changes tempo; pitch stays at the file's key.
- **Lock current key.** On enable, `speedSliderPitchRatio` freezes at the current `tempoRatio`. The key you hear now stays, and further fader moves do not add to it.

Unlock either resets to linear pitch (`ResetLockedKey`) or folds the locked offset into the pitch knob so the knob does not jump (`KeepLockedKey`).

`getPitchTempoRatio` applies pending widget updates through atomics so the callback does not depend on a queued slot having run. Tempo 0 skips the math: no transport, no pitch.

### The scaler interface

`EngineBufferScale` (`src/engine/bufferscalers/enginebufferscale.h`):

- `baseRate` — track sample rate / output sample rate.
- `tempoRatio` — track time per real time. Clamped to `kMaxTempoRatio = 100` (scratch headroom) and `kMinTempoRatio = 0.010` (below that, SoundTouch stutters and playback is treated as stopped).
- `pitchRatio` — pitch independent of tempo. 2.0 is one octave up.
- `scaleBuffer` returns how many *input* frames were consumed. That count may be fractional.
- `clear()` flushes scaler state after a seek.

`EngineBuffer` (`enginebuffer.cpp`) owns all three implementations. `m_pScaleVinyl` is always the linear scaler. `m_pScaleKeylock` follows the preference:

| Setting | Implementation |
|---|---|
| SoundTouch | `EngineBufferScaleST`: tempo, a resample `rate`, and pitch are separate SoundTouch calls. Direction is the sign of tempo |
| Rubber Band, faster | R2-style time ratio and pitch scale |
| Rubber Band, finer | Finer engine, channels processed together (mono-compatible) |
| Rubber Band, short window | Finer plus a short window |

The default key-lock engine is Rubber Band "faster" when Rubber Band is compiled, otherwise SoundTouch. The active engine is swapped when the preference changes.

Linear interpolation ignores pitch. Its rate is `baseRate * tempoRatio` only. It can ramp through zero (`do_direction_change`). The other scalers cannot reverse through a stop.

### When the expensive scaler is used

`processTrackLocked` picks the scaler:

- Independent pitch/tempo when key lock is on, or when key lock is off but pitch and tempo differ by at least about one cent (`kLinearScalerElipsis`). Key lock stays on the independent scaler even when the ratios happen to match, so crossing unity does not click.
- Linear when scratching, or when speed is above 1.9× or below 0.1×. Pitch is forced equal to speed. The comments say SoundTouch sounds bad there, and Rubber Band can reallocate at very slow speeds because the buffers were only preallocated down to 0.1×. There is a TODO to let Rubber Band keep key lock during scratch.
- Stopping (speed goes to 0) reads one buffer into a crossfade buffer and `clear()`s the scaler.

Hot-swap while the deck is moving: run the old scaler for one callback into a crossfade buffer, `notifySeek` to put the read-ahead manager back (that read advanced it), install the new scaler, `clear()` it, then fade the new buffer in over the saved one.

### Seeks

Seeks are queued and applied only on the engine thread (`processSeek` → `setNewPlaypos`). If audio was moving, one buffer of the old scaler is kept for a crossfade, the read position jumps, then `clear()`:

- Linear drops the fractional cursor.
- SoundTouch calls `clear()`. Older SoundTouch versions then need hundreds of frames of silence to cancel filter delay; newer ones correct that internally. A TODO notes that pitch changes can still shift audio by up to about ±2000 frames, and that shift is not compensated.
- Rubber Band `reset()`s and feeds `getPreferredStartPad()` frames of silence so the first transient is not faded in. The start delay is dropped on the next retrieve.

The crossfade hides the discontinuity. The scaler does not carry state across the jump.

Scratching never uses SoundTouch or Rubber Band. `RateControl` sets `is_scratching`; pitch is replaced with speed; the linear scaler runs. The class comment says linear is faster and sounds better for scratching.

## openDJ

### One stretcher, used only when it is needed

Key lock is Signalsmith Stretch (`crates/engine/src/keyshift.rs`), via a patched copy of the `signalsmith-stretch` crate. The patch turns on `splitComputation` (`third_party/signalsmith-stretch/OPENDJ.md`): each block's FFT is spread over the ~30 ms interval instead of landing entirely in the one buffer where the block starts. Without that, key-locked decks whose blocks lined up spiked the worst-case callback. The cost is one extra interval of output latency. The note in that file says to drop the fork once upstream exposes the flag.

`transpose_factor` is `2^(semitones/12)`, multiplied by speed unless `keylock` is set. So:

- key lock holds pitch while tempo changes
- `pitch` is extra semitones on top (the deck clamps key steps to ±6; matching another deck's key moves at most 2 semitones — `KEY_MATCH_RANGE` in `engine.rs`)

The heard position stays `pos`. The stretcher reads ahead by its input latency plus output latency times speed (`lead` in `KeyShifter::render`).

### When it is bypassed

`can_shift` (`engine.rs`): both the engine speed and the playback speed are forward and at most `MAX_RATE` (4), the platter and scrub are not held, and this is not a fast search. Scratch, search, and reverse play as a record. The comment says that is intentional.

At speed 1 with key lock and no semitone shift, the stretcher is not engaged (`needed`). After it stops being needed it stays alive for `SHIFT_LINGER_SECONDS` (1 second) so a quick toggle does not re-seed. Entering and leaving crossfades over the same ~6 ms declick used for loops (`ShiftFade`).

`key_lock_and_key_shift` in `engine/tests.rs` is the audible contract: +6% tempo without lock moves a 440 Hz tone to about 466 Hz; with lock it stays at 440 Hz; one semitone up is 466 Hz. `rapid_key_lock_toggles_do_not_interrupt_audio` checks that toggling key lock at unity speed does not change the direct signal. `stretcher_lets_go_once_key_lock_is_off` checks the linger, then the release. `key_lock_holds_through_nudges_without_clicks` checks jog and platter touch while key-locked at +4%.

A jump while shifting is faded inside `KeyShifter` (render the tail, reset, seek), not by a second declick in the deck.

### Loop wrap is not a reset

Covered in [02-looping](02-looping.md): if the playhead jumped backward by exactly one loop length, `read_pos` moves with it and the stretcher keeps its state. That is the difference between a seamless key-locked loop and a click every bar.

### Gapless handover

`Engine::start_gapless` lets a playing, non-looping, forward deck read past its end into the next track (`Joined` frames, with sample-rate conversion when the files differ). `hand_over` starts the next deck at that overrun. If the stretcher is active it is moved onto the next deck and `KeyShifter::carry_over` rebases `read_pos` into the next file's rate, so there is no re-seed at the join. Reads just after the join still hear the previous track for about a second. The test is `gapless_tracks_join_without_a_click` in `crates/app/src/automix.rs`, not in the engine test module. It is the same class of bug as a loop wrap: state that is discarded at a boundary becomes a click.

## Comparison

| | Mixxx | openDJ |
|---|---|---|
| Stretch library | SoundTouch or Rubber Band, user-selectable | Signalsmith Stretch, one implementation |
| CPU spikes | Preallocate for slow tempo; Rubber Band rate changes can still allocate | FFT work spread across the block interval |
| Lock modes | Original key, or the key that is sounding now | Key lock (original pitch vs tempo) plus a separate semitone shift |
| Scratch | Always linear. Key lock drops out | Stretcher off while the platter is held. Audio is the record |
| Toggle at unity | Stays on the stretch scaler so unity does not click | Stretcher not started at unity with no shift; linger on the way out |
| Loop + key lock | Reader wraps and fades, then the scaler stretches the result | Stretcher read head wraps and is not reset |
| Seek | Crossfade one buffer, then `clear()` the scaler | Fade the tail inside `KeyShifter`, then reset |

## Our own stretcher, measured

`crates/engine/src/keylock.rs`, December 2026. The first version was scored with `experiments/keylock.py` ([how](../../experiments/README.md#key-lock)) on 14 excerpts, and the second also on 10 it was not tuned on.

What was wrong with the first version:

- **The attack detector heard about 50 attacks a second in any music**, solo piano included. It compared each grain with the one before it, so the flutter of a held chord counted. Each false attack reset part of the spectrum. It now compares with the loudest of the last five grains.
- **Harmonics drifted apart.** Every peak carried itself on, and nothing kept them together. This is the "phasiness" of Laroche and Dolson. On a low voice that slides between notes, 41% of the crest was left. Pulling the peaks towards one common delay keeps 96%. The idea that a phase vocoder has room to pull phases back into step is Dorran, Lawlor and Coyle's ([hybrid approach](https://mural.maynoothuniversity.ie/id/eprint/12736/)).
- **Notes between 700 and 1300 Hz got a grain too short to tell them apart**, and beat against each other. The long grain now goes up to 1300 Hz.

Two blind tests by Pieter, 30 usable clips from -30% to +30%: he preferred the new version 18 to 12. That leans its way and could still be luck, so the two are close on whole tracks. None of the scores predicted his votes in both tests.

What did not help, so nobody tries it twice:

- Bending time so an attack passes at the recorded speed. The attacks are copied already.
- Moving a hit by up to 3 ms to where its phase meets the bass. The gain was within the noise and the timing got worse.
- Copying the bass of an attack along with the rest. A note that was sounding lost 1.5 dB for 15 ms, so below 300 Hz only what the attack brings in is copied.
- Pulling a chord into step. No delay fits all of its notes, so the pull only detunes them. The pull is off when the best delay explains less than about half of the band.
- Copying only what an attack makes 1.2 times louder, with a pull of 5 cents instead of 10. Notes from 300 to 1300 Hz held their pitch better at every tempo, and it lost the blind test: 5 to 9 against the old version and 5 to 9 against the current one.
- Grains of 8192 frames. Chords in the bass get cleaner still, and kicks get softer.
- Choosing the grain length by how tonal the sound is. Nearly all music below 3 kHz counts as tonal, so it amounted to a higher split.

Not tried: phase gradient heap integration ([Phase Vocoder Done Right](https://arxiv.org/abs/2202.07382)) and grains that shorten around an attack ([SELEBI](https://arxiv.org/abs/2602.16421)). Both are aimed at smeared attacks, mostly when stretching by half or more.

Peaks still grow by about 2 dB on a mastered track, against 0.7 dB for Rubber Band's R2 engine, which starts the whole spectrum anew at each hit. The limiter takes that.

## What we should take

- Split tempo and pitch in the API from day one (`tempoRatio`, `pitchRatio`), even if the first implementation ignores pitch. Every later feature (nudge, scratch, sync) multiplies one of those and not the other.
- Offer both lock-original and lock-current. They are different gestures. Mixxx's unlock-without-jumping-the-knob (`KeepLockedKey`) is the detail that makes the UI feel finished.
- Keep a dumb interpolator for scratch, reverse, and extreme speeds. Do not ask a phase vocoder to be a turntable.
- Do not reset stretch state on a loop wrap. Reset it on a real seek, and crossfade across that reset.
- Spread or budget the stretcher's FFT so several decks cannot spike the same buffer. openDJ's `splitComputation` patch is a concrete version of that rule.
- Test with a sine at a known frequency (440 Hz, +6%, one semitone). Both projects' tests are built that way because a click and a pitch error are numbers, not opinions.
