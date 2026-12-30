# Engine research: Mixxx and openDJ

Study notes for building our own DJ software. They are not a design spec and not a fork.

| | Mixxx | openDJ |
|---|---|---|
| Repo | https://github.com/mixxxdj/mixxx | https://github.com/openwave-studio/opendj |
| Clone used | `vendor/mixxx` @ `4abcd9b` (2026-12-07) | `vendor/opendj` @ `ce6e6cc` (2026-12-07) |
| Language | C++ / Qt | Rust, Slint UI, wgpu waveforms |
| Licence | GPLv2 | GPL-2.0-or-later (built binaries GPL-3 because of Slint) |

Refresh the clones with `scripts/clone-research-repos.ps1`. Do not commit `vendor/`.

## Licence

Both codebases are GPL. Copying their source into this project would make this project GPL too. These notes paraphrase mechanisms, name files, and record design decisions. Algorithms and architecture can be reimplemented. Their source cannot be pasted.

openDJ itself says it draws on Mixxx for controller compatibility and inspiration, and that it is a separate project. Its controller host reimplements Mixxx's `engine` JavaScript API so Mixxx's mapping files run unchanged. That reuse is their choice under GPL; it is not a pattern we should copy by embedding their files.

## How to read this

| Doc | Question it answers |
|---|---|
| [00-landscape](00-landscape.md) | What each project is, and where the code lives |
| [01-audio-callback](01-audio-callback.md) | How a buffer of audio is produced without glitching |
| [02-looping](02-looping.md) | How a loop wraps mid-buffer without a click |
| [03-pitch-lock](03-pitch-lock.md) | How tempo changes while pitch stays put |
| [04-waveforms](04-waveforms.md) | What is stored, and how the playhead stays honest |
| [05-analysis](05-analysis.md) | Beats, key, loudness, and when that work yields to playback |
| [06-sync](06-sync.md) | Tempo match, phase match, who is the leader |
| [07-cues-quantize-slip](07-cues-quantize-slip.md) | Hot cues, quantize, slip, loop rolls |
| [08-controllers](08-controllers.md) | How hardware talks to the engine |
| [09-lessons](09-lessons.md) | What we should take, and what we should not |
| [10-phrases](10-phrases.md) | Where a track changes, from papers instead of the two programs |

Each chapter ends with ideas worth keeping. [09-lessons](09-lessons.md) ranks them.

## What these notes do not cover

Library import from Rekordbox, Traktor, Serato, or VirtualDJ is only pointed at in the landscape. Stems, automix, recording, and broadcast are mentioned where they touch the engine, not as their own chapters.
