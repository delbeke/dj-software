// The arithmetic of the settings strip. What each key does is in
// strip.svelte.ts, and the concept is in docs/direction.md.

import type { CueMark } from "./api";

/** One tempo and the source frame of beat 1 of bar 1. */
export type Grid = { bpm: number; origin: number };
export type MarkId = Pick<CueMark, "kind" | "slot">;

/** The quantize steps in beats. 0 is off and 4 is a bar. */
export const DIVISIONS = [0, 1 / 16, 1 / 8, 1 / 4, 1 / 2, 1, 2, 4];
/** Half the travel of the tempo faders. */
export const RANGES = [0.06, 0.08, 0.1, 0.16, 0.5];
/** How many bars a tempo move takes. 0 is at once. */
export const GLIDE_BARS = [0, 1, 4, 16];
export const MIN_BPM = 20;
export const MAX_BPM = 400;
export const SHORTEST_LOOP = 1 / 32;
export const LONGEST_LOOP = 64;

/** How near the fader has to be for soft takeover, as a part of its whole
 * travel. The same window as crates/controllers/src/takeover.rs. */
const CATCH = 3 / 128;

/** `+1.25`, `−0.50`, and no sign on what rounds to nothing. */
export function signed(value: number, places: number): string {
  const size = Math.abs(value).toFixed(places);
  return `${Number(size) === 0 ? "" : value < 0 ? "−" : "+"}${size}`;
}

/** A width in beats: `4`, `1/8`, or `3.98` when it is no musical length. */
export function beatsName(beats: number): string {
  for (let width = LONGEST_LOOP; width >= SHORTEST_LOOP; width /= 2) {
    if (Math.abs(beats / width - 1) < 0.001) return width >= 1 ? String(width) : `1/${1 / width}`;
  }
  if (Math.abs(beats - 0.75) < 0.001) return "3/4";
  return beats.toFixed(2).replace(/\.?0+$/, "");
}

/** `0:00.412`. Rounds to the nearest, unlike a running clock. */
export function moment(seconds: number, places: number): string {
  const unit = 10 ** places;
  const whole = Math.round(Math.max(0, seconds) * unit);
  const rest = ((whole % (60 * unit)) / unit).toFixed(places).padStart(places + 3, "0");
  return `${Math.floor(whole / (60 * unit))}:${rest}`;
}

export function beatFrames(grid: Grid, rate: number): number {
  return (rate * 60) / grid.bpm;
}

/** The beat nearest to `frame` as `bar.beat`, and how far past it the frame is. */
export function place(grid: Grid, rate: number, frame: number): { name: string; off: number } {
  const beat = beatFrames(grid, rate);
  const count = Math.round((frame - grid.origin) / beat);
  const bar = Math.floor(count / 4) + 1;
  const inBar = (((count % 4) + 4) % 4) + 1;
  return { name: `${bar < 0 ? "−" : ""}${Math.abs(bar)}.${inBar}`, off: frame - grid.origin - count * beat };
}

/** Bar 1 starts inside the track, so a grid moved past the start counts from the next bar. */
export function settled(grid: Grid, rate: number): Grid {
  if (grid.origin >= 0) return grid;
  const bar = beatFrames(grid, rate) * 4;
  return { ...grid, origin: grid.origin + Math.ceil(-grid.origin / bar) * bar };
}

/** The mark moved by `frames`, whole, and kept inside the track. */
export function moved(mark: CueMark, frames: number, length: number): CueMark {
  const tail = mark.endFrame != null ? mark.endFrame - mark.frame : 0;
  const frame = Math.max(0, Math.min(mark.frame + frames, Math.max(0, length - tail)));
  return mark.endFrame != null ? { ...mark, frame, endFrame: frame + tail } : { ...mark, frame };
}

export function sameMark(a: MarkId, b: MarkId): boolean {
  return a.kind === b.kind && (a.slot ?? 0) === (b.slot ?? 0);
}

/** How far the deck is above the fader, in percent of the recorded speed. */
export function faderGap(tempo: number, fader: number, range: number): number {
  return (tempo - 1 - fader * range) * 100;
}

/** From here the limiter takes punch out of the kick, so it is worth a word. */
export const LIMIT_DB = 3;

/** Orange for at least this long, so one loud beat can be read. */
const LIMIT_HOLD_MS = 1_000;
const LIMIT_CALM_MS = 5_000;
/** As long as the fade of `.limiter` in app.css. */
const LIMIT_FADE_MS = 200;

export type LimiterBox = "warn" | "good" | "leaving" | null;

/** The limiter's box, `quiet` ms after it last took LIMIT_DB off: orange, then
 * green for five seconds, then a fade. */
export function limiterBox(quiet: number): LimiterBox {
  if (quiet < LIMIT_HOLD_MS) return "warn";
  if (quiet < LIMIT_HOLD_MS + LIMIT_CALM_MS) return "good";
  return quiet < LIMIT_HOLD_MS + LIMIT_CALM_MS + LIMIT_FADE_MS ? "leaving" : null;
}

/** The sound needs this share of its time. Little is left for a busy moment. */
export const LOAD_HIGH = 0.7;
const LOAD_HOLD_MS = 2_000;
const LATE_HOLD_MS = 10_000;

export type SoundBox = "alarm" | "warn" | null;

/** The sound's box: red for ten seconds after a buffer came too late, orange
 * while the load is high and two seconds more, and nothing while all is well.
 * Both are the ms since it last happened. */
export function soundBox(late: number, high: number): SoundBox {
  if (late < LATE_HOLD_MS) return "alarm";
  return high < LOAD_HOLD_MS ? "warn" : null;
}

/** The fader is too far from the deck's tempo for soft takeover to catch. */
export function outOfLine(tempo: number, fader: number, range: number): boolean {
  return range > 0 && Math.abs(fader - (tempo - 1) / range) / 2 > CATCH;
}

/** The next fader range up or down, or null at the end of the list. */
export function nextRange(range: number, direction: 1 | -1): number | null {
  const near = 1e-6;
  const further = RANGES.filter((other) => (other - range) * direction > near);
  return (direction > 0 ? further[0] : further.at(-1)) ?? null;
}

/** The BPM of the recording, from the times of the taps and the speed it was heard at. */
export function tappedBpm(taps: number[], tempo: number): number {
  return (60_000 * (taps.length - 1)) / (taps[taps.length - 1] - taps[0]) / tempo;
}

/** A BPM as someone types it, with a point or a comma. */
export function typedBpm(text: string): number | null {
  const value = Number(text.trim().replace(",", "."));
  return text.trim() !== "" && value >= MIN_BPM && value <= MAX_BPM ? value : null;
}
