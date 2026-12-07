# Sync

Sync is two problems that feel like one button. Tempo: this deck's beats should be the same length as the leader's. Phase: those beats should land at the same time. Getting tempo right and phase wrong still sounds like a train wreck. Getting phase right by seeking on every buffer sounds like a CD skip.

Clones: Mixxx `4abcd9b`, openDJ `ce6e6cc`.

## The problem

- The leader can be another deck, an internal clock, or a network clock (Ableton Link, MIDI clock).
- A 140 BPM track following a 70 BPM track should lock at double-time, not at half speed.
- Phase error of a few percent should bend the speed. Phase error of half a beat, at the moment sync is engaged, should jump once.
- Scratch, vinyl, and reverse are the user playing the record. Sync must get out of the way and come back cleanly.
- A loop that is not a whole number of beats must not drag the leader's downbeat around.

## Mixxx

### Who can lead

`Syncable` (`src/engine/sync/syncable.h`) is the participant. Modes: `None`, `Follower`, `LeaderSoft` (Mixxx may reassign), `LeaderExplicit` (kept until stop or eject). It reports BPM from the slider rate — not from scratch or a fast search — and a beat distance in `[0, 1)`. `SyncControl` is the deck. `InternalClock` is also a `Syncable`.

`EngineSync::pickLeader` (`enginesync.cpp`) keeps an explicit leader if its BPM is valid. Otherwise it prefers the current audible playing synced primary deck, then another audible deck, then an inaudible playing deck, then a stopped deck. The default preference is `PREFER_SOFT_LEADER`.

The leader's channel is processed first inside the same callback (`EngineMixer::processChannels`), and every channel's local BPM is published before sync's post-processing. Order would otherwise decide who matches whom.

### Tempo

`SyncControl::updateLeaderBpm` sets the rate so `leaderBpm * octave / localBpm` matches. `determineBpmMultiplier` doubles or halves when the squared BPM ratio crosses 2, so 140 follows 70 on the nearest octave. Vinyl control on makes this return without touching the rate.

### Phase, continuously

`RateControl` calls `BpmControl::calcSyncedRate` when sync is on, the deck is playing, vinyl is off, and scratch is off (`ratecontrol.cpp`). The comment there: vinyl and scratch always override.

`calcSyncedRate` (`bpmcontrol.cpp`) starts from instantaneous leader BPM over local BPM, then multiplies by an adjustment. Error is the shortest wrapped difference between the target beat fraction and this deck's. While the user is nudging, that error is taken as a desired offset and the corrector holds still. Otherwise it is a proportional control: ignore error under 0.01, cap the adjustment at ±0.05, cap the change per callback at 0.02. An error above 0.2 (quantize turned on late) always pushes at the cap.

It bails out — tempo only, no phase nudge — when quantize is off, there is no grid, playback is in reverse, the surrounding beats are invalid, or the active loop is shorter than one beat. A comment admits the loop case assumes the playhead does not cross more than one beat per callback, and that sync across a loop boundary is weak.

Beat distance itself (`BpmControl::getBeatDistance`) is `(position − previousBeat) / (nextBeat − previousBeat)`, minus a user offset, wrapped into `[0, 1)`.

### Phase, once

`EngineBuffer::requestSyncPhase` sets a flag consumed in `processSeek`. `BpmControl::getBeatMatchPosition` computes a frame delta so the next beat lines up, preferring the upcoming beat unless the other deck is in the last eighth of its beat (`kPastBeatMatchThreshold = 0.125`). `getSyncPositionInsideLoop` folds a landing that would fall past the loop end back inside the loop. `SyncControl::requestSync` only asks for that seek if the deck is playing and quantize is on. The comment: the user decides whether a seek is wanted, which matters when the grid does not fit where they are.

### What suspends it

- **Scratch.** While scratching, rate control does not apply sync. On release, if quantized and playing, `EngineSync::notifyScratching` requests a phase seek. A leader who is the only player resets beat distance instead of seeking.
- **Vinyl control.** Rate matching is skipped.
- **Reverse.** Tempo is applied; phase nudge is not.
- **Quantize off, or no grid.** No nudge, and `requestSync` will not seek.
- **Loop shorter than one beat.** Phase nudge disabled for that callback. A loop roll moves the audible playhead, and beat distance follows the roll, not the hidden slip position.
- **Passthrough.** Sync is forced off.

