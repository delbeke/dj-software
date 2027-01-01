# Roadmap

What is built and what is next. [direction.md](direction.md) says what the player is, and [stack.md](stack.md) says how it is built. This file is the order of work.

Tick an item when its commit is on `master`. A line that names the controller or the screen stays open until that surface has it. An engine command is not enough. Add a new item under the block it belongs to when it comes up, even in the middle of other work. An item that is not decided yet goes under **Later**, not into a block. A block is finished when every item in it is ticked or moved out.

## Order

A block keeps its number, because other files refer to it. This list says what comes next, so it does not follow the numbers.

Open, in this order:

- [ ] 28: Mapping screen
- [ ] 16: Loading and analysis that keep up with a real library
- [ ] 17: The rest of the controller
- [ ] 18: Config file
- [ ] 19: Control API and the host
- [ ] 20: Waveform look
- [ ] 22: Lighting OSC feed

Built, with a check or a small addition left:

- [ ] 12: Mixer and the FLX4 outputs
- [ ] 21: Key-lock stretcher
- [ ] 23: Effects
- [ ] 24: rekordbox USB sticks
- [ ] 25: Ready for a live set
- [ ] 26: A download for everybody
- [ ] 27: Autoplay

Finished:

- [x] 1: Playback and the two-deck mix
- [x] 2: Tempo, pitch, and key lock
- [x] 3: Beat grid
- [x] 4: Cues
- [x] 5: Quantize
- [x] 6: Looping
- [x] 7: Sync
- [x] 8: Jog, nudge, and scratch
- [x] 9: DDJ-FLX4 mapping
- [x] 10: SQLite library
- [x] 11: Screen
- [x] 13: Controls the engine already has
- [x] 14: Cues and loops the deck still lacks
- [x] 15: Catalogue follow-ups

## 1. Playback and the two-deck mix

The callback owns playback. Play, the channel faders, and the crossfader are on the FLX4.

- [x] The audio callback owns playback. Commands are `Copy`, queued, and applied at the start of the buffer
- [x] The engine renders into a caller's buffer and does not open a device
- [x] Two decks summed with an equal-power crossfader and a gain per deck
- [x] Play on the FLX4
- [x] Channel faders and the crossfader on the FLX4
- [x] A move of a channel fader or the crossfader glides, so it does not click

## 2. Tempo, pitch, and key lock

Tempo and pitch are different numbers. Key lock is on by default and is switched in the settings strip, because the FLX4 has no button for it. The stretcher itself is block 21.

- [x] Tempo and pitch are separate numbers
- [x] Key lock between 0.25× and 4×, bypassed at unity tempo
- [x] Tempo fader, 14-bit, Pioneer direction, ±8%

## 3. Beat grid

One tempo and a first beat. Quantize, loop snap, and sync read this grid. A flexible grid is block 16.

- [x] A fixed grid: one tempo and the frame of the first beat
- [x] `library analyse` stores that grid
- [x] The host copies the grid onto the deck at load
- [x] The overview draws the grid

## 4. Cues

The main cue and eight hot cues, from the pad to the catalogue and back. The screen draws them. A memory cue sits in the catalogue, and the deck holds the list (block 14).

- [x] Main cue and eight hot cues at the exact playhead
- [x] The cue button: store the playhead while paused, jump to it while playing
- [x] Hot cue pads: set while paused, jump while playing
- [x] Main and hot cues are put on the deck at load
- [x] Cue edits are written back when playback stops, and a stored memory cue is left in place
- [x] Cues are marks on the overview

## 5. Quantize

The engine reads the division, which gestures snap, and the phase source, every buffer. They are changed on the screen, not from the FLX4.

- [x] Quantize, with a press in the second half of the division waiting for the next one
- [x] Division, which gestures snap, and the master's phase while sync is on

## 6. Looping

The read wraps and the join crossfades. Loop in, loop out, and loop exit are on the FLX4. The screen draws the loop and the slip ghost. Loop roll and beat jump came to the pads in block 13. A latched beat loop, and halve and double, are blocks 14 and 17.

