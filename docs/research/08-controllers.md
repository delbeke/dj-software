# Controllers

A controller mapping is a document that says "this note is play." Both projects keep that document *out* of the engine. The engine only knows named controls. The interesting design is everything around the edge: soft takeover, jog versus scratch, and scripts that are not a straight control write.

Clones: Mixxx `4abcd9b`, openDJ `ce6e6cc`.

## The problem

- Hardware arrives as MIDI notes, MIDI CCs, or HID reports. The engine wants doubles.
- A fader on the hardware and a fader in software disagree after a recall. Writing the hardware value immediately makes the channel jump.
- A jog wheel is not a position. While playing it is a nudge. While touched it is a turntable. The mapping cannot express that as one CC write.
- There are hundreds of controllers. The engine cannot grow a class per device.
- Scripts have to run somewhere that cannot stall the callback.

## Mixxx

### Named controls

A control is a `ConfigKey` of group plus item (`src/preferences/configobject.h`): `[Channel1], play`, `[Library], MoveVertical`.

`ControlObject` (`src/control/controlobject.h`) owns it. The value is a `double` in `ControlValueAtomic` (`src/control/controlvalue.h`), a lock-free atomic or a small seqlock. `get` and the numeric `set` are safe from the audio callback. `RateControl::getJogFactor` both reads `jog` and writes it back to 0 from `calculateSpeed`, on the engine thread.

Qt signals are the hazard. `setInner` emits `valueChanged`. The audio thread has no Qt event loop. A proxy `set` is documented thread-safe, but a signal connected to a GUI slot must not be a direct connection from the callback. The engine reads through `PollingControlProxy` so it does not subscribe.

A `set` can be vetoed. If something connected `valueChangeRequest`, the value changes only when the owner calls `setAndConfirm`. The hash of all controls is mutexed, so the callback holds pointers. It does not look controls up per buffer.

### Devices

`ControllerManager` (`src/controllers/controllermanager.cpp`) runs on its own thread. It owns enumerators and polls open devices on a timer.

| Path | Class | Mapping suffix |
|---|---|---|
| MIDI | `PortMidiController` | `.midi.xml` |
| HID | `HidController` | `.hid.xml` |
| USB bulk | `BulkController` | `.bulk.xml` |

The keyboard is not a `Controller`. `KeyboardEventFilter` maps a key sequence onto a `ConfigKey` and calls `setValueFromMidi`.

### The mapping file

Root element `MixxxMIDIPreset`. Loader: `LegacyControllerMappingFileHandler`. A binding is `<control>` with group, key, MIDI status, note number, and options. Outputs mirror that so LEDs follow engine state.

A typical binding, from the DDJ-400 mapping: note on, channel 1, group `[Channel1]`, key `play`. `MidiController::receivedShortMessage` looks the pair up and `processInputMapping` writes the control, with transforms (`Rot64`, `SelectKnob`, `SoftTakeover`, 14-bit pairs).

`<Script-Binding/>` means the key is a JavaScript function name, called as `fn(channel, control, value, status, group)` instead of a control write. Every mapping also loads `res/controllers/common-controller-scripts.js`.

Shipped set under `res/controllers`: **164** XML files (**144** MIDI, **18** HID, **2** bulk) and about **152** JavaScript files, including the shared libraries.

### Scripts

`ControllerScriptEngineLegacy` puts `ControllerScriptInterfaceLegacy` in the JS global as `engine`. The API is `getValue` / `setValue` / `getParameter` / `setParameter`, `makeConnection` (callback on change), `beginTimer` / `stopTimer`, and the scratch helpers `brake`, `spinback`, `softStart`.

Soft takeover (`src/controllers/softtakeover.h`): `engine.softTakeover(group, name, true)` arms it for a `ControlPotmeter`. `setValue` drops the write while the physical knob is far from the engine. The default threshold is 3/128. A move inside 50 ms is accepted anyway, so a fast sweep still works. The same check exists as `<SoftTakeover/>` in the XML path.

`res/controllers/midi-components-0.0.js` is the library mappings actually share. `Component` maps a message to `inSetParameter`. `JogWheelBasic` is the scratch helper. `lodash.mixxx.js` and `common-hid-packet-parser.js` sit next to it.

### Jog is not scratch

`RateControl::calculateSpeed` (`src/engine/controls/ratecontrol.cpp`) layers inputs. Later ones override earlier ones: search, then vinyl, then scratch, then sync.

- **`jog`** is an accumulator. Each buffer, the engine reads it, filters it, scales it, and clears it. While playing it is added to the rate (a nudge that springs back). While paused it is multiplied (about 18×) and scrubs. This one really is "a control write, plus the engine integrates it."
- **`wheel`** is the older additive control, with no spring.
- **`scratch2`** is platter scratch. `engine.scratchEnable(deck, intervalsPerRev, rpm, alpha, beta)` starts a 1 ms timer. `scratchTick` only accumulates encoder counts. `scratchProcess` runs an alpha-beta filter and writes a playback **rate** to `scratch2`, not a position. While that enable flag is set and the deck is playing, the rate replaces playback speed. `scratchDisable` ramps back. `scratch2_indicates_scratching` is what turns key lock off. `JogWheelBasic` calls `scratchEnable` / `scratchTick`.
- **`scratch_position`** is absolute position, used by waveform drags and by mappings that know where the platter is. `PositionScratchController` (`src/engine/positionscratchcontroller.h`) turns the position delta into a rate and overrides every other rate, including `scratch2`. A fast release above a throw threshold keeps the inertia.

