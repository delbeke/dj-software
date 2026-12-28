// Where each overview sits on the time both decks share. One pixel is the same
// time on both, and both playheads are at one place. So the picture is the mix
// as it plays, or as it would be if the waiting deck started now. The tracks
// stand still while everything fits, and the playheads move over them.

import type { View } from "./waveform";

/** A track as it is heard: seconds at the tempo of its deck. */
export type Lane = { position: number; length: number };

/** The part of the width that shows the past at least, once the played part
 * has to make room. What is left of a track matters more than what was played. */
export const PAST = 0.1;

export function laneOf(frame: number, duration: number, rate: number, tempo: number): Lane | null {
  if (!(duration > 0) || !(rate > 0) || !(tempo > 0)) return null;
  return { position: frame / rate / tempo, length: duration / rate / tempo };
}

/**
 * The time both overviews show, and where in it both playheads are, in seconds.
 * The longer track sets the scale, with `PAST` to spare. The playheads move
 * right as far as the played part needs, and stop where the rest of a track
 * would no longer fit.
 */
function sharedTime(lanes: readonly (Lane | null)[]): { seconds: number; playhead: number } | null {
  const loaded = lanes.filter((item) => item !== null);
  if (loaded.length === 0) return null;
  const seconds = Math.max(...loaded.map((item) => item.length)) / (1 - PAST);
  const played = Math.max(0, ...loaded.map((item) => item.position));
  const rest = Math.max(0, ...loaded.map((item) => item.length - item.position));
  return { seconds, playhead: Math.min(played, seconds - rest) };
}

/** The part of the track that `index` shows, as fractions of it. */
export function sharedView(index: number, lanes: readonly (Lane | null)[]): View {
  const lane = lanes[index];
  const time = sharedTime(lanes);
  if (!lane || !time) return { origin: 0, span: 1 };
  const { seconds, playhead } = time;
  return { origin: (lane.position - playhead) / lane.length, span: seconds / lane.length };
}

/** Both decks report here on every drawn frame and read their own part back. */
export class Timeline {
  private readonly lanes: (Lane | null)[] = [null, null];

  place(index: number, lane: Lane | null): View {
    this.lanes[index] = lane;
    return sharedView(index, this.lanes);
  }

  /** Where the playhead is on both overviews, 0 at the left edge and 1 at the right. */
  playhead(): number {
    const time = sharedTime(this.lanes);
    return time ? time.playhead / time.seconds : 0;
  }
}