- [x] Loops wrap the read and crossfade the join
- [x] Loop in and loop out snap to the grid
- [x] Setting a loop never moves the playhead: loop in and loop out take a beat only within the cue snap, an out point just behind the playhead sends it round as a lap, and a beat loop or roll starts on the division at or before the playhead
- [x] Loop roll with slip returns to the unheard playhead
- [x] A seek ends a held roll and leaves the loop from before it, and a roll that does not fit in the track changes nothing
- [x] Beat jump
- [x] Loop in, loop out, and loop exit on the FLX4
- [x] The overview draws the loop, and the zoomed wave draws the slip ghost
- [x] Both waves draw the loop the deck is in as soon as it is set, and a loop in waiting for its out grows to the playhead
- [x] The live loop checked with loop in, loop out, beat loop, halve, and double on a plugged-in FLX4

## 7. Sync

How it behaves is in [direction.md](direction.md#beat-sync). Sync seeks once, then bends. The sync button and the master are on the FLX4. Shift and CUE arms start-on-next-cue (block 13), and the screen marks the cue that will fire.

- [x] Sync seeks once on engage, then bends by at most 3%
- [x] A 140 BPM track following 70 stays at double-time
- [x] Start on the master's next cue
- [x] Sync and sync off on the FLX4
- [x] One sync state for both decks: on, semi, and off. A tempo change on either deck moves both
- [x] The deck that is loaded, started, or pressed adapts, and a deck that plays is left alone
- [x] A late press on a hot cue lands on the beat while sync is on, and the cue button stops exactly on the cue
- [x] A half-time deck is not pulled around on every other beat
- [x] The engine chooses the master from what plays and how loud it is
- [x] Beat sync checked on a plugged-in FLX4: the three modes and their light, a brush of the wheel against a real bend, and a start before and after the beat

## 8. Jog, nudge, and scratch

Three inputs. The wheel is mapped. Touch scratches. A free wheel nudges while the deck is playing, and scrubs while it is paused.

- [x] Nudge, jog, and scratch are three separate inputs
- [x] Jog touch scratches, a free jog nudges
- [x] A scratch and a paused scrub move the track as far and as fast as the hand, 720 steps to one turn of a record
- [x] Pieter tried that on the FLX4: a slow turn to place a cue, a turn at playing speed, and a scratch

## 9. DDJ-FLX4 mapping

The file is data. The buttons for play, cue, sync, loop, tempo, and the wheel are ticked in the blocks above. Further buttons are read from the device when their block comes up.

- [x] Mapping is a TOML file, and the engine does not mention the controller
- [x] Soft takeover, with the fast-sweep exception
- [x] `dj-host listen` prints messages so a mapping can be read from the device

## 10. SQLite library

The catalogue. The grid and the main and hot cues are copied in the blocks above. Removing a missing file, saving a loop, and showing playlists are blocks 14 and 15. Search by words, key, and tempo is one query, and the library pane sends all three.

- [x] A track is the audio hash plus metadata. Retagging keeps it and a re-encode starts a new one
- [x] A location is a library root plus a relative path. Moving the music folder changes the root
- [x] `library scan` reads tags and skips a file whose size and modification time did not change
- [x] `library analyse` stores a waveform picture, a peak and a body level for each slice
- [x] An old waveform picture is rewritten without measuring the tempo again
- [x] Search by words, key, and tempo range
- [x] Playlists keep their order

## 11. Screen

The window follows the deck. It loads a track and listens for position and speed. The settings strip edits a grid, a mark, and the tempo. Play, sync, and the mixer stay on the controller.

- [x] The host serves the catalogue on localhost. The window does not open the database
- [x] Two stacked deck strips: facts on the left, the waveform on the right
- [x] Library list with search, virtualised
- [x] Keyboard: arrows move, Ctrl+1 and Ctrl+2 load a deck, double-click loads deck 1
- [x] Choosing a track loads it onto the deck in the host
- [x] The host publishes each deck's position and speed over a WebSocket
- [x] Playhead and elapsed time follow the deck, extrapolated and capped at 0.1 s
- [x] The overview draws a body level and a peak per slice
- [x] A zoomed waveform centred on the playhead, next to the overview
- [x] Check on the hardware that the FLX4 drives the decks in `dj-host screen`, and the strip follows
- [x] Tauri desktop shell, so the window is an app and not a browser tab
- [x] The window says when the host is not running, and reconnects
- [x] BPM, key, time left, and pitch are status boxes: the ground turns orange or red when the incoming deck does not fit the other, and the last seconds blink ([style.md](style.md))
- [x] The settings strip between the decks and the library edits the grid and the marks, glides the tempo to the fader or to zero, and holds quantize, the fader range, key lock, and master ([direction.md](direction.md#settings-strip))
- [x] A deck that plays refuses another track. The settings strip switches that off, and `deck.load_lock` sets how it starts
- [x] A click on the overview moves the playhead while the channel fader is down. With the fader up the pointer is a forbidden sign
- [x] The load lock and the click on the overview checked with the FLX4
- [x] A right-click on a deck opens a menu with play, cue, jump, and loop, for when no controller is attached
- [x] The settings strip checked with the FLX4: the fader box against the real fader, an edit while a deck plays, and the fader range

## 12. Mixer and the FLX4 outputs

The sum is one stereo buffer. `render_engine` writes that pair to channels 1–2. Channels 3–4 are the headphones. The master-cue button gates the master sum, and the cue-mix knob blends that gated master with the channel-cue sum, in a straight line from 0 (channel cues only) to 1 (master only). A per-deck cue adds that deck to the channel-cue sum, after its EQ and filter and before the fader and the crossfader. With no deck cued, the channel side is silence: the button off leaves the headphones silent at every knob position, and the button on plays the knob's fraction of the master. With a deck cued, the button only gates the master side of that blend. Each deck has a three-band EQ and a filter. The two split frequencies live in one place (`dj_protocol::crossover`); the coloured waveform reads that same pair. The knobs and the per-deck cue buttons are block 17.

- [x] The FLX4, when it is plugged in, plays main on channels 1–2 and headphones on 3–4
- [x] A queued master-cue button. It gates the master sum into the headphone mix. While it is off, the master side of that pair stays silent at every cue-mix position
- [x] A queued cue-mix position, from 0 to 1. It blends the channel-cue sum with the gated master. 0 is channel cues only. With no deck cued that side is silence. 1 is the gated master. 0.5 is halfway
- [x] The master cue button on the FLX4, read with `dj-host listen` and bound in the map
- [x] An offline test: with no deck cued, the button off leaves the headphone frames silent at every cue-mix position; the button on, 0 is silence, 1 matches main, and 0.5 is half the master
- [x] EQ and a filter on each deck, with one crossover shared with the waveform bands
- [x] A per-deck headphone cue mixed into that same headphone pair
- [x] A limiter on the master: a stretched club master peaks up to 4 dB above full scale, and two decks can add up to more
- [x] Auto gain from the stored loudness and peak, switched in the settings strip and set in `dj.toml`
- [x] The TRIM knobs of the FLX4
- [x] The channel level meters of the FLX4, checked on the unit
- [x] The screen shows auto gain, TRIM, and their total for each deck
- [ ] Auto gain, TRIM, and the limiter checked with the FLX4

## 13. Controls the engine already has

The engine could do each of these before a button could. Loop roll releases back to the slip playhead. Beat jump moves on the grid. Key lock and quantize stay on the screen: the FLX4 has no button for either, and beat sync already covers most of what quantize would be reached for. A controller with its own button can still bind them.

- [x] Loop roll from a pad
- [x] Beat jump from a pad
- [x] A queued command chooses the master deck
- [x] The controller sends that command: holding the sync button
- [x] Holding the sync button checked on a plugged-in FLX4
- [x] A queued command arms start-on-next-cue, and a queued command clears the arm
- [x] The controller sends those commands: shift and CUE arms a paused deck, and again drops the arm. CUE and PLAY blink in turn while it waits
- [x] The arm reads the master's cues again as it plays, so a jump, a moved cue, or another track does not launch the deck in the wrong place. It is dropped when the deck is started by hand or takes another track
- [x] Shift and CUE checked on a plugged-in FLX4
- [x] The live state names the cue that will fire, and the screen marks it
- [x] A line along the bottom of the zoomed wave leads from the playhead to that cue

## 14. Cues and loops the deck still lacks

The deck holds the memory cues. A saved loop stays stored, and loading does not arm it. Block 17 binds them: 4 BEAT/EXIT and the BEAT LOOP pads set the latched loop, and CUE/LOOP CALL halves and doubles it.

- [x] A latched beat loop of a given length. Releasing the pad leaves it on. Loop roll stays a hold
- [x] Halve and double the active loop. A change ahead of the playhead does not click
- [x] Memory cues on the deck: set, clear, and jump, restored on load, and start-on-next-cue can count them
- [x] The deck's loop is written back when playback stops. Loading leaves the loop stored
- [x] The CUE button, CDJ style: paused away from the main cue it stores the playhead, paused on it a hold plays and the release returns and pauses, play during the hold keeps playing, and while playing it returns and pauses
- [x] The CUE hold checked on a plugged-in FLX4
- [x] A pad jumps to its hot cue, playing or paused, and an empty pad stores one. Shift and a pad clears it, as on Pioneer gear. The FLX4 sends shifted pads one channel up
- [x] Shift and a pad checked on a plugged-in FLX4
- [x] A main cue or hot cue set within the cue snap of a grid beat is stored on that beat. Memory cues and restored cues stay exact
- [x] A loaded deck waits on its main cue
- [x] Auto cue: a track with no stored main cue gets one on its first sound, -60 dBFS by default. A first sound within the cue snap of a grid beat takes that beat. An untouched auto cue is not written back
- [x] The live state carries the deck's cues, so the screen marks a cue as soon as it is set
- [x] Each mark kind has its own colour: the main cue is amber with a head at both edges, pads are blue flags along the top, memory cues are red flags along the bottom, and a loop is green. Pads and memory cues show their number
- [x] Loading another track on a deck writes back the cues of the track it replaces
- [x] Hot loops: shift and an empty pad while a loop is on stores that loop on the pad, and the pad jumps to its in point with the loop on. A roll is a hold, so a pad set during one stores a plain cue. The catalogue keeps the out point, loading does not arm it, and the waves draw it as a blue bar from the pad to its out point
- [x] Hot loops checked on a plugged-in FLX4
- [x] Auto hot loops: the loop turns on when the playhead reaches its in point. After loop exit it waits for the next pass

## 15. Catalogue follow-ups

- [x] Remove locations whose file is gone, without losing the track's cues
- [x] Playlists in the library pane
- [x] The library pane can filter by key and tempo
- [x] Playlists sit in a tree of folders. A folder holds folders and playlists, a playlist holds tracks, and a name is unique within its folder
- [x] A playlist can hold the same track twice. The collection holds each audio hash once
- [x] The tree and the track list each have their own search box
- [x] Sort by a column, or keep the set order. Dragging rows reorders the set, a sort can become the order, and Ctrl while dragging copies
- [x] Drag tracks onto a playlist, and folders and playlists around the tree
- [x] One played flag per track, set when the track is heard on the main output for the time the config file names, and reset per track, playlist, or folder
- [x] History: one session per run of the host, and a play or a whole session can be removed
- [x] Right-click menus in the tree and the list: remove, played state, analyse or reanalyse, whichever the track needs, rating, colour, edit
- [x] Edit a track's title, artist, album, genre, label, year, key, comment, rating, and colour. The edit stays in the database, and a rescan or the analyser keeps an edited field
- [x] Edit a playlist's name, notes, and colour, and lock it
- [x] Smart playlists: a saved search by words, genre, key, tempo, and played state
- [x] Add files with the system picker or a drop from the file manager. A file outside every library folder proposes a new folder, which can be changed before it is added
- [x] Badges for played, on deck, missing file, and analysis waiting; totals and time left under the list
- [x] Loading the cursor's row moves the cursor to the next track that is not played, missing, or on a deck, so LOAD can be pressed again for the next one. It replaces the green "next in the set" mark
- [x] Undo for list and tree edits, columns to choose and resize, and export to M3U
- [x] Pinned playlists: a right-click pins or unpins a playlist, and the pinned ones sit in a flat list above the tree in the order they were pinned, and a drag reorders them. A press of the browse knob switches it between the open list's tracks and the pinned playlists, and a turn on the pinned side opens the next one, going round at either end
- [x] A playlist that a deck plays from has a play mark in the tree and the pinned list. The screen names the playlist when it loads a track, and the host gives it back on the feed, because a track can be in many
- [x] Add to playlist offers the playlists that play, then the pinned ones, and Other… searches the rest. Tracks go to the start, to the end, or after the playing track. With both decks playing from one playlist, that is after the later one
- [x] Prepare: a right-click mounts a playlist at the right of the open list. Tracks dropped on it are copied and never leave the list they come from, and a drag inside it changes its order
- [x] Search ignores accents and marks and takes its words in any order: `celine` finds `Céline`, `ac dc` and `acdc` find `AC/DC`. The folded words sit in their own table, kept by triggers
- [x] A search with a playlist or the history open also shows the collection's other matches below it, under their own heading, the first 200. The cursor and the browse knob go on into them, and a drag puts one into the open playlist
- [x] The screen's reads use their own connection to the catalogue, in write-ahead mode, so a long search never makes a LOAD wait
- [x] The browse knob press checked on a plugged-in FLX4
- [x] Check in the window, with the FLX4, that a track heard past the threshold is marked played and lands in History
- [x] Check in the Tauri window that the file picker and a drop from Explorer add tracks

## 16. Loading and analysis that keep up with a real library

Decode on a worker. The callback reads published chunks. Analysis stays off that thread.

- [x] Decode on a worker and publish chunks, so a deck starts before the whole file is read
- [x] A newer load on the same deck wins over a load still decoding
- [x] A load does not allocate or free on the callback
- [x] A track on a deck is decoded to its end, also when a newer load on that deck fails
- [x] A decoded chunk that is not ready yet plays as silence with a fade
- [x] An MP3 frame that fails to decode plays as silence of its own length, so the file keeps its timeline. A stream where almost nothing decodes is refused
- [x] AAC in an MP4 container (`.m4a`) plays and is analysed. Its hash covers the codec, channels, rate, and `mdat`, so a tag editor that rewrites the rest keeps the track
- [x] Speed up the beat-grid estimate enough for a full library
- [x] The loaded track is analysed before the batch queue
- [x] The grid is on the kick and stays there to the end of the track: the beat comes from the pattern of the whole beat, learned from grids prepared in rekordbox, and the tempo from one line through all sections
- [x] The line under the list shows how far the analyser is, with a cancel, and a track that could not be analysed says why
- [x] Musical key
- [x] Loudness (EBU R128) and peak, stored for replay gain
- [ ] A partial waveform while a track is still being read
- [x] The analyser can store a flexible grid
- [x] A recording whose tempo changes, such as a live-drummed track, gets a flexible grid that follows it, and every other track keeps one tempo. The rekordbox export has no grid that changes tempo, so it is scored on steady tracks that were warped by a known amount
- [x] The deck follows a flexible grid: quantize, loops, and sync read the beat under the playhead, and sync holds two decks together through a change
- [ ] A track with a tempo that changes, tried on the FLX4 and by ear in a mix
- [ ] The tempo is the beat and not a harmonic of the bar: a pop or hip-hop pattern is not read at 3/4, 5/4, or 3/2 of its tempo
- [x] A grid edit writes back. A flexible grid is not edited beat by beat: One tempo replaces it, and Undo brings it back
- [x] A list of rows no longer loads every waveform picture: the picture has its own table with its first bytes beside it, and the migration compacts the file
- [ ] A collection of more than 10,000 tracks keeps up. Build a synthetic catalogue of that size, measure the start and any upgrade, the tree, the collection list, a search with and without an open playlist, a load, and the analysis queue, and speed up what makes the screen or a LOAD wait

## 17. The rest of the controller

Read from the device, then bind. Master cue is block 12. The numbers come from another project's FLX4 map, numbers only. Every bound control and light was then tried on the unit; the pad modes with no engine yet were not. The mapping reads the engine through one `State`, so a toggle, soft takeover, and a light all see the same values. The FLX4 switches pad mode in hardware: each mode sends its own notes, so the map has no mode of its own. Shift and a BEAT LOOP pad rolls, which also binds loop roll and beat jump from block 13.

- [x] EQ and the filter on the hardware knobs, with soft takeover. Fully left kills the band, 12 o'clock is flat and bypassed, fully right is +6 dB
- [x] The headphone cue-mix knob bound in the map
- [x] The tempo fader has to catch the tempo again after sync, a glide, or another fader range. Its next step used to pull the deck back
- [x] Headphone cue per deck on the hardware
- [x] Browse knob and load buttons. The host counts them in the live state, and the screen moves its cursor and loads that row
- [x] Beat loop on the pads and 4 BEAT/EXIT, halve and double on CUE/LOOP CALL, and the pad modes listed in the map
- [x] LEDs follow the engine: play and cue blink like a CDJ, sync, headphone cue, hot-cue pads, the beat-loop pad of the loop that is on, and the pad-mode button of the mode each deck is in. The FLX4 does not light its own mode buttons, and it cannot be asked which mode it is in, so the host starts from HOT CUE
- [x] Browse, both LOAD buttons, 4 BEAT/EXIT, the EQ and filter knobs on both decks, the headphone MIX knob, CUE/LOOP CALL halving and doubling a loop, the BEAT JUMP pads, the BEAT LOOP pads, and the shifted roll checked on a plugged-in FLX4
- [x] Every light checked on a plugged-in FLX4: PLAY, CUE, SYNC, headphone CUE, the hot-cue pads, the BEAT LOOP pads, and the pad-mode buttons
- [ ] The other pad modes pressed with `dj-host listen`, PAD FX1 and PAD FX2 included
- [ ] CUE/LOOP CALL with no loop on calls the memory cue before or after the playhead

## 18. Config file

Many options, one file, a default for every key. Live controls win after launch. Restart stays limited to the sound card, the sample rate, the buffer size, and whether a port is bound.

- [x] `dj.toml` beside the host, or `--config`, sets how long a track plays before it counts as played, 30 s by default
- [x] `deck.auto_cue` turns auto cue off, and `deck.auto_cue_db` sets its level
- [x] `deck.cue_snap_ms` sets the cue snap for main, hot, and auto cues, 50 ms by default, 0 for off
- [x] `effects.echo_feedback` sets how fast the repeats of Low Cut Echo fall, 0.4 by default
- [x] The controller's sound card is used when it is plugged in at the start, and the default output otherwise
- [x] A controller plugged in after the start connects, and the sound moves to its card. The search rests while it is connected and starts again when it is gone
- [x] When the controller is unplugged, the decks go on through the default output, and the sound goes back when it returns
- [x] When a deck plays and none of the sound arrives at the card, the card is opened again
- [x] The FLX4 falls asleep when nothing plays on it, and stays silent when the app opens it then. The app wakes it first, checked by ear on the unit
- [x] Plugging in the FLX4 after the start checked on the unit: buttons, lights, fader positions, and sound. The same after unplugging it, with a deck stopped and with one playing
- [x] The crossfader can be switched off in the settings strip, and `mixer.crossfader` sets how it starts
- [ ] One config file with a default for every key
- [ ] The file sets quantize and the tempo fader range at launch. Today they start from their defaults and the map
- [ ] Live controls win over the file for the rest of the session
- [ ] The file chooses which cue kinds start-on-next-cue counts

## 19. Control API and the host

The screen loads a track over localhost and listens for position and speed. This block is the shared control socket.

- [x] The live socket takes grid, mark, quantize, fader range, key lock, master, and glide messages from the screen
- [ ] Control over a WebSocket: load, seek, play, loops, sync, library queries
- [ ] Message types defined once in `protocol` and generated for TypeScript
- [ ] Handshake with a protocol version, and a refusal for the wrong version
- [ ] An external block can take over a role
- [ ] A crashed analyser, controller host, UI, or show publisher restarts without stopping playback
- [ ] `cargo deny` installed and run before a commit that adds a dependency
- [ ] GitHub runs the tests, clippy, and `cargo deny` on Windows for every pull request

## 20. Waveform look

- [x] Three frequency bands in colour, from the same crossover as the EQ
- [ ] Real samples at high zoom
- [ ] Playhead latency compensation from the sound card's delay
- [x] Make the movement look smooth
- [x] The waves slide without jitter or shimmer: a position comes with its moment, and a move does not cut the picture anew ([04-waveforms.md](research/04-waveforms.md#smooth-movement-in-a-web-view))
- [ ] Pieter looks at the movement in the app window with his own tracks
- [x] The overviews share one scale, and the next track lines up with the playhead of the playing one ([direction.md](direction.md#screen))
- [x] `+` and `−` on the zoomed wave, in small steps from 4 to 16 beats
- [x] The playheads of the overviews become one line while both decks play at one tempo
- [ ] Align track mode: both tracks zoomed out, a gesture moves the grid

## 21. Key-lock stretcher

Our own phase vocoder replaced the overlap-add, which lost the bass and played a 44.1 kHz file sharp on a 48 kHz card. It measures at least as well as Signalsmith Stretch on the same tracks and keeps attacks sharper, so the Signalsmith build is no longer needed.

- [x] The pitch holds from bass to treble, whatever the rates of the file and the card
- [x] Attacks are copied from the recording, on the beat
- [x] Reads between two frames are band-limited, with key lock on or off
- [x] Hiss and hi-hats do not ring at very low tempos: from 18% slower the hiss is made anew instead of repeated
- [x] Pieter listens to it on the FLX4 with his own tracks
- [x] Only attacks are treated as attacks, the harmonics of a voice stay in step, and notes up to 1300 Hz are told apart ([03-pitch-lock.md](research/03-pitch-lock.md#our-own-stretcher-measured))
- [x] Pieter compares it with the version before, blind (`experiments/keylock_listen.py`): 18 to 12 for the new one
- [ ] Pieter listens to the new version on the FLX4

## 22. Lighting OSC feed

Last. The show side listens. It cannot start a deck, move a fader, or write a cue. The callback publishes a lock-free snapshot. A network thread sends it. The host already has most of these numbers in its snapshot (`crates/host/src/snapshot.rs`). The bar phase is only as good as beat 1 of the grid, which the analyser puts on the wrong beat in about one track in four ([Later](#later)).

- [ ] A `show` crate that only listens to engine state and cannot control playback
- [ ] The callback publishes a lock-free snapshot; a network thread sends it
- [ ] Off until the config turns it on
- [ ] Per deck: playing, tempo, effective BPM, key, position in seconds and beats
- [ ] Beat phase and bar phase in `[0, 1)`
- [ ] Active loop and the next cue ahead of the playhead
- [ ] The part the deck is in, how far into it, and which one comes next and when, so the lights can prepare for the return of the kick. Nothing for a track without a fixed grid
- [ ] Title, artist, and library id repeated in the stream
- [ ] An event when a deck loads a new track or a cue changes
- [ ] 30–50 messages a second
- [ ] An offline test: a click track at a known tempo gives the right beat phase

## 23. Effects

What it does is in [direction.md](direction.md#effect).

- [x] Low Cut Echo in the engine: on and off, depth, length in beats, on channel 1, channel 2, or the master
- [x] The BEAT FX section of the FLX4 bound, with the light on ON/OFF
- [x] The screen shows the length, the channel, and the depth
- [x] The channel switch, the arrows, ON/OFF, and the depth knob recorded with `dj-host listen`
- [x] At the start the FLX4 reports its faders, knobs, and the channel switch, and the engine takes them as they are
- [x] The BEAT FX section tried in the app on a plugged-in FLX4, with ON/OFF, its light, and the arrows also tried with the switch on 2
- [ ] Pieter listens to it with his own tracks: how fast the repeats fall, how much bass goes, and the range of the depth knob
- [ ] FX SELECT, once there is a second effect
- [x] Noise on the CFX knobs, next to the filter ([direction.md](direction.md#channel-knob))
- [x] SMART CFX switches the CFX knobs on and off, and with shift opens a list on the screen to choose the effect
- [x] `effects.noise_db` sets how loud the noise is, 10 dB under a track by default
- [x] SMART CFX, with and without shift, its light, and the list tried on the FLX4
- [x] Pieter listens to the noise with his own tracks: its level, and the gentler fade around 12 o'clock

## 24. rekordbox USB sticks

How an import behaves is in [direction.md](direction.md#rekordbox-usb-sticks). A stick can hold two libraries: Device Library (`export.pdb`), which players up to the CDJ-3000 read, and OneLibrary (`exportLibrary.db`), the only one the CDJ-3000X, XDJ-AZ, OPUS-QUAD, and OMNIS-DUO read. rekordbox 7.2.11 and later writes both.

- [x] Read the playlists, tracks, grids, cues, and loops of a stick
- [x] Copy the audio into the imports folder, except tracks the library already has
- [x] An import dialog with progress, a stop that can be picked up again, and a list of what did not come over
- [ ] Pieter plays an imported playlist on the FLX4 and checks the cues and the grids
- [x] Export a playlist as Device Library, with grids, cues, and waveforms
- [x] Pieter opens an exported stick in rekordbox and compares it
- [ ] The exported stick tried on a CDJ or an XDJ, and on a player that only reads OneLibrary. This waits until there is a player to borrow, because Pieter has none
- [x] Export as OneLibrary as well, without OpenSSL
- [x] A progress bar and the time left for an import and an export
- [ ] Import a stick that only has a OneLibrary
- [x] Import the phrases rekordbox found, also alone for tracks that are in the library, and show them under the overview
- [x] Pieter marks 30 varied tracks by ear, because what rekordbox calls a chorus is not where the energy is
- [x] Our own parts for every track with a fixed grid, measured against those marks, under the overview
- [ ] Pieter judges the parts while he mixes, on tracks he did not mark
- [ ] Export the phrases as well

## 25. Ready for a live set

What can stop the music or lose work in front of a room.

- [x] The audio thread runs above the others. cpal 0.15.3 asks for it with a thread id where Windows wants a handle, and drops the error, so the thread stayed at normal priority. The callback now asks for it itself. Measured: 15, time critical
- [x] Batch analysis yields to a playing deck, and its thread runs below the others
- [x] A cue or a hot loop on a deck is stored 0.3 s after the last change, whatever set it
- [ ] Try that on the FLX4: set a hot cue, end the host in Task Manager, and find the cue back
- [x] Closing the host's window stores the cues and the catalogue, as Ctrl+C does
- [x] Count the buffers that came too late, and show it while the set runs. The settings strip warns before that, when making the sound takes 70% of the time there is for it
- [x] Copy the catalogue before an upgrade changes it, and keep a few dated copies
- [x] The screen stays on while a deck plays
- [x] A release build that starts with one click, without Vite and without consoles: `scripts/build-app.ps1` makes `app/DJ.exe`. The catalogue and `dj.toml` are in `DJ Library` in the music folder
- [ ] Play a whole set with that build and the FLX4, and look at the late buffers after it

## 26. A download for everybody

Someone who does not write software can install the app.

- [x] A Windows installer for one user, without admin rights, that also gets WebView2 when it is missing
- [x] The host runs without the Visual C++ runtime, which a clean Windows does not have
- [x] The licence texts of the packages in the app are installed with it
- [x] GitHub runs the tests for every pull request, and builds the installer for a version tag
- [x] The README starts with a picture and a download
- [ ] Publish the first version
- [ ] Install it on a computer that never had the build tools, and mix on it

## 27. Autoplay

Background music before a party. How it behaves is in [direction.md](direction.md#autoplay).

- [x] The working example of the bar, with every state
- [x] A deck waits for the end of the other one and starts on that sample, and a skipped track fades out
- [x] The host picks the tracks, loads ahead on the free deck, skips what cannot be played, and gives way to the DJ
- [x] Autoplay in the menu of a playlist and a smart playlist, and the bar above the library
- [ ] Try it on the FLX4: a closed fader, the crossfader to one side, a load on the free deck, and taking over
- [ ] Pieter leaves it on for an evening, with a playlist that repeats

## 28. Mapping screen

Anybody can map their own controller and share the file. One file is one device. How the files are chosen is in [direction.md](direction.md#controllers).

- [x] Mapping files in `Controllers`, beside the settings. The one that fits the connected MIDI port is used, and the user's own goes before the one that came with the app
- [x] A file that is added or saved works at once, also while a deck plays. What a hand holds is let go first, and a file with a mistake keeps its last good version
- [x] An own file tried on the FLX4: a saved change works at once, and removing the file brings back the one that came with the app
- [ ] Try that on the FLX4: save a change while a deck plays and a platter or a roll pad is held
- [x] What other controllers need: buttons that send a CC, a shift that leaves the numbers as they are, pitch bend, a 14-bit fader that sends its low byte first, and a light with a colour value
- [x] A mapping file can be changed row by row and written back, and a row is worked out from what a control sends
- [ ] Try the new kinds of messages on a controller that is not the FLX4
- [ ] A working example of the screen in `design`
- [ ] The screen: learn one control or all of them, copy deck 1 to deck 2, count the steps of the wheel, and test a light
- [ ] The screen says that a connected controller has no mapping, and what is wrong with a file
- [ ] Import and export. A file with rows this version does not know is used without them, and a setup message is mentioned before it is sent
- [ ] A short guide for somebody who sends us a mapping
- [ ] Pieter maps the FLX4 from nothing on the screen, and the result is compared with our own file

## Later

- HID controllers, and two controllers at once
- A controller whose sound card has another name than its MIDI port
- The library list shows key and tempo as chips, compared with the leading deck
- Import from Traktor and Serato
- Record the mix to a file
- Stems and automix
- Ableton Link, if Ableton grants a separate licence
- MIDI clock out
- More decks than two
- What the SAMPLER, KEYBOARD, KEY SHIFT, and PAD FX pads do. None of them has an engine yet
- A signed installer, so Windows does not warn about it. That takes a certificate that costs money each year
- The app says that there is a newer version
- If a 96 kHz card is ever used, scale the grain lengths with the card's rate. The pitch is already right there, but the grains last half as long and the band splits land twice as high (`NOMINAL_RATE` in `keylock.rs`)
- Bar 1 from the music. The first beat with a run of attacks is bar 1, which is right on 108 of 141 playlist tracks whose beats are right. Chord changes alone get 100, the first sound 101, kick and loudness about 55, and chord changes overruling the first beat fix as many as they break. Many misses are radio edits that start mid-bar. It needs a downbeat model trained on labelled tracks. The settings strip already moves the grid by a beat and puts beat 1 at the playhead
- A key that has the analyser follow the tempo of one track, for a drifting track that it was not sure about
