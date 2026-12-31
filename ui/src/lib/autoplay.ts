// What the autoplay bar says, worked out from the feed. AutoplayBar.svelte
// draws it. What autoplay does is in docs/direction.md, and the host does it.

import type { AutoplayLive } from "./api";
import { clock } from "./pane/model.ts";
import type { State } from "./status";

/** Autoplay goes on after the track on this deck, so nobody has to act on its end. */
export function follows(auto: AutoplayLive | null, deck: number): boolean {
  return auto != null && auto.over == null && auto.deck === deck && auto.next != null;
}

/** The other deck is autoplay's own, to put the next track on. */
export function waitsForAutoplay(auto: AutoplayLive | null, deck: number): boolean {
  return auto != null && auto.over == null && !auto.theirs && auto.deck !== deck;
}

/** Autoplay may start or change playlists: whatever plays is its own. */
export function leaves(auto: AutoplayLive | null, playing: boolean[]): boolean {
  return playing.every((plays, deck) => !plays || (auto != null && auto.over == null && (auto.deck === deck || !auto.theirs)));
}

/** `Warm-up · 4 of 8` */
export function placeText(auto: AutoplayLive): string {
  if (auto.over) return `${auto.name} · Ended`;
  return auto.index == null ? auto.name : `${auto.name} · ${auto.index + 1} of ${auto.total}`;
}

export function overText(over: NonNullable<AutoplayLive["over"]>): string {
  switch (over.why) {
    case "finished":
      return "The playlist is over";
    case "stopped":
      return "Stopped after the last track";
    case "nothing":
      return "None of the tracks that are left can be played";
    case "taken":
      return `Deck ${over.deck + 1} took over`;
  }
}

export type NextBox = { state: State; label: string; note: string; text: string; tip: string };

export function nextBox(auto: AutoplayLive): NextBox {
  const { next } = auto;
  if (!next) {
    const text = auto.stopping ? "Stops after this track" : "This is the last track";
    return { state: "none", label: "Next", note: "", text, tip: text };
  }
  const other = 2 - auto.deck;
  if (next.faderDown) {
    // The other deck, because that fader is the one to open.
    const tip = `Open the fader of deck ${other}, or the next track plays on deck ${auto.deck + 1}`;
    return { state: "warn", label: `Next on deck ${other}`, note: "Fader down", text: next.title, tip };
  }
  const tip = next.artist ? `${next.title} · ${next.artist}` : next.title;
  return { state: "idle", label: `Next on deck ${next.deck + 1}`, note: auto.theirs ? `Deck ${other} is yours` : "", text: next.title, tip };
}

/** How long the playlist still takes, and how much of it is gone, 0 to 1. The deck knows the length of its track best. */
export function progress(auto: AutoplayLive, live: { trackId: number | null; position: number; duration: number; sampleRate: number }): { left: number | null; gone: number } {
  const known = live.trackId === auto.trackId && live.duration > 0 && live.sampleRate > 0;
  const length = known ? live.duration / live.sampleRate : auto.length;
  const into = known ? Math.min(length, Math.max(0, live.position / live.sampleRate)) : 0;
  const whole = auto.before + length + auto.after;
  if (!(whole > 0)) return { left: null, gone: 0 };
  return { left: length - into + auto.after, gone: (auto.before + into) / whole };
}

/** `47:05`, or `3:12:40` with hours. Rounds down, like the time left on a deck. */
export function leftText(left: number | null): string {
  return left == null ? "—" : clock(Math.floor(left + 1e-6));
}

/** Paused by hand. Between two tracks a deck stands still too, at its end. */
export function isPaused(live: { playing: boolean; position: number; duration: number }): boolean {
  return !live.playing && !(live.duration > 0 && live.position >= live.duration);
}