A seek on the leader updates leader beat distance so followers chase the new phase.

## openDJ

### Tempo and who leads

`Engine::sync` (`engine.rs`) runs once per buffer, after `Link::begin`.

`sync_ratio` picks 1, 2, or 1/2, whichever puts the leader closest to this deck's own BPM. The follower's rate fader is rewritten so the effective BPM matches. The displayed speed may sit outside the fader's painted range (`sync_speed`) — the deck does not give up just because the widget only goes to ±50%. If both decks are synced, moving either fader moves the leader.

`pick_master_deck`: the sync leader if it is playing, otherwise the deck that has been playing the longest. That deck's BPM and beat are what Link and MIDI clock see (`lead_link`, `publish_beat_clock`), unless the decks are set to follow Link rather than lead it (`LeaderSource`). The leader can be pinned.

### Phase

On sync engage, on a beat-sync action, or on a synced start, the deck jumps to the nearest beat, at most half a beat — or the nearest bar when the leader is counting bars (Link, and an incoming MIDI clock, set `bars`).

While following, drift is a speed bend of at most `SYNC_MAX_BEND` (3%). It is never a jump (`sync_catches_up_drift_without_jumping` in `engine/tests.rs`). A nudge on either deck stores `phase_offset` and stops correcting until the hand lets go.

`phase_error` (`link.rs`) is the wrapped distance in −0.5..0.5 beats.

A loop whose length is not a whole number of bars does not keep pulling Link's bar (`link_off_beat`).

### Quantize is not the same knob

Quantize size is `quantize_beats`, from 1/16 to 4, default one beat (`deck.rs`). Setting a cue or a loop uses `point_step`: that size, but never more than one beat, so a cue is not snapped to the previous bar. Jumps while another deck is playing use the full size (`land_in_phase`): the landing shifts by at most half a step onto the leader's phase. A synced play start lines up within one beat, not a whole bar.

Tests that pin this: `sync_matches_tempo_and_hotcues_catch_fast_presses`, `sync_matches_double_tempo_when_closer`, `sync_goes_past_the_fader_range_and_halves`, `sync_catches_up_drift_without_jumping`, `quantize_size_sets_how_a_jump_lines_up`.

### Ableton Link

`link.rs`: the callback only captures and commits a session state. Sockets are opened on another thread. When this app leads, `lead_link` writes the master deck's tempo and beat. When it follows, that session state is the leader the bend tracks. This is the piece Mixxx's in-tree sync does not try to be; Mixxx's `InternalClock` is the local equivalent of "a leader that is not a deck."

## Comparison

| | Mixxx | openDJ |
|---|---|---|
| Leader | Explicit, or a scored pick among audible decks; internal clock is a peer | Playing sync leader, else longest-playing deck; Link can replace the deck |
| Double-time | Octave from the squared BPM ratio | Explicit 1 / 2 / 0.5, nearest to the deck's own BPM |
| Engage | Optional quantized seek to the nearest beat | Jump at most half a beat (or a bar, if the leader counts bars) |
| While locked | Proportional nudge, ±5%, slew-limited per buffer | Bend at most 3%, never a jump |
| User nudge | Error becomes an offset until the nudge ends | `phase_offset` until the hand lets go |
| Scratch | Sync off; phase seek on release if quantized | Platter bypasses the stretcher; slip can return to the running phase |
| Network | Not in this path | Ableton Link, and MIDI clock in/out |

## What we should take

- Separate the one-time align from the continuous bend. Seek (or jump) on engage. Bend afterwards, with a small cap. Never seek every buffer.
- Match octave. 70 against 140 is the normal case, not an edge case.
- While the user is touching the platter or the nudge, stop correcting, and remember the offset they asked for.
- Process the leader before the followers in the same buffer, and publish beat distance before anyone reads it.
- Do not let a non-integer loop rewrite the leader's downbeat.
- Keep quantize (where cues and loops snap) separate from sync (who this deck follows). They interact — a quantized jump should land on the leader's phase — but they are different switches.
- Treat Link as another `Syncable`, the way Mixxx treats `InternalClock`: the deck code should not care whether the leader is a deck or a network clock.
