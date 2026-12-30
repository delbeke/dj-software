import { bpmStatus, clock, gainStatus, keyStatus, leadingDeck, pitchStatus, runTogether, timeStatus, wheelPlace } from "./status.ts";

function check(name: string, ok: boolean) {
  if (!ok) throw new Error(name);
}

const NAMES: Record<string, string> = {
  "Abm": "1A", "G#m": "1A", "B": "1B", "Ebm": "2A", "F#": "2B", "Bbm": "3A", "Db": "3B", "Fm": "4A", "Ab": "4B",
  "Cm": "5A", "Eb": "5B", "Gm": "6A", "Bb": "6B", "Dm": "7A", "F": "7B", "Am": "8A", "C": "8B", "Em": "9A",
  "G": "9B", "Bm": "10A", "D": "10B", "F#m": "11A", "A": "11B", "C#m": "12A", "E": "12B",
};
for (const [name, wheel] of Object.entries(NAMES)) {
  check(`${name} is ${wheel}`, JSON.stringify(wheelPlace(name)) === JSON.stringify(wheelPlace(wheel)));
}
check("not a key", wheelPlace("13A") === null && wheelPlace("H") === null && wheelPlace("") === null);

const key = (a: string | null, b: string | null) => keyStatus(a, b).state;
check("same key", key("Am", "Am") === "good");
check("relative major", key("Am", "C") === "good");
check("a fifth up", key("Am", "Em") === "good");
check("the wheel closes", key("E", "B") === "good");
check("two steps is near", key("Am", "Bm") === "warn");
check("a step and a mode is near", key("Am", "G") === "warn");
check("a semitone clashes", key("Am", "Bbm") === "alarm");
check("the two notations compare", key("8A", "Em") === "good");
check("nothing to compare with", key("Am", null) === "idle");
check("no key", key(null, "Am") === "none");
check("a key it cannot read stays quiet", key("Am/C", "Am") === "idle");

const bpm = (recorded: number | null, heard: number | null, other: number | null) => bpmStatus(recorded, heard, other);
check("same tempo", bpm(126, 128.02, 128).state === "good");
check("half time is a match", bpm(64, 64, 128).note === "Match ×2");
check("double time is a match", bpm(140, 140, 70).state === "good");
check("slower by two", bpm(126, 126, 128).state === "warn" && bpm(126, 126, 128).note === "−2.00");
check("the end of the fader still reaches", bpm(100, 100, 108).state === "warn");
check("past the fader does not", bpm(100, 100, 108.2).state === "alarm");
check("the fader does not move its own reach", bpm(100, 108, 109).state === "alarm");
check("a wider fader reaches further", bpmStatus(100, 100, 112, 0.16).state === "warn");
check("no grid", bpm(null, null, 128).state === "none");
check("alone", bpm(128, 128, null).state === "idle");

const time = (left: number | null, playing = true, looping = false) => timeStatus(left, playing, looping);
check("the next track follows by itself", timeStatus(4, true, false, true).state === "idle" && !timeStatus(4, true, false, true).blink);
check("no track, also with autoplay", timeStatus(null, false, false, true).state === "none");
check("plenty left", time(30).state === "idle");
check("short", time(29.9).state === "warn");
check("critical", time(9.9).state === "alarm" && !time(9.9).blink);
check("last seconds blink", time(4.9).blink);
check("a still deck does not blink", !time(4.9, false).blink);
check("a looping deck does not blink", !time(4.9, true, true).blink);
check("the end does not blink", !time(0).blink);
check("no length", time(null).state === "none");

const on = (playing: boolean, left: number) => ({ playing, left });
check("the playing deck leads", leadingDeck(on(false, 10), on(true, 300)) === 1);
check("both playing, the first to end leads", leadingDeck(on(true, 300), on(true, 40)) === 1);
check("neither playing, deck 1 leads", leadingDeck(on(false, 300), on(false, 40)) === 0);
check("the only loaded deck leads", leadingDeck(null, on(false, 40)) === 1);

check("minutes", clock(187.9) === "3:07");
check("tenths", clock(7.49, true) === "0:07.4");
check("tenths do not round up to a minute", clock(59.99, true) === "0:59.9");
check("past the end", clock(-1, true) === "0:00.0");
check("no time", clock(null) === "—");

const pitched = (tempo: number | null, playing: boolean, reach?: number) => {
  const is = pitchStatus(tempo, playing, reach);
  return `${is.state} ${is.label} ${is.blink}`;
};
check("no track has no pitch state", pitched(null, false) === "none Pitch % false");
check("at the end of the fader is in reach", pitched(1.08, false) === "idle Pitch % false" && pitched(0.92, true) === "idle Pitch % false");
check("too far blinks before the start", pitched(1.28, false) === "alarm Far % true");
check("too far is steady while it plays", pitched(0.78, true) === "alarm Far % false");
check("a wider fader reaches further", pitched(1.1, false, 0.16) === "idle Pitch % false");

const gained = (auto: number | null, trim: number | null, on = true, measured = true) => {
  const is = gainStatus({ auto, trim, measured }, on);
  return `${is.value} ${is.auto} ${is.trim} ${is.guess ? "Guess" : "dB"}`;
};
check("the gain is the sum of its parts", gained(-3.1, 2) === "−1.1 −3.1 +2.0 dB");
check("nothing added has no sign", gained(-0.02, 0) === "0.0 0.0 0.0 dB");
check("TRIM fully left is silence", gained(-3, null) === "−∞ −3.0 −∞ dB");
check("a track that is not analysed is a guess", gained(-3, 0, true, false) === "−3.0 −3.0 0.0 Guess");
check("switched off", gained(0, 1.5, false, false) === "+1.5 Off +1.5 dB");
check("a deck that plays keeps its gain", gained(-3, 0, false) === "−3.0 −3.0 0.0 dB");
check("no track has no gain", gainStatus(null, true).value === "—");

const deck = (bpm: number | null, playing = true) => ({ playing, bpm });
check("two decks at one tempo run together", runTogether([deck(128), deck(128.02)]));
check("not while one waits", !runTogether([deck(128), deck(128, false)]) && !runTogether([deck(128, false), deck(128)]));
check("not at two tempos", !runTogether([deck(128), deck(126)]));
check("half time is one tempo", runTogether([deck(140), deck(70)]) && runTogether([deck(70), deck(140)]));
check("not without a grid", !runTogether([deck(null), deck(128)]) && !runTogether([deck(128), deck(null)]));

console.log("status ok");
