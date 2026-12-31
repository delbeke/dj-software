// The beats of a track whose tempo changes. The host cuts the track into
// stretches that each keep one tempo. The same arithmetic as `TempoMap` in
// crates/protocol/src/grid.rs.

import type { Grid } from "./strip.ts";

/** `start` is the source frame of beat number `beat`, and `period` the source
 * frames in one beat. A number that divides by 4 is the first beat of a bar. */
export type Stretch = { start: number; beat: number; period: number };

/** A run of beats as the shader draws it, in parts of the visible window:
 * where it begins, where its beat 0 would be, and the width of a beat. */
export type Run = { from: number; origin: number; every: number };

/** The most runs the shader takes. */
export const MAX_RUNS = 32;

/** A grid with one tempo as the one stretch it is. */
export function stretchOf(grid: Grid, rate: number): Stretch {
  return { start: grid.origin, beat: 0, period: (rate * 60) / grid.bpm };
}

/** The last stretch that begins at or before `value`, or the first one. */
function find(tempos: Stretch[], value: number, by: "start" | "beat"): number {
  let low = 0;
  let high = tempos.length;
  while (low < high) {
    const middle = (low + high) >> 1;
    if (tempos[middle][by] <= value) low = middle + 1;
    else high = middle;
  }
  return Math.max(0, low - 1);
}

/** The grid at `frame`, as if the track had no other tempo. */
export function lineAt(tempos: Stretch[], rate: number, frame: number): Grid {
  const { start, beat, period } = tempos[find(tempos, frame, "start")];
  return { bpm: (rate * 60) / period, origin: start - beat * period };
}

export function beatAt(tempos: Stretch[], frame: number): number {
  const index = find(tempos, frame, "start");
  const { start, beat, period } = tempos[index];
  const at = beat + (frame - start) / period;
  return index + 1 < tempos.length ? Math.min(at, tempos[index + 1].beat - 1e-6) : at;
}

export function frameOf(tempos: Stretch[], number: number): number {
  const index = find(tempos, number, "beat");
  const { start, beat, period } = tempos[index];
  const at = start + (number - beat) * period;
  return index + 1 < tempos.length ? Math.min(at, tempos[index + 1].start) : at;
}

/** What the shader needs for the window from `origin`, `span` wide, both parts
 * of the whole track. With more stretches in it than the shader takes, some are
 * drawn as one. That is only in the overview, where it moves no line by a pixel. */
export function visibleRuns(tempos: Stretch[], duration: number, origin: number, span: number): Run[] {
  if (!tempos.length || !(duration > 0) || !(span > 0)) return [];
  const first = find(tempos, origin * duration, "start");
  const last = find(tempos, (origin + span) * duration, "start");
  const step = Math.ceil((last - first + 1) / MAX_RUNS);
  const runs: Run[] = [];
  for (let index = first; index <= last; index += step) {
    const { start, beat } = tempos[index];
    const next = tempos[index + step];
    const period = step > 1 && next ? (next.start - start) / (next.beat - beat) : tempos[index].period;
    const intoView = (frame: number) => (frame / duration - origin) / span;
    runs.push({
      from: index === first ? -1 : intoView(start),
      origin: intoView(start - beat * period),
      every: period / duration / span,
    });
  }
  return runs;
}
