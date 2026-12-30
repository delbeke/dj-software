import type { PartMark, PhraseMark } from "./api.ts";
import { layoutPhrases, PHRASE_COLOUR, phraseAt } from "./phrases.ts";

function check(name: string, ok: boolean) {
  if (!ok) throw new Error(name);
}

const phrases: PhraseMark[] = [
  { kind: "intro", startFrame: 0, endFrame: 200 },
  { kind: "up", startFrame: 200, endFrame: 240 },
  { kind: "chorus", startFrame: 240, endFrame: 250 },
  { kind: "outro", startFrame: 800, endFrame: 1_100 },
];
const whole = { origin: 0, span: 1 };

const blocks = layoutPhrases(phrases, 1_000, whole, 500);
check("a gap of one pixel follows each phrase", blocks[0].x === 0 && blocks[0].width === 99);
check("a short phrase keeps its place", blocks[1].width === 19 && blocks[2].width === 4);
check("a phrase stops where the track does", blocks[3].x === 400 && blocks[3].width === 99);

check("the pointer finds the whole name", phraseAt(blocks, 105) === "Up" && phraseAt(blocks, 121) === "Chorus");
check("the gap belongs to the phrase before it", phraseAt(blocks, 99.5) === "Intro");
check("nothing between two phrases that do not touch", phraseAt(blocks, 300) === "");

// The track starts halfway the strip, or has left on the left.
const late = layoutPhrases(phrases, 1_000, { origin: -1, span: 2 }, 500);
check("a track that starts later moves its phrases", late[0].x === 250 && late[0].width === 49);
const gone = layoutPhrases(phrases, 1_000, { origin: 0.1, span: 1 }, 500);
check("the part that is still in view stays", gone[0].x === 0 && gone[0].width === 49);
check("a phrase that is gone is left out", layoutPhrases(phrases, 1_000, { origin: 0.22, span: 1 }, 500)[0].kind === "up");

const parts: PartMark[] = [
  { kind: "groove", startFrame: 0, endFrame: 500 },
  { kind: "buildup", startFrame: 500, endFrame: 700 },
  { kind: "full", startFrame: 700, endFrame: 1_000 },
];
const ours = layoutPhrases(parts, 1_000, whole, 500);
check("our own parts are laid out the same way", ours.map((block) => block.x).join() === "0,250,350");
check("and have their own names", phraseAt(ours, 300) === "Build-up" && phraseAt(ours, 400) === "High energy");
const looks = new Set((["intro", "breakdown", "buildup", "groove", "full"] as const).map((kind) => PHRASE_COLOUR[kind].join()));
check("each kind has a colour of its own", looks.size === 5 && PHRASE_COLOUR.intro === PHRASE_COLOUR.outro);

check("no length, no phrases", layoutPhrases(phrases, 0, whole, 500).length === 0);

console.log("phrases ok");