`brake`, `spinback`, and `softStart` reuse that scratch timer, then stop or restart the deck.

The split is the lesson. The mapping sends either "I was nudged" or "the platter is touched and here are encoder counts." The engine decides the rate. A mapping that wrote playback rate directly could not share the crossfade with key lock, sync, and slip.

## openDJ

### Same names, a new host

`crates/control` is the Mixxx registry: `ConfigKey`, lock-free atomics. Deck loop buttons are `beatloop_4_toggle`, `beatloop_size`, `loop_in`, `reloop_toggle` (`crates/engine/src/controls.rs`), not a private verb set. The engine, the UI, skins, and mappings all read the same table.

`crates/controllers` runs Mixxx `.midi.xml` and `.hid.xml` **plus their JavaScript, unchanged**. Parsing matches Mixxx (`crates/mapping/src/mixxx.rs`, which can also import XML into openDJ's version-2 mapping). Scripts run in QuickJS (`controllers/src/script.rs`) against a reimplemented `engine` / `midi` object (`host.rs`: get, set, timers, scratch, soft takeover). The prelude is `controllers/src/prelude.js`. Mapping files are loaded from `res/controllers`, or from `OPENDJ_CONTROLLERS`.

What was rewritten is the host: the control store, MIDI and HID I/O, and timers. The mapping scripts were not ported one by one. That is why the README can claim a couple of hundred controllers on day one. It is also a GPL coupling: those XML and JS files are Mixxx's, and the host exists to run them.

### MIDI, HID, and the devices that are not "just MIDI"

MIDI bindings are notes and CCs, or a script function, or one line of openDJscript (`controllers/src/format.rs`). openDJscript (`crates/script`) is a thin verb layer: `loop 4` becomes `beatloop_4_toggle` (`script/src/controls.rs`). A mapping row can use any of the three.

HID (`hid.rs`) is whole input reports, `incomingData` / `sendOutputReport`, matched by USB vendor and product the way Mixxx `matchProductInfo` does. Native Instruments' Traktor Kontrol is the HID case, not a special mixer protocol. `ni_agent.rs` registers with NI's macOS agent so a Komplete Kontrol M32 (vendor `0x17cc`, product `0x1860`) uses HID endless encoders instead of falling into a MIDI template mode. Pioneer decks show up as shipped MIDI mappings (`Pioneer-DDJ-*.midi.xml` and the rest), not as a private protocol in the engine.

### The editor

`controllers/src/edit.rs` edits a user override ("My …") on top of a Mixxx mapping: which function, when, button versus encoder, pickup. The UI is the Controller Editor plus a map mode (`app/src/map_mode.rs`). `learn.rs` and `quick.rs` are learn mode and a wizard for controllers that have no mapping yet. OSC (`crates/osc`) exposes the same controls to anything that is not MIDI.

## Comparison

| | Mixxx | openDJ |
|---|---|---|
| Control store | `ControlObject`, atomic double, Qt signals for the GUI | Same `[Group],key`, atomics, no Qt |
| Script host | Qt's JavaScript engine, `engine.*` | QuickJS, the same `engine.*` |
| Mappings | 164 XML files in-tree, the canonical set | Runs those files; adds an override layer and a shorter script dialect |
| HID | First-class, 18 mappings | Same XML shape; extra macOS help for NI |
| Jog / scratch | Engine-side: `jog` integrates, `scratch2` replaces rate | Same control names, so Mixxx scripts call the same scratch API |
| Soft takeover | XML option and `engine.softTakeover` | Reimplemented in the host |

## What we should take

- One control table, addressed by group and name, lock-free for the callback. UI, tests, MIDI, and a future remote all write that table. Do not give hardware a back door into the deck.
- Keep mappings as data plus a small script, not as engine code. A new controller should not require a recompile.
- Split nudge, touch-scratch, and absolute-position scratch in the engine. Mappings only report the gesture. This is the part that is easy to get wrong and expensive to redo after key lock and sync exist.
- Soft takeover is not optional once presets and MIDI recall exist. Include the "fast sweep still works" exception.
- LEDs are outputs of the same table. If play is a control, the play light is a listener. Do not run a second status path.
- Running Mixxx's mapping files is a product shortcut and a licence choice. If we want that compatibility we either stay GPL or reimplement the *format* and ship our own mappings. We should not vendor their `res/controllers` tree. Designing our control names to be *similar* (`[Channel1],play`, `loop_in`, `beatloop_4_toggle`) is free, and it leaves the door open.
