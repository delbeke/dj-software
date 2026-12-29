import type { PhraseMark } from "./api.ts";
import { layoutPhrases, phraseAt } from "./phrases.ts";

function check(name: string, ok: boolean) {
  if (!ok) throw new Error(name);
}

const width = (label: string) => label.length * 6;
const phrases: PhraseMark[] = [
  { kind: "intro", startFrame: 0, endFrame: 200 },
  { kind: "up", startFrame: 200, endFrame: 240 },
  { kind: "chorus", startFrame: 240, endFrame: 250 },
  { kind: "outro", startFrame: 800, endFrame: 1_100 },
];
const whole = { origin: 0, span: 1 };

const blocks = layoutPhrases(phrases, 1_000, whole, 500, width);
check("a gap of one pixel follows each phrase", blocks[0].x === 0 && blocks[0].width === 99);
check("a name that fits is written", blocks[0].label === "INTRO");
check("a narrow phrase has its first letter", blocks[1].width === 19 && blocks[1].label === "U");
check("a sliver has its colour alone", blocks[2].width === 4 && blocks[2].label === "");
check("a phrase stops where the track does", blocks[3].x === 400 && blocks[3].width === 99);

check("the pointer finds the whole name", phraseAt(blocks, 105) === "Up" && phraseAt(blocks, 121) === "Chorus");
check("the gap belongs to the phrase before it", phraseAt(blocks, 99.5) === "Intro");
check("nothing between two phrases that do not touch", phraseAt(blocks, 300) === "");

// The track starts halfway the strip, or has left on the left.
const late = layoutPhrases(phrases, 1_000, { origin: -1, span: 2 }, 500, width);
check("a track that starts later moves its phrases", late[0].x === 250 && late[0].width === 49);
const gone = layoutPhrases(phrases, 1_000, { origin: 0.1, span: 1 }, 500, width);
check("a name stays in view while its phrase leaves", gone[0].x === 0 && gone[0].width === 49 && gone[0].label === "INTRO");
check("a phrase that is gone is left out", layoutPhrases(phrases, 1_000, { origin: 0.22, span: 1 }, 500, width)[0].kind === "up");

check("no length, no phrases", layoutPhrases(phrases, 0, whole, 500, width).length === 0);

console.log("phrases ok");
