// What a deck fact means next to the other deck. The box only draws it.
// The rules and the colours are in docs/style.md.

export type State = "idle" | "good" | "warn" | "alarm" | "none";
export type Status = { state: State; note: string };

/** Closer than this is the same tempo. */
const SAME_BPM = 0.05;

const WARN_S = 30;
const ALARM_S = 10;
const BLINK_S = 5;

export type Running = { playing: boolean; left: number };

/**
 * The deck the other one is mixed into: the one that plays, or with both
 * playing the one that ends first. Deck 1 when neither plays.
 */
export function leadingDeck(first: Running | null, second: Running | null): 0 | 1 {
  if (!first || !second) return second ? 1 : 0;
  if (first.playing !== second.playing) return first.playing ? 0 : 1;
  return first.playing && second.left < first.left ? 1 : 0;
}

/** `recorded` is the track's own BPM, `heard` and `other` include the faders. `reach` is half the travel of the tempo fader. */
export function bpmStatus(recorded: number | null, heard: number | null, other: number | null, reach = 0.08): Status {
  if (!recorded || !heard) return { state: "none", note: "" };
  if (!other) return { state: "idle", note: "" };
  let target = other;
  while (target / heard > Math.SQRT2) target /= 2;
  while (target / heard < Math.SQRT1_2) target *= 2;
  const gap = heard - target;
  if (Math.abs(gap) < SAME_BPM) return { state: "good", note: target === other ? "Match" : "Match ×2" };
  if (Math.abs(target / recorded - 1) > reach + 1e-9) return { state: "alarm", note: "No reach" };
  return { state: "warn", note: `${gap < 0 ? "−" : "+"}${Math.abs(gap).toFixed(2)}` };
}

/**
 * Both decks play at one tempo, so the playheads of the overviews are drawn as
 * one line. The same rule as the green BPM box. `bpm` is the heard one, and a
 * track without a grid has none.
 */
export function runTogether(decks: readonly { playing: boolean; bpm: number | null }[]): boolean {
  const [first, second] = decks;
  return first.playing && second.playing && bpmStatus(first.bpm, first.bpm, second.bpm).state === "good";
}

const NOTES: Record<string, number> = { C: 0, D: 2, E: 4, F: 5, G: 7, A: 9, B: 11 };

/** The place on the Camelot wheel, from `8A` or from a note name such as `F#m`. */
export function wheelPlace(key: string | null): { hour: number; minor: boolean } | null {
  const text = key?.trim() ?? "";
  const wheel = /^(\d{1,2})([AB])$/i.exec(text);
  if (wheel) {
    const hour = Number(wheel[1]);
    return hour >= 1 && hour <= 12 ? { hour: hour % 12, minor: wheel[2].toUpperCase() === "A" } : null;
  }
  const name = /^([A-G])([#♯b♭]?)(m?)$/.exec(text);
  if (!name) return null;
  const shift = name[2] === "" ? 0 : name[2] === "#" || name[2] === "♯" ? 1 : -1;
  const minor = name[3] === "m";
  // A minor key sits with its relative major, three semitones up. C is 8B,
  // and a fifth up is one step round the wheel.
  const major = NOTES[name[1]] + shift + (minor ? 3 : 0) + 12;
  return { hour: (major * 7 + 8) % 12, minor };
}

export function keyStatus(key: string | null, other: string | null): Status {
  if (!key?.trim()) return { state: "none", note: "" };
  const own = wheelPlace(key);
  const against = wheelPlace(other);
  if (!own || !against) return { state: "idle", note: "" };
  const apart = Math.abs(own.hour - against.hour);
  const steps = Math.min(apart, 12 - apart);
  const sameMode = own.minor === against.minor;
  if (steps === 0 || (steps === 1 && sameMode)) return { state: "good", note: "Match" };
  if (steps === 1 || (steps === 2 && sameMode)) return { state: "warn", note: "Near" };
  return { state: "alarm", note: "Clash" };
}

/**
 * A track stretched further than the fader reaches. It blinks while another
 * can still be chosen, and stays red once the deck plays.
 */
export function pitchStatus(tempo: number | null, playing: boolean, reach = 0.08): { state: State; label: string; blink: boolean } {
  if (tempo == null) return { state: "none", label: "Pitch %", blink: false };
  if (Math.abs(tempo - 1) <= reach + 1e-6) return { state: "idle", label: "Pitch %", blink: false };
  return { state: "alarm", label: "Far %", blink: !playing };
}

/**
 * `looping` holds the blink: a deck in a loop is not running out. `followed`
 * is autoplay with a next track, where nobody has to act on the end.
 */
export function timeStatus(left: number | null, playing: boolean, looping: boolean, followed = false): { state: State; blink: boolean } {
  if (left == null || !Number.isFinite(left)) return { state: "none", blink: false };
  if (followed) return { state: "idle", blink: false };
  const state = left < ALARM_S ? "alarm" : left < WARN_S ? "warn" : "idle";
  return { state, blink: playing && !looping && left > 0 && left < BLINK_S };
}

/** A gain in dB with its sign, `−3.1`. Null is silence. */
export function decibels(db: number | null): string {
  if (db == null) return "−∞";
  const text = Math.abs(db).toFixed(1);
  return text === "0.0" ? text : `${db < 0 ? "−" : "+"}${text}`;
}

export type GainFacts = { value: string; auto: string; trim: string; guess: boolean };

/** `on` is the auto gain switch. A deck that plays keeps its gain after it is
 * switched off, so the number stays until that gain is gone. */
export function gainStatus(gain: { auto: number | null; trim: number | null; measured: boolean } | null, on: boolean): GainFacts {
  if (!gain) return { value: "—", auto: "—", trim: "—", guess: false };
  const off = !on && gain.auto === 0;
  return {
    value: decibels(gain.auto == null || gain.trim == null ? null : gain.auto + gain.trim),
    auto: off ? "Off" : decibels(gain.auto),
    trim: decibels(gain.trim),
    guess: !gain.measured && !off,
  };
}

/** `3:07`, or `0:07.4` with tenths. Rounds down, so it never shows time that is gone. */
export function clock(seconds: number | null, tenths = false): string {
  if (seconds == null || !Number.isFinite(seconds)) return "—";
  const parts = Math.floor(Math.max(0, seconds) * 10 + 1e-6);
  const minutes = Math.floor(parts / 600);
  const rest = parts % 600;
  const whole = String(Math.floor(rest / 10)).padStart(2, "0");
  return tenths ? `${minutes}:${whole}.${rest % 10}` : `${minutes}:${whole}`;
}
