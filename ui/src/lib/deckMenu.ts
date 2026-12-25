// The right-click menu of a deck: enough to work it without a controller.

import type { Control, CueMark, DeckLive } from "./api";
import type { MenuItem } from "./pane/ContextMenu.svelte";
import { clock } from "./status.ts";

const LOOPS = [1, 2, 4, 8, 16, 32];

export type MenuDeck = {
  index: number;
  live: DeckLive;
  cues: CueMark[];
  hasGrid: boolean;
  /** The frame under the pointer, null when it is not over a wave. */
  at: number | null;
};

/** Empty for a deck without a track. */
export function deckItems({ index: deck, live, cues, hasGrid, at }: MenuDeck, send: (message: Control) => void): MenuItem[] {
  const trackId = live.trackId;
  if (trackId == null) return [];
  const time = (frame: number) => clock(live.sampleRate > 0 ? frame / live.sampleRate : null);
  const looping = live.loopStart != null && live.loopEnd != null;
  const main = cues.find((cue) => cue.kind === "main");
  const jumps = cues
    .filter((cue) => cue.kind !== "main")
    .sort((a, b) => a.frame - b.frame)
    .map((cue): MenuItem => {
      const slot = cue.slot ?? 0;
      const kind = cue.kind === "hot" ? "hot" : "memory";
      const name = kind === "memory" ? "Memory cue" : cue.endFrame != null ? "Hot loop" : "Hot cue";
      return {
        label: `${name} ${slot + 1}`,
        hint: time(cue.frame),
        action: () => send({ do: "jumpCue", deck, trackId, mark: { kind, slot } }),
      };
    });
  const items: MenuItem[] = [
    { label: live.playing ? "Pause" : "Play", action: () => send({ do: "play", deck, trackId, on: !live.playing }) },
    {
      label: live.playing ? "Stop at the main cue" : "Back to the main cue",
      hint: main ? time(main.frame) : undefined,
      disabled: !main,
      action: () => send({ do: "returnToCue", deck, trackId }),
    },
  ];
  if (at != null) {
    items.push({
      label: "Move the playhead here",
      hint: time(at),
      // The host has the same rule: the room never hears a cut.
      disabled: live.playing && !live.faderDown,
      action: () => send({ do: "seek", deck, trackId, frame: at, chosen: true }),
    });
  }
  items.push(
    { separator: true },
    { label: "Jump to", disabled: jumps.length === 0, items: jumps },
    {
      label: "Loop",
      disabled: !hasGrid,
      items: LOOPS.map((beats) => ({
        label: beats === 1 ? "1 beat" : `${beats} beats`,
        action: () => send({ do: "beatLoop", deck, trackId, beats }),
      })),
    },
    { label: "Leave the loop", disabled: !looping, action: () => send({ do: "beatLoop", deck, trackId, beats: null }) },
  );
  return items;
}
