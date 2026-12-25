// Where each overview sits on the time both decks share. One pixel is the same
// time on both, and the playheads stand still at one place while the tracks
// move under them. So the picture is the mix as it plays, or as it would be if
// the waiting deck started now.

import type { View } from "./waveform";

/** A track as it is heard: seconds at the tempo of its deck. */
export type Lane = { position: number; length: number };

/** Where the playheads stand. What is left of a track matters more than what
 * has been played, so only this part of the width shows the past. */
export const PLAYHEAD = 0.1;

export function laneOf(frame: number, duration: number, rate: number, tempo: number): Lane | null {
  if (!(duration > 0) || !(rate > 0) || !(tempo > 0)) return null;
  return { position: frame / rate / tempo, length: duration / rate / tempo };
}

/**
 * The part of the track that `index` shows, as fractions of it. The longer
 * track sets the scale: from its first beat, all of it fits after the playhead.
 */
export function sharedView(index: number, lanes: readonly (Lane | null)[]): View {
  const lane = lanes[index];
  if (!lane) return { origin: 0, span: 1 };
  const seconds = Math.max(...lanes.map((item) => item?.length ?? 0)) / (1 - PLAYHEAD);
  return { origin: (lane.position - PLAYHEAD * seconds) / lane.length, span: seconds / lane.length };
}

/** Both decks report here on every drawn frame and read their own part back. */
export class Timeline {
  private readonly lanes: (Lane | null)[] = [null, null];

  place(index: number, lane: Lane | null): View {
    this.lanes[index] = lane;
    return sharedView(index, this.lanes);
  }
}
