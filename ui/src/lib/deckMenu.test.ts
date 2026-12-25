import type { Control, CueMark, DeckLive } from "./api.ts";
import { deckItems, type MenuDeck } from "./deckMenu.ts";

function check(name: string, ok: boolean) {
  if (!ok) throw new Error(name);
}

const live: DeckLive = {
  trackId: 7, position: 0, speed: 0, playing: false, sampleRate: 1_000, duration: 300_000,
  loopStart: null, loopEnd: null, slipPosition: null, firingCue: null, faderDown: false,
};
const cues: CueMark[] = [
  { kind: "main", slot: null, frame: 2_000 },
  { kind: "memory", slot: 0, frame: 90_000 },
  { kind: "hot", slot: 2, frame: 60_000 },
];
let sent: Control[] = [];
const menu = (state: Partial<DeckLive> = {}, more: Partial<MenuDeck> = {}) =>
  deckItems({ index: 1, live: { ...live, ...state }, cues, hasGrid: true, at: 5_000, ...more }, (message) => sent.push(message));
const pick = (items: ReturnType<typeof menu>, label: string) => {
  const item = items.find((entry) => !entry.separator && entry.label === label);
  if (!item || item.separator) throw new Error(`no ${label}`);
  return item;
};
const says = (message: Control) => {
  const last = JSON.stringify(sent);
  sent = [];
  return last === JSON.stringify([message]);
};

check("an empty deck has no menu", menu({ trackId: null }).length === 0);
pick(menu(), "Play").action?.();
check("a paused deck plays", says({ do: "play", deck: 1, trackId: 7, on: true }));
pick(menu({ playing: true }), "Pause").action?.();
check("a playing deck pauses", says({ do: "play", deck: 1, trackId: 7, on: false }));

pick(menu(), "Move the playhead here").action?.();
check("the playhead moves to the pointer", says({ do: "seek", deck: 1, trackId: 7, frame: 5_000, chosen: true }));
check("not while the room hears it", pick(menu({ playing: true }), "Move the playhead here").disabled === true);
check("with the fader down it does", !pick(menu({ playing: true, faderDown: true }), "Move the playhead here").disabled);
check("and only over a wave", !menu({}, { at: null }).some((item) => !item.separator && item.label === "Move the playhead here"));

const jumps = pick(menu(), "Jump to").items ?? [];
check("cues are in the order of the track", jumps.map((item) => !item.separator && item.label).join() === "Hot cue 3,Memory cue 1");
if (!jumps[0].separator) jumps[0].action?.();
check("a cue is called by its slot", says({ do: "jumpCue", deck: 1, trackId: 7, mark: { kind: "hot", slot: 2 } }));
check("no cues, nothing to jump to", pick(menu({}, { cues: [] }), "Jump to").disabled === true);
check("no main cue, no way back", pick(menu({}, { cues: [] }), "Back to the main cue").disabled === true);

check("a loop needs a grid", pick(menu({}, { hasGrid: false }), "Loop").disabled === true);
check("nothing to leave", pick(menu(), "Leave the loop").disabled === true);
pick(menu({ loopStart: 1, loopEnd: 2 }), "Leave the loop").action?.();
check("a loop is left", says({ do: "beatLoop", deck: 1, trackId: 7, beats: null }));
