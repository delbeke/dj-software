# Screen style

How the screen looks, for every new or changed UI element. [direction.md](direction.md#screen) says what the screen shows. This file says how it is drawn. The working example is [design/status-boxes.html](../design/status-boxes.html): open it from disk to try every state. Its defaults are the chosen style. The other options in its menus are not.

The style is a computer display from an old space film: flat colour panels, drawn numerals, short capital labels. It borrows the display, not the machine around it. No bezels, knobs, screws, or curved glass, and no scanlines (tried, too busy) or glow.

## The box

A fact that can change or need attention goes in a box. The number and the background both carry information, so a state can be read without reading the number.

- Square corners, flat fill, no border, no shadow, no gradient. Boxes sit 4 px apart.
- Top line: the label on the left, and a short note on the right when there is one (`Match`, `−2.00`, `of 6:12`).
- Below it: one large value. A second value that matters less sits beside it, small and dimmed, with its own label: the heard BPM is large, `Orig 126.00` is small.
- One fact per box. The most important box is wider, not a different colour.
- A box keeps its size and place when its value or state changes.
- In a table the box becomes a chip: the value alone, 20 px high, with the same states.

Names and prose are not boxed: titles, artists, menus, dialogs, messages. They stay plain text on the dark ground.

## States

| State | Meaning | Background | Text |
|---|---|---|---|
| `idle` | A fact, nothing to do | `#143540` | `#c3f1f0` |
| `good` | Fits the other deck, or a warning that is over | `#23786f` | `#eafffa` |
| `warn` | Off, and it can be fixed or there is still time | `#ff9d1c` | `#1c0f00` |
| `alarm` | Wrong, or about to go wrong | `#ff3a26` | `#1d0200` |
| `none` | No data: not analysed, or no track | `#143540` hatching, 2 px in every 7 | `#2d6270` |

- Orange and red mean a state and nothing else. Do not use them for decoration, hover, selection, or a brand accent. The waveform's lows and the parts of a track are the two exceptions, under [Waveform](#waveform).
- Colour is never the only signal. The label or the note changes too: `Key` becomes `Near` or `Clash`, and `Pitch %` becomes `Far %`.
- A problem between two decks is shown once, on the incoming deck. The leading deck stays `idle`. With one deck playing, that one leads. With both playing, the one that ends first leads. With neither playing, deck 1 leads.
- No data is never shown as `good` or `warn`.
- A box can fill as a gauge: a 17% black layer grows behind the text. It shows only in `idle`, so orange and red stay at full strength.

## Blinking

Blinking is for something that needs a hand within seconds. Today that is two things: the time left on a playing deck, below 5 seconds, and the pitch of a loaded track that is stretched too far and has not started, while another can still be chosen. A deck in a loop is not running out, so its time does not blink. Nor does that of a track that autoplay follows with another. Adding a third one is a decision for Pieter.

- A hard swap every 250 ms, two blinks per second, no fade. Never faster than three per second.
- The second half is `#ff3a26` text on `#2b0703`, so the value is readable in both halves.
- One clock drives every blink, so two boxes blink together.
- With `prefers-reduced-motion` the box stays solid `alarm`.

## Keys

A box is a fact. A key is something to press. [design/settings-strip.html](../design/settings-strip.html) is the working example, and `ui/src/lib/Key.svelte` is the key in the app.

- Square corners and flat, like a box, on a grey just above the ground, `#1c1f26`, with `#e7e8ec` text. Never teal, so a fact and a key cannot be confused. Hover is `#2f333d`.
- The action is at 13–15 px. Its unit or its value sits under it as a small capital caption: `−10` over `ms`, `Auto` over `On`.
- On is `#414651` with a 3 px bar of `#e7e8ec` along the bottom. The bar carries the state, not the grey alone.
- Nothing to do: no fill and no outline, only dim text, `#5c616b`. The key keeps its place.
- A value that can be stepped is a box between its keys, 2 px apart, smaller steps nearer the box. Groups sit 28 px apart, 14 px in a narrow window.
- What is selected has a 2 px white outline: a mark on the wave, and the box that opened the strip. A box that can be opened shows a 1 px outline on hover.

## The effect list

The list of effects for the CFX knobs, opened from the controller. It is drawn by `ui/src/lib/EffectList.svelte`.

- It is in the middle of the window, 280 px wide, on the window's ground with a 1 px divider around it. Nothing behind it is dimmed, and a click goes through it.
- A small capital line at the top has `CFX` at the left and `On` or `Off` at the right.
- Each effect is a row in the grey of a key, its name at 20 px so it can be read from the decks. The chosen one has the grey of a key that is on, and its 3 px bar stands at the left, because the rows are under each other.
- It goes two seconds after the last press, in 150 ms.

## Settings strip

What it is for is in [direction.md](direction.md#settings-strip). It is drawn by `ui/src/lib/SettingsStrip.svelte`.

- 92 px high: a 44 px row with 20 px of empty ground above it and 28 px below. The empty ground separates it from the library, not a line. There are no lines inside it either.
- The left 200 px names the subject, and in General the effect's box sits beside the word. It is always `idle`: the note says `On` or `Off`, and the fill is the depth while it is on. It is there because the right end belongs to the fader boxes.
- The name is in line with the deck facts and with the track's colour bar. The rest is keys and boxes.
- One row, no scrolling and no second row, also at the minimum window of 960 px. When a subject does not fit, take a key out. A larger step is Shift or a drag on the wave, not another key.
- With nothing wrong, General shows no fader box. It appears at the right end when a fader is out of line, so nothing else moves. The boxes of the limiter and the sound come up there too. In a narrow window the keys give up their place for these boxes: load lock and auto gain first, then the crossfader, then key lock, then master.
- Undo and Close are always at the right end.
- A grid whose tempo changes has `Flexible` as the note of its BPM box, and the box follows the playhead. The keys that edit are dim, and One tempo stands in the place of Tap.
- The limiter box is `warn` while the limiter takes 3 dB or more off the mix, for at least a second. Then it is `good` for five seconds, and fades out in 200 ms. A new peak turns it back to `warn`. The value is how much it takes off now, `↓3.4`. The note is `dB`, and `OK` while it is green.
- The sound box is not there while all is well. It is `warn` while making the sound needs 70% or more of the time there is for it, and for two seconds after: `82`, with the note `% load`. It is `alarm` for ten seconds after a buffer reached the sound card too late, which is a gap the room can hear. The value is then how often that happened since the start, with the note `Late`. It does not blink, because no hand can fix it within seconds. The load of the whole computer is not shown: it can be low while the sound has gaps.
- The fader box is `warn` when the hardware fader is too far from the deck's tempo for soft takeover to catch. The large value is how far to move it, with a drawn arrow for the way: `↓1.59`. The fader's own value is the small note. In line, the arrow is gone.

## Type

- Large values are drawn as strokes on a 4 × 6 grid (`ui/src/lib/glyphs.ts`), 0.72 units thick with square ends. Digits have one width, so a running number does not jitter. A new character is drawn on the same grid.
- Labels, notes, small values, and chips are Bahnschrift, condensed. Labels are capitals at 11 px. Nothing in a box is below 10.5 px.
- Names and prose are Segoe UI: titles 15 px, the rest 13 px.
- Both fonts ship with Windows. Do not load a web font.
- A minus is `−`, a missing value is `—`. Seconds show tenths only when the time box is orange or red.

## Ground

| Use | Colour |
|---|---|
| Window | `#0e0f12` |
| Behind a waveform | `#12141a` |
| Divider | `#2a2d34` |
| Text | `#e7e8ec` |
| Quiet text | `#8b909a` |

The waveform and a track's own colour are data and keep their colours. The teal belongs to boxes, not to the whole window.

## Waveform

The wave is three bands, split where the deck EQ splits them, so a colour is the band a knob turns down. The colours run warm to cold with the pitch: lows are red, mids amber, highs icy blue. Lows are at the back, mids in front of them, highs in front of both. A band shows where it is louder than the ones in front of it: a kick is a red spike, a breakdown loses its red, a hi-hat is a blue core.

| Band | Colour |
|---|---|
| Low, below 250 Hz | `#d13d33` |
| Mid | `#f5bd75` |
| High, above 2.5 kHz | `#9ee0ff` |
| Peak, behind the bands in the zoomed wave | `#47383d` |

- The wave and the strip of parts under it are data, and the only places where red and orange do not mean a state: a red wave is a track with lows, not a warning. The orange of a groove is quieter than that of a warning. Everywhere else, the state rule holds.
- The mids cover 75% of what is behind them and the highs 70%, so a band keeps showing where another lies over it.
- The overview draws no peak. A column there covers hundreds of slices, and its loudest sample would be a solid bar.
- Beside a track, before its start and after its end, the overview has the window's ground `#0e0f12`, not the ground behind a waveform. That shows where the track begins, also when it begins with silence.
- Two keys, `+` over `−`, zoom the right wave while the pointer is over it. They sit at the left edge, halfway up: over what has already played, and clear of the flags along the top and the bottom. The steps are 4, 5, 6, 8, 10, 12, and 16 beats, with 8 at first. Both decks have the same zoom, so a beat is as wide on both, and the screen remembers it. A key at the end of the range keeps the ground of the wave behind its dim sign. With a grid or a mark open the wave has its own zoom, so the keys are gone.
- While a deck waits to [start on the next cue](direction.md#start-on-next-cue), the zoomed wave of the master has a thick mint line along the bottom, 8% of its height, from the playhead to the cue that will start it. A cue outside the window takes the line to the right edge. It is the colour of that cue's mark, `#73f2b8`, at 30%, and it shortens as the cue comes near.
- The overview gives up 20 px at the top for the gain, at the right end: `Gain −1.1 dB  Auto −3.1  Trim +2.0`, plain 11 px text, the words quiet and the numbers in the normal text colour. It is not a box, because nobody has to act on it. A mix that is too loud is the limiter's box. `guess` follows the auto gain of a track that is not analysed, `Off` replaces it once auto gain is switched off and the deck has let go of it, and TRIM fully left reads `−∞`. An empty deck shows nothing there. The 20 px below the overview are for the parts, so the centre lines of both waves are level.
- The parts of the track are a strip of 7 px, 2 px under the overview, and they move with it. The empty line below it belongs to the strip for the pointer, so it is easy to hit. Each is a flat block with 1 px between two, and there is no text in it. The colours go from calm to loud: intro and outro `#414651`, break `#336b99`, build-up `#9e75db`, groove `#d48a42`, high energy `#d13d33`. The grey is that of a key that is on, and the red is that of the lows. The names of rekordbox use the same five: down and bridge as a break, verse and up as a groove, chorus as high energy.
- The name of a part appears the moment the pointer is on it, with that of rekordbox behind it when there is one. It is 13 px on the window's ground with a 1 px divider around it, over the foot of the wave, and it moves with the pointer without leaving the wave. The tooltip of Windows waits half a second, which is too long here.
- While both decks play at one tempo, the playheads of the two overviews are one line. A piece grows from each wave into the gap and they meet halfway, in 400 ms. When a deck stops or the tempos differ they part again in 200 ms. The rule is that of the green BPM box, half and double time included, so it is about the tempo and not about the beats. The line keeps the colour and the width of the playhead, and passes behind the gain of the lower deck. With `prefers-reduced-motion` it is there at once.
- The pointer over the overview is a hand where a click does something: on a cue's head, or anywhere on the track while the channel fader is down. With the fader up, and beside the track, it is the forbidden sign.
- A picture analysed before the bands is drawn in the old grey-blue until the analyser measures it again.

## Rules for the deck boxes

| Box | `good` | `warn` | `alarm` |
|---|---|---|---|
| BPM | Within 0.05 of the other deck, half and double time included | Off, within reach of the tempo fader | Out of reach of the fader at the range it is set to, ±8% at first |
| Key | Same key, one step on the wheel, or relative major or minor | Two steps, or one step and a change of mode | Anything further |
| Time left, except when [autoplay](#the-autoplay-bar) goes on by itself | — | Below 30 s | Below 10 s, blinking below 5 s while playing |
| Pitch | — | — | Further from the recorded speed than the fader reaches, blinking until the deck plays |

In the 200 px column, BPM and time left are the wide boxes, and key and pitch are the narrow ones beside them.

The key is shown as the catalogue stores it, a note name such as `C#m`. The rule also reads `12A`.

## Analysis in the list

- While the analyser works, the line under the list reads `Analysing 14 of 60 · Tell Me Why · about 6 min left`, in the quiet text of that line, with a Cancel button. While a deck plays it reads `Analysis waits while a deck plays · 46 left`, and only a track that was just loaded is still measured. It is not a bar: nobody has to watch it. A message about an edit goes before it for a few seconds.
- In the list, `·` waits, `◌` in the box ink is being measured, and an orange `!` could not be measured. The reason is on the `!` when the pointer is over it. A white `!` on red is a missing file.
- A track that is measured again shows `·` and `◌` like a new one.

## Playlists

- A playlist that a deck plays from has a filled triangle, 10 px, in the box ink, in the place of its list sign. The same mark stands in the menu and the dialog that add tracks. It is a fact and not a button, and it is there only while the deck runs. The pointer names the deck.
- The playlist being prepared stands at the right of the open list, with a splitter between them. It has the look of the open list without the search, and always the playlist's own order. While a drag can land in it, it has the 2 px blue outline of a deck that takes a track.
- In a narrow window the prepared playlist gives way first, and then the key and the tempo go under the search. No filter is hidden, because it could be on.

## The bar

- A bar is for work somebody waits for with a USB stick in their hand: an import and an export. It is 8 px high and square, the box ink on the box ground, so it is as quiet as a box in `idle`. It never turns green, orange, or red. A problem is told in words when the work is done.
- Under it, `Track 14 of 38` is at the left and `about 4 min left` at the right, and the title of the track is below in the quiet text. The time appears after three seconds. In the last minute it counts in tens of seconds.
- The bar follows the bytes, not the number of tracks, because one file can be twenty times another.

## The autoplay bar

What it does is in [direction.md](direction.md#autoplay). [design/autoplay-bar.html](../design/autoplay-bar.html) is the working example. The words are worked out in `ui/src/lib/autoplay.ts`, and `ui/src/lib/AutoplayBar.svelte` draws them.

- 60 px high, over the full width, between the settings strip and the library, on the ground of a box. The block at the left has the two teals swapped, `#c3f1f0` under `#143540` text, with `AUTOPLAY` at 21 px. That light block is what a DJ sees from the other side of the booth. Nothing else on the screen uses it.
- Paused, the block reads `PAUSED`. It does not blink, because nothing has to be done.
- The keys are keys: grey, with flat shapes on an 18 px grid for previous, play, pause, and next. The shape in the middle is what a press does.
- Wells in the bar are `#0b222a`: the deck number, the line of the playlist, and the next track. The line is 6 px high and not a control. It shows how much of the playlist is gone, and the time beside it is what the playlist still takes, with hours when there are any. The time left of the track is on its deck.
- The next track is `warn` with `Fader down` when it cannot be heard where it waits, and names the deck to open. `Deck 2 is yours` is a fact and stays `idle`. Without a next track the well is hatched and says why.
- Over, the bar is grey, says why, and has one key: Close.
- Below 1180 px the next track and the keys are narrower. Below 1060 px the artist goes.
- While autoplay has a next track, the time left on its deck stays `idle` to the end, because the end needs no hand. On the last track the usual warnings are back. The BPM and the key of the track that waits are not compared, because it is not mixed in.

## In the code

The colours are custom properties at the top of `ui/src/app.css`. The box is `ui/src/lib/StatusBox.svelte`, its numerals are `glyphs.ts`, and the rules above are `status.ts`. The bar is `ui/src/lib/Bar.svelte`. Use those. Do not write a hex value or a second box in a component. A state is worked out in a plain function with a test, and the component only draws it.

The deck strips have this style. The library list does not have its chips yet.

When the style changes, change this file and the example together.
