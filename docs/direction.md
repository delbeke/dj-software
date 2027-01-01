# Product direction

Decisions for our player. The engine research in [docs/research](research/README.md) is the evidence underneath them. This file is the product. It does not pick a programming language.

Where a sentence below was incomplete in the brief, it is marked as an open question instead of being filled in.

## What this is

A two-deck DJ player whose screen is waveforms and a library, whose hands are a controller, and whose engine is a headless process other programs can drive. The reason to build it, beyond wanting our own layout, is so lighting and other show tools can follow the music: what is playing, and exactly where in the bar we are.

Mixxx and openDJ are references for the hard audio problems (loop wrap, pitch lock, grids, sync). We take the contracts in [09-lessons](research/09-lessons.md). We do not take their UI, their toolkit, or their source. Both are GPL.

## Engine and UI are different programs

The engine has no window. It owns the sound card, the decks, and the mixer. The library, the analyser, the controller host, and the show publisher are separate blocks next to it, each replaceable by another implementation ([stack.md](stack.md#blocks)). A UI is a client. A controller is a client. A lighting tool is a client. They all speak the same API, on the machine or across the network.

Audio does not travel over that API. The callback stays in the engine process, on the local device. The network carries commands, state, and timecode. A late UI must never glitch the mix. This is the same split as [01-audio-callback](research/01-audio-callback.md): the callback owns playback; everyone else writes a control or reads a snapshot.

Two surfaces, on purpose:

| Surface | Direction | Who uses it | What moves |
|---|---|---|---|
| Control | Both ways | Our UI, a custom UI, a controller host | Load, seek, cues, loops, tempo, quantize mode, library queries |
| Show | Engine to listeners only | Lighting, visuals, a broadcast overlay | Now playing, BPM, key, cue, beat phase, bar, position, phrase |

The show stream is not a back door into the mixer. A lighting tool can listen without being allowed to hit play. Control binds to localhost unless the config file opens it. The show stream can be opened on its own, so a venue can see timecode while control stays on the booth machine.

Publish timecode from the callback into a lock-free snapshot. A network thread sends it. The callback does not open a socket. Position and velocity are already the right payload: listeners extrapolate between packets the way our waveform extrapolates between buffers ([04-waveforms](research/04-waveforms.md)).

What a show listener gets, at a steady rate (on the order of 30–50 Hz is enough for lights; the snapshot itself is per audio buffer):

- Deck id, playing or not, tempo, effective BPM, key
- Position in the track (seconds and beat index)
- Beat phase in `[0, 1)` and bar phase
- Active loop, and the next cue ahead of the playhead
- Track identity: title, artist, and the library id

Track metadata is repeated in the snapshot so a listener that joins mid-set does not need a second request. A change (new track, new cue) is also an event, so a tool that only cares about "what song" does not have to diff the stream.

Industry shape for this, when we choose the wire format: OSC for show data (lighting and visual tools already speak it), and a small documented control protocol on a socket. Ableton Link is the right extra for tempo and phase with other music software, not a replacement for track identity and cue position. MIDI clock is easy to add later and too poor to be the only timecode (no bar, no title, no position in the track).

Our own UI is the first client of this API, not a special case that reaches into the engine. If the UI needs a shortcut the API does not have, the API is wrong.

## Screen

We assume a controller is plugged in. The screen does not repeat the controller.

A play button is not drawn. If the waveform is moving, the deck is playing. If it is still, it is not. The same rule covers cue, loop, sync, and the mixer: those controls live on the hardware. The screen shows things the hardware cannot show well — the wave, the grid, the cues, the library. The one exception is the bar of [autoplay](#autoplay), which is for when nobody is at the controller.

Each deck is one horizontal strip. The strips are stacked, one above the other. The left of a strip is a narrow column of facts. The right is the waveform, and it gets the rest of the width.

```text
┌──────────┬────────────────────────────────────────────┐
│ title    │                                            │
│ bpm  key │              waveform (deck 1)             │
│ time     │                                            │
├──────────┼────────────────────────────────────────────┤
│ title    │                                            │
│ bpm  key │              waveform (deck 2)             │
│ time     │                                            │
├──────────┴────────────────────────────────────────────┤
│  library: search, playlist, filters                   │
└───────────────────────────────────────────────────────┘
```

The left column stays small: title, artist, BPM, key, time, and pitch. Cues and loops are marks on the waveform, not a second widget. The library fills whatever is left under the decks. No EQ, no crossfader, no pad grid, no transport row.

Zoom, search, and loading a track still need a way to happen from the laptop when a hand is not on the controller. Those are keyboard shortcuts and direct manipulation of the waveform and the list, not a copied mixer.

The two overviews, the left waves, share one time. A minute is as wide on both, at the tempo that is heard, and both playheads are at one place. A track that waits begins at the playhead of the one that plays, so the screen shows how the two arrangements fall together if it starts now. One that waits on a cue lines up from that cue. Once both play, the picture is the mix itself.

- The tracks stand still while there is room, and the playheads move over them. The played part leaves on the left only when what is still to come would not fit on the right: when a track waits while the other plays on. At least a tenth of the width then stays for what has been played. Once both play, the picture stands still again.
- The longer track sets the scale: all of it fits in nine tenths of the width. So the rest of both tracks is always in view, and the scale does not change while a track plays.

Under each overview are the parts of the track, as our own analyser hears them: intro, groove, break, build-up, high energy, and outro. So the end of an outro and the start of an intro can be seen against each other. They are to look at and for the lights: no gesture snaps to them, and they do not have to be perfect.

- A break is where the kick and the bass leave, also for one or two bars.
- A build-up is a rise in energy of four bars or more at the end of a break. A shorter lift only announces the change.
- High energy is a block that stands out from what is usual in the same track. A track that is equally loud all the way has none.

They are worked out from the stored picture and the grid each time a track is shown, so nothing is stored, and a grid that is moved moves its parts. A track without a grid has none. When rekordbox named the [phrases](#rekordbox-usb-sticks) of a track, the pointer shows that name beside ours, and they are drawn when there is nothing of our own. What the rules find and miss is in [10-phrases](research/10-phrases.md#in-the-app).

A click on the overview moves the playhead there, but only while that channel's fader is down, so a stray click never cuts what the room hears. The host checks the fader itself and drops the seek otherwise. A fader at -46 dB or below counts as down. The crossfader does not count. A click on a cue's head still opens that mark.

A right-click on a deck opens a menu, so a deck can be worked when no controller is attached: play or pause, back to the main cue, move the playhead here, jump to a cue, and a loop. Nothing of it is drawn until it is asked for. "Move the playhead here" also works with the fader up as long as the deck is paused, because choosing it is not a stray click. The menu has no mixer.

The look is in [style.md](style.md). It is modern, and it is not skeuomorphic. No fake platters, knobs, metal, or wood. A deck on screen is type and a waveform. The hardware already is the physical object.

## Library

Tracks and their metadata live in SQLite. Playlists, search, and filters are queries, not a private file format.

Stored with the track, in the database, not only in a side cache:

- Path, tags, duration, musical key
- Beat grid and which grid mode produced it (fixed or [flexible](#a-tempo-that-changes))
- Cues and loops, as exact positions ([07-cues-quantize-slip](research/07-cues-quantize-slip.md))
- Loudness, so replay gain is not recomputed every launch
- Waveform summary, so the library can paint a row without opening the audio file

A file cache for the heavy waveform is fine as an extra. The database is what gets backed up and what a filter runs against. Mixxx's split (beats and cues in SQLite, waveform blobs beside it) is the lesson; a cache keyed only by mtime is not enough on its own ([05-analysis](research/05-analysis.md)).

The catalogue and `dj.toml` are in `DJ Library` in the music folder, wherever the app is started from. The host copies the catalogue into `backups` beside it: once a day, of which it keeps five, and before an upgrade changes the file, of which it keeps three. A copy is a complete catalogue. To go back to one, close the app, move `dj-library.sqlite` and the `-wal` and `-shm` files beside it away, and give the copy that name.

A cue or a hot loop set on the controller is stored within a second, like an edit in the settings strip. The plain loop a deck is in is not final while it plays, so it is stored when another track takes the deck or the app closes.

### rekordbox USB sticks

A stick that rekordbox prepared for CDJs is a source to copy from. An import only reads it, and nothing in the library points at it, so it can be pulled out afterwards.

- New audio is copied to `DJ Imports` in the music folder, in a folder named after the stick. `library.imports` in `dj.toml` moves it.
- A track the library already has, by its audio, is not copied. It only joins the playlist.
- Your own work wins. An imported cue takes an empty pad. An imported grid replaces one the analyser measured, never one set by hand. Title, rating, colour, and key come over for a new track only.
- Playlists land in a folder named after the stick. Importing the same one again changes nothing. When it has changed on the stick, the new one gets a number and yours stays.
- A track on a deck keeps its cues and grid, and the dialog says so.
- The names and colours of cues are dropped, because a mark here has neither.
- Phrases come over when rekordbox looked for them: intro, up, down, verse, bridge, chorus, and outro, by the names rekordbox gives them. They replace older ones, also for a track on a deck, because nobody edits them here. A stick without phrases leaves the ones that are here. Verse 1 to 6 are all a verse.
- An import can bring the phrases alone. Then no audio is copied, no playlist is made, and cues and grids stay as they are. A track that is not in the library is named and left out.
- An export does not write phrases yet. A track that rekordbox put on the stick keeps the ones it has there.

rekordbox plays an MP3 that LAME tagged one frame later than our decoder does, 26 ms at 44.1 kHz. The import takes that off, and the export puts it back.

An export puts one playlist on a stick, for players and not for rekordbox itself. It writes both libraries: the newest players only read OneLibrary, the older ones only Device Library.

- rekordbox calls a Device Library corrupted when its pages are not linked the way it does that itself, also when every row can be read. `crates/pioneer/src/pages.rs` puts them in that form, and an export whose library is not in that form stops before the stick changes. The page a table keeps free comes after the pages it uses, and new rows go to that page first. rekordbox 7.3 stops with an update error when they do not, and names no reason.
- rekordbox 7.3 and later make both libraries the same when a stick is connected. Every track says which collection it came from and its number there, the same in both libraries, and no two tracks share one. Tracks that did not come from rekordbox get a collection of their own.
- A stick also gets `exportExt.pdb`, the tags of the Device Library, without tags in it. What rekordbox remembers of the last time it made the libraries the same, `exportSyncCore.db`, is about the old ones, and is set aside as `.bak`.
- The stick changes at the very end. An export that is stopped or fails leaves the playlists on it as they were. The libraries it replaces stay beside the new ones as `.bak`.
- A track that is already on the stick, by its audio, is not copied. It gets the grid and the cues it has here. When it has no grid, no pads, or no memory cues here, the stick keeps its own.
- A playlist on the stick with the same name takes the new tracks. Every other playlist stays.
- A stick without a OneLibrary gets one with all of its playlists, because a player that finds one does not look at the other library.
- A saved loop goes as a memory loop. The main cue does not go, because a player has none that stays with the track. Covers do not go, because the library has none. A track that was on the stick keeps the title and the names it has there.
- OGG files are left out, because players do not play them. NTFS gets a warning, because players do not read it. The app never formats a stick.

## Config

Many options, one file, and a default for every key so a new install mixes without editing it. Changing a default is a file edit or a control write. Restart is only required for things that open a device: sound card, sample rate, buffer size, and whether a network port is bound.

Live during a set, because a DJ will change them with a hand on the controller:

- Quantize division and what it applies to
- Key lock
- Start-on-next-cue arming
- Align-track view
- Which deck is master

Defaults aimed at a booth with a DDJ-FLX4:

- Two decks
- Key lock on
- Quantize on, one beat, snapping cue set, cue jump, loop in, and play-from-cue
- Sync on. It bends; it does not seek on every buffer
- FLX4 is the audio device when it is present: main on channels 1–2, headphones on 3–4. It can be plugged in after the app starts. The sound then moves to it, unless a deck is playing or `--device` named another card. When it is unplugged, the decks go on through the default output and the app searches again. When it is back, the sound returns to it and the mixer takes the positions of the faders and knobs, also while a deck plays. The tempo of a deck that plays stays until its fader catches it
- The FLX4 sleeps when nothing has played on it for a while, and a shared stream does not wake it. The app has the card for itself for a third of a second before it opens it, and that does.
- Windows can open the card so that it takes the sound and plays none of it. The app compares what it sends with the level at the card. After two seconds of missing sound it opens the card again, which is a short gap, and says so in the host window. It stops after three tries that do not help.
- Tempo fader follows Pioneer: up is slower
- Control API on localhost only; show stream off until asked
- Analysis yields while a deck is playing, and a loaded track is analysed before the batch queue. The batch stops between two tracks, and goes on when both decks stand still
- The computer and its screen stay on while a deck plays
- Closing the app while a deck plays asks first

## Settings strip

One narrow row between the decks and the library, for settings the hardware has no control for and the wave cannot show. It holds one subject at a time.

| Subject | Opens from | Holds |
|---|---|---|
| General | Nothing open, or Esc | The effect's length and channel, quantize division, fader range, key lock and master per deck, the crossfader on or off, the load lock, auto gain, and the boxes of a fader that is out of line and of a limiter that works hard |
| Quantize | The quantize box | Division, what snaps, phase source |
| Beat grid | A deck's BPM box | Move by beat or ms, beat 1 at the playhead, BPM by step, typing, tap, half, double |
| Tempo | A deck's pitch box, or a fader box | Deck and fader side by side, and a glide to the fader or to zero: now, or over 1, 4, or 16 bars |
| Mark | A cue or hot loop on a wave | Move, put at the playhead, snap to the beat, clear. A hot cue becomes a loop and back; a loop has a length and auto |

- The strip is always there, so opening a subject never moves the library under the mouse.
- Only a click, a key, or unloading the track changes the subject. A warning colours its box and does not take over the strip.
- The crossfader can be switched out of the mix, for a DJ who mixes on the channel faders. Off holds both decks at the level of a centred crossfader, so switching does not make the mix louder. Its position is still followed, and on again is where the hardware stands. `mixer.crossfader` in the config file is the state at the start.
- The load lock is on by default: a deck that plays refuses another track, whether it comes from a LOAD button, the keyboard, a double-click, or a drag. `deck.load_lock` in the config file is the state at the start.
- It does not repeat the controller: no play, no loop exit, no sync.
- With a grid or a mark open, that deck's zoomed wave closes in to four beats, and dragging it moves the grid or the mark. A paused deck looks at the mark. A playing deck keeps its playhead.
- An edit applies at once and is stored. Undo steps back through the edits made since the subject was opened.
- An edit never moves the playhead. A grid edit on a synced, playing deck must not make sync bend: the offset that is heard becomes the one sync keeps.
- A BPM edit while sync is on or semi and both decks play keeps them together when the step is 3% or less. Half or double is the same tempo. Any other step turns sync off and leaves the speed alone.
- Changing the BPM holds beat 1 in place. Put beat 1 on a clear beat, then go late in the track and adjust the BPM until the grid fits there too.
- Auto starts a hot loop when the playhead reaches its in point. Loop exit leaves it, and it starts again only after the playhead passes the in point again.
- Moving the in point of a loop that is sounding applies the next time it starts. Changing its length applies at once.
- A glide moves both decks while sync is on or semi. Asked of a paused deck, it runs on the one that plays, so nothing jumps.
- The controller reports its faders at the start. One that does not leaves the hardware fader unknown until it has moved once. Until then its box is empty and the glide to it is off.
- A [flexible grid](#a-tempo-that-changes) is not edited beat by beat. The BPM box shows the tempo at the playhead, and the One tempo key puts the usual tempo over the whole track, which can then be edited. Undo brings the changes back.
- Quantize, the fader range, and the glide length last until the host stops. The config file does not hold them yet.

## Quantize

Snap is a runtime control, not a preference buried in a dialog. The engine reads it every buffer from the control table, so a controller button can change it mid-phrase.

The config file sets the value at launch. From then on the live control wins.

Axes, all independent:

| Axis | Range | Default |
|---|---|---|
| Division | Off, 1/16, 1/8, 1/4, 1/2, 1 beat, 2 beats, 1 bar (4) | 1 beat |
| What snaps | Cue set, cue jump, loop in/out, play start, beat jump | All of those on |
| Phase source | This deck's grid, or the other deck's phase | The other deck, when sync is on |

Stored cue positions stay exact. Quantize applies at the gesture. A press in the second half of the division schedules the jump and lets the current audio finish ([07-cues-quantize-slip](research/07-cues-quantize-slip.md)).

## Beat sync

One state for both decks, and one button on each.

| Mode | Light | Tempo | Beats |
|---|---|---|---|
| On | Lit | Moves together | Aligned, and kept there |
| Semi | Blinks | Moves together | Where the DJ put them |
| Off | Dark | Free | Free |

- Sync is on when the app starts. [Autoplay](#autoplay) turns it off.
- A press while it is on or semi turns it off. Both tempos stay as they are. A press while it is off turns it on.
- The deck whose button is pressed takes the tempo of the other one. When both play it also jumps once, at most half a beat. This does not depend on the master.
- A pitch bend that moves the beat makes it semi. A brush of the wheel, less than 0.02 of a beat, is pulled back. A scratch leaves it on, and the deck jumps onto the beat when the platter is released.
- Loading a track turns semi back to on. Off stays off.
- A loaded or started track adapts to the deck that plays, never the other way round. There is no limit to how far. The pitch box warns when it is out of reach of the fader ([style.md](style.md)).
- With sync on, a start just before the beat waits for it. A start just after it begins at once, that much further into the track.
- With sync off, a track started at the tempo that already plays makes it semi. Two presses and a start is how to share a tempo without aligning the beats.
- Half and double time count as the same tempo everywhere.
- The tempo never returns to the recorded one by itself.
- Where the tempo of a track changes while both decks play and are linked, the two keep one BPM. The deck that adapted when it joined changes its speed, so the deck that leads does not wander with it. The deck a hand moved last, or the one that is not heard, goes before that. A playing deck never changes for a paused one.
- A track without a grid is not held. A grid that arrives while both decks play moves nothing: sync becomes semi when the tempos already fit, and off when they do not.

### A tempo that changes

Nearly every track has one tempo, and one straight grid is better there than beats that each have a small error. A few do not: an old recording with a live drummer, or a track that goes to another tempo halfway. Those get a flexible grid, which is every beat with its place in the bar.

- It comes from a rekordbox stick or from our own analyser, and it goes back to a stick.
- The deck plays on the beat under the playhead. Quantize, loops, beat jumps, sync, and the bars on the screen all follow it.
- The list and the search show one usual tempo.
- The analyser only uses it when it is sure: the straight grid is audibly off the beat in a good part of the track, no other single tempo fits either, and the followed beats fit well. In doubt a track keeps one tempo. What that finds and misses is in [05-analysis](research/05-analysis.md#when-the-tempo-changes).

### Master

The master is the deck that leads the mix: start on next cue waits for its cues, and anything that follows the beat will follow it. It does not decide which deck adapts.

- The only deck that plays is the master. With both playing, the one that led stays until the other is clearly louder, by about 2 dB, counting the channel fader and the crossfader. With none playing the last one stays.
- Holding the sync button makes that deck the master. It is a change, not a lock: the master moves on when that deck stops, takes another track, or the other one becomes clearly louder. A deck that was clearly louder already does not take it straight back; it has to drop and rise again. The settings strip shows the master and can do the same.

## Effect

One effect at a time, on one channel or on the whole mix, worked from the BEAT FX section of the controller. The first is Low Cut Echo: the music without its bass, repeated on the beat and quieter each time.

| Control | Does |
|---|---|
| ON/OFF | On feeds the echo. Off stops feeding it, and the repeats already made ring out |
| FX CH SELECT | Channel 1, channel 2, or the whole mix |
| BEAT, left and right | Shorter or longer: 1/16, 1/8, 1/4, 1/2, 3/4, 1, 2, 4, 8, 16 beats |
| LEVEL/DEPTH | Dry to wet. The original stays whole up to the middle, then makes way. Fully right, only the repeats are left |

- It sits after the channel fader and the crossfader, so pulling a fader down leaves the repeats in the mix.
- The length follows the tempo that is heard: the channel's own, or the master deck's on the whole mix. 120 BPM stands in until a grid names one.
- Each repeat keeps 0.4 of the one before it, 8 dB less. `effects.echo_feedback` in `dj.toml` changes that: lower is a shorter tail.
- A delay holds at most 16 seconds. A longer one is halved until it fits.
- The headphone cue of a deck stays without the effect.
- The knob is taken wherever it is while the effect is off. While it is on, it has to catch the depth first.
- The screen shows the length and the channel in one box, because the FLX4 has no display for them.

## Channel knob

The CFX knob under the EQ plays one of two effects, a filter or noise. The choice and the switch are for both decks at once. The app starts with the filter, switched on.

| Control | Does |
|---|---|
| SMART CFX | The knobs on or off. Off, the music is untouched wherever they stand. The button is lit while they are on |
| SHIFT + SMART CFX | Opens a list of the effects in the middle of the screen. Again while it is open goes to the next one, and after the last to the first |

The first press only opens the list, so looking does not change the sound. It closes two seconds after the last press. Choosing an effect does not switch the knobs on or off.

| Position | Filter | Noise |
|---|---|---|
| 12 o'clock | The file, untouched | The file, untouched |
| Left | A low-pass closes, down to 120 Hz | A hiss that darkens into a rumble, down to 200 Hz |
| Right | A high-pass closes, up to 10 kHz | A hiss that thins out, up to 10 kHz |

- Noise is added on top of the music, and the music stays as it is. Pioneer documents that, the direction of the knob, and that the EQ works on the noise. The numbers are ours.
- It comes in over the first 40% of the turn from 12 o'clock, with the taper of a volume fader, so it does not drop away beside the centre. After that the knob changes its colour, and its loudness by no more than about 4 dB either way, so a sweep back to 12 o'clock is a build-up that ends in nothing.
- Its filter rings by 12 dB at the cutoff, which gives the sweep a pitch.
- The EQ, TRIM, the channel fader, and the headphone cue work on it as on a track. Auto gain does not, so another track does not change the noise.
- It also sounds on a stopped or an empty deck, so a spare channel can play noise with its fader as the volume.
- Where it has just come in whole, on the right, it is 10 dB quieter than a track at the auto gain target. `effects.noise_db` in `dj.toml` changes that, because the FLX4 has no knob for it.
- Another effect, or on and off, with the knob turned fades in 10 ms.
- FX SELECT in the BEAT FX section is for the [effect](#effect), and stays free until there is a second one.

## Loudness

Three stages, in this order: auto gain and TRIM on each deck, and a limiter at the end.

- Auto gain brings every track to -11 LUFS, from the loudness and the peak the analyser stored. Club tracks are made at about -8, so most are turned down, and two decks fit under full scale together. A quiet track is turned up only until its own peak is at full scale.
- A track that is not analysed yet is taken for a club track at -8.
- It is on by default. The settings strip switches it. `mixer.auto_gain` and `mixer.auto_gain_lufs` in the config file are the state at the start and the target.
- A deck that plays keeps its gain when auto gain is switched. It follows once it stops, so the room hears no step.
- TRIM is the manual gain on top. 12 o'clock leaves the deck as it is, fully right is +9 dB, and fully left is silence. It belongs to the channel, so another track does not reset it.
- A small line above each deck's overview shows the total in dB and its two parts, so it is clear why a track is louder or quieter.
- Both come before the channel fader and the headphone cue, so what is matched in the headphones is matched in the room. TRIM counts when the engine decides which deck is louder, and auto gain does not.
- The level meters on the controller show each deck before its channel fader, with auto gain, TRIM, and EQ in it. The top is full scale and the bottom is 30 dB under it. The screen does not repeat them.
- The limiter is always on. It looks 3 ms ahead and turns the mix down before a peak, so nothing passes -1 dBFS and nothing is clipped. The headphones have their own. A mix under that level passes unchanged, 3 ms later.
- The screen warns when the limiter takes 3 dB or more off. That means a TRIM knob or a fader is too high. The box stays five seconds after it is over, so it is not missed.
- There is no compressor. Club tracks are compressed already, and another one would take the punch out of them.

## Start on next cue

An arm, not a mode that runs all night.

The other deck than the [master](#master) is armed. When the master's playhead reaches the next cue after its current position, the armed deck starts.

"Next cue" means the next stored cue with a position greater than the playhead. The config chooses which cue types count (hot cues, memory cues). If nothing is ahead, the arm waits; it does not wrap to the first cue unless the config says so. The master has to play through the cue. A jump over it, or onto it, leaves the arm waiting for the next one.

Only a deck that does not play can be armed. Starting it by hand or loading another track onto it drops the arm.

The armed deck starts from its own cue (the main cue, or the cue it was waiting on — the default is its main cue), in phase with the master at that instant. It turns sync on: one align, then the normal bend ([06-sync](research/06-sync.md)).

The arm is a control. The controller can set it. The screen shows it as a mark on the master's waveform (the cue that will fire), with a line leading to it from the playhead in the zoomed wave. It can also show a waiting state on the other deck. It does not need its own button if the controller has one; the mark is information, which the screen is for.

## Autoplay

Background music before a party, from one playlist. It is a media player and not an automatic mix: one track ends, and the next one starts.

- A right-click on a playlist or a smart playlist starts it. In the list that is open it starts at the chosen row, and the menu names that track. Otherwise it starts at the top. Both decks have to stand still, and what is on them is replaced. While autoplay is on, another playlist can take over the same way.
- The decks take turns. The next track is loaded ahead on the other deck, and starts on the sample where the first one ends. There is no crossfade.
- The order is that of the playlist, not that of a sorted column. An edit of the playlist counts for the next track. A smart playlist that loses a track because it was played goes on with the one that took its place.
- Beat sync goes off, and stays off afterwards. Both decks go back to the recorded speed at the start, and then the tempo faders count. Auto loops on the pads are passed over.
- A track starts at its first sound, not at its main cue. The main cue stays where it is.
- A track whose file is missing or cannot be read is skipped.
- A deck whose channel fader or the crossfader is closed is passed over: the next track then plays on the same deck, after a short gap. The bar warns while there is time to open the fader.
- The DJ takes over by playing. A track the DJ loads on the deck that waits makes that deck theirs, and autoplay goes on on its own deck alone. When a track ends while the DJ's deck is heard, autoplay is over. A deck that is only in the headphones does not count. A load on the deck autoplay is playing on ends it too.
- Pressing play on the track that waits is going to it early. The other track plays on until it ends or is stopped.

The bar above the library shows that it is on, and has the keys of a media player:

- Previous goes to the start of the track, and in its first three seconds to the track before.
- Pause and play. A pause is only a pause.
- Next goes to the next track. The one that plays fades out in half a second.
- Next and Previous first only move through the list. The bar shows where they are, and the music goes on. The track is loaded once neither has been pressed for a second, so fast presses load one track and not all of them. Play goes there at once, and Pause takes it back.
- Repeat starts the list again at the top. It is on at first.
- Stop lets the track play out and ends there. A second press takes that back.

The line and the time in the bar are those of the whole playlist: how much of it is gone, and how long it still takes. With repeat on they start again at the top. The line is to look at, not to click. When autoplay ends by itself the bar says why and stays until it is closed, so the playlists do not move under the pointer.

## Align track mode

A view mode. Playback does not change when it is turned on.

The overviews already compare the arrangements ([Screen](#screen)). What this mode adds is the gesture on the grid. Both waveforms zoom out until each full track is visible. Cues, the grid, and both playheads stay drawn. The strips stay stacked; align mode does not replace the layout, it changes the zoom.

"Align" means a gesture on one waveform shifts that track's beat-grid offset against the other, so downbeats line up. It writes the grid, the same way a grid nudge does. It does not slip the audio and it does not start a deck. Leaving the mode restores the previous zoom.

If align later needs to mean something else (slide the view only, or move a cue rather than the grid), the view zoom still stands. The grid write is the part to revisit.

## Controllers

The first controller is the Pioneer DDJ-FLX4. It is a two-deck USB MIDI controller, and it is also the sound card (main 1–2, headphones 3–4). Further controllers are more mapping files, not more engine code.

A mapping is data: a hardware message in, a control write out, and the reverse for LEDs. Jog touch, jog turn, and jog nudge stay three different gestures. The engine decides the rate ([08-controllers](research/08-controllers.md)). Soft takeover applies when a physical fader and the engine disagree.

We write our own FLX4 map and check it on the device. The message numbers come from the vendor, so they can be looked up in Pioneer's documentation or in another project's mapping. We do not copy Mixxx's or openDJ's mapping files, which are GPL. The control names can look familiar (`play`, `loop_in`, a beat-loop size) because that is a good vocabulary, not because we import their table.

The engine does not mention "FLX4". It mentions controls. Which device is plugged in decides which mapping file is used:

- A file names part of the MIDI port in `match`. The files are in `Controllers`, beside the settings, and the FLX4's comes with the app.
- The user's own file goes before the one that came with the app, so a copy can be changed and the original stays. Between two own files for one device, the longer `match` is used, and then the first by name.
- The folder is read again every second. A file that is added, changed, or removed works at once, also during a set. Held platters, CUE, and rolls are let go first. A fader that was caught stays caught.
- A file with a mistake is not used. When it was good before, the last good version goes on.
- A file that the app writes has no comments of its own. The FLX4's explains every row.
- One controller works at a time. A second one that is plugged in does not take over.

## What we are not taking from the references

- A window full of pads, EQ, and a play button. The [autoplay](#autoplay) bar is the only place with one.
- Qt skins or a copied openDJ layout.
- Their source, shaders, or controller scripts.
- Analysis that can lock the audio thread, or a stretcher that resets on a loop wrap.
- A library that only exists as a cache file.

## Open questions

- Wire format for control (custom socket versus OSC for both surfaces). Show data should be OSC either way.
- How many decks the engine allows beyond the two the FLX4 and the first screen show. The control API should number them so a later client can open deck 3 without a protocol change. The first screen draws two.
