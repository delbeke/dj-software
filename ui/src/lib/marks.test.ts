import type { CueMark } from "./api.ts";
import { headAt, layered, layoutTags, tagAt } from "./marks.ts";

function check(name: string, ok: boolean) {
  if (!ok) throw new Error(name);
}

const width = (label: string) => label.length * 6;
const cues: CueMark[] = [
  { kind: "main", slot: null, frame: 100 },
  { kind: "memory", slot: 11, frame: 500 },
  { kind: "hot", slot: 0, frame: 100 },
  { kind: "hot", slot: 7, frame: 990 },
  { kind: "memory", slot: 0, frame: 2_000 },
];

const order = layered(cues).map((cue) => cue.kind);
check("memory is drawn first and main last", order.join() === "memory,memory,hot,hot,main");

const tags = layoutTags(cues, 1_000, 0, 1, 500, width);
check("a cue past the end of the view is left out", tags.length === 4);
const pad = tags.find((tag) => tag.kind === "hot" && tag.label === "1");
check("pads count from 1", pad !== undefined && Math.abs(pad.x - 50) < 1e-9);
const memory = tags.find((tag) => tag.kind === "memory");
check("memory cues show their number", memory?.label === "12" && memory.width === 18);
const last = tags.find((tag) => tag.label === "8");
check("a flag at the right edge hangs left", last?.flip === true);
check("a flag with room hangs right", pad?.flip === false);
const main = tags.find((tag) => tag.kind === "main");
check("the main cue has no number and no flag", main?.label === "" && main.width === 0);

const zoomed = layoutTags(cues, 1_000, 0.4, 0.2, 400, width);
check("a zoomed view keeps only what it shows", zoomed.length === 1 && zoomed[0].label === "12");
check("a zoomed cue sits at its place in the window", Math.abs(zoomed[0].x - 200) < 1e-9);

check("a click on a line or a flag finds the mark", tagAt(tags, 46)?.label === "1" || tagAt(tags, 46)?.kind === "main");
check("a click on a flag that hangs left", tagAt(tags, 486)?.label === "8");
check("a click on the wave finds nothing", tagAt(tags, 200) === null);
check("a head at the top edge is a pad", headAt(tags, 55, 4, 100)?.label === "1");
check("the line under a head is free", headAt(tags, 50, 50, 100) === null);
check("a pad has no head at the bottom", headAt(tags, 55, 96, 100)?.kind !== "hot");
check("a memory cue has its head at the bottom", memory !== undefined && headAt(tags, memory.x + 4, 96, 100)?.kind === "memory");
check("the main cue has one at both edges", main !== undefined && [2, 98].every((y) => headAt([main], main.x, y, 100) === main));
const auto = layoutTags([{ kind: "hot", slot: 1, frame: 100, endFrame: 300, auto: true }], 1_000, 0, 1, 500, width, { kind: "hot", slot: 1 })[0];
check("an auto loop says so, and its end is known", auto.label === "2 ↻" && auto.selected && auto.end === 150);

check("no track, no marks", layoutTags(cues, 0, 0, 1, 500, width).length === 0);
