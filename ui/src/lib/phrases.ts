import type { PartMark, PhraseMark } from "./api";
import { css, type Rgb } from "./marks.ts";
import { BAND, type View } from "./waveform.ts";

type Mark = PartMark | PhraseMark;
type Kind = Mark["kind"];

/** Our names for the parts of a track, and then those only rekordbox has. */
export const PHRASE_NAME: Record<Kind, string> = {
  intro: "Intro",
  groove: "Groove",
  breakdown: "Break",
  buildup: "Build-up",
  full: "High energy",
  outro: "Outro",
  up: "Up",
  down: "Down",
  verse: "Verse",
  bridge: "Bridge",
  chorus: "Chorus",
};

/** Grey, blue, purple, orange, red: from calm to loud. The grey is a key that
 * is on and the red is the lows of the wave. The orange is quieter than that
 * of a warning, because a groove is most of a track. */
const EDGE: Rgb = [0.255, 0.275, 0.318];
const CALM: Rgb = [0.2, 0.42, 0.6];
const RISING: Rgb = [0.62, 0.46, 0.86];
const BUSY: Rgb = [0.83, 0.54, 0.26];
const PEAK: Rgb = BAND.low;

export const PHRASE_COLOUR: Record<Kind, Rgb> = {
  intro: EDGE,
  outro: EDGE,
  breakdown: CALM,
  buildup: RISING,
  groove: BUSY,
  full: PEAK,
  down: CALM,
  bridge: CALM,
  verse: BUSY,
  up: BUSY,
  chorus: PEAK,
};

export type Block = {
  kind: Kind;
  /** The part that can be seen, in CSS pixels from the left. */
  x: number;
  width: number;
};

/** Between two phrases. */
const GAP = 1;

/** Where each phrase goes in a strip of `width` that shows `view`. */
export function layoutPhrases(
  phrases: Mark[],
  duration: number,
  view: View,
  width: number,
): Block[] {
  if (!(duration > 0) || !(view.span > 0) || !(width > 0)) return [];
  const at = (frame: number) => ((frame / duration - view.origin) / view.span) * width;
  const blocks: Block[] = [];
  for (const { kind, startFrame, endFrame } of phrases) {
    const from = Math.max(0, at(startFrame));
    const to = Math.min(width, at(Math.min(endFrame, duration)) - GAP);
    if (to <= from) continue;
    blocks.push({ kind, x: from, width: to - from });
  }
  return blocks;
}

/** The phrase under `x`, by its whole name. */
export function phraseAt(blocks: Block[], x: number): string {
  const block = blocks.find((block) => x >= block.x && x < block.x + block.width + GAP);
  return block ? PHRASE_NAME[block.kind] : "";
}

/** The strip under the overview. */
export function attachPhrases(canvas: HTMLCanvasElement) {
  const context = canvas.getContext("2d");
  let phrases: Mark[] = [];
  let theirs: PhraseMark[] = [];
  let duration = 0;
  let view: View = { origin: 0, span: 1 };
  let size = { width: 0, height: 0 };
  let blocks: Block[] = [];

  function paint() {
    if (!context || !size.width) return;
    const scale = canvas.width / size.width;
    context.setTransform(scale, 0, 0, scale, 0, 0);
    context.clearRect(0, 0, size.width, size.height);
    blocks = layoutPhrases(phrases, duration, view, size.width);
    for (const { kind, x, width } of blocks) {
      context.fillStyle = css(PHRASE_COLOUR[kind]);
      context.fillRect(x, 0, width, size.height);
    }
  }

  const observer = new ResizeObserver(([entry]) => {
    size = { width: entry.contentRect.width, height: entry.contentRect.height };
    canvas.width = Math.max(1, Math.round(size.width * devicePixelRatio));
    canvas.height = Math.max(1, Math.round(size.height * devicePixelRatio));
    paint();
  });
  observer.observe(canvas);

  return {
    /** Our parts. A track that has none shows what rekordbox named. */
    draw(parts: PartMark[], named: PhraseMark[], frames: number) {
      phrases = parts.length ? parts : named;
      theirs = parts.length ? named : [];
      duration = frames;
      paint();
    },
    /** The part of the track the overview shows. The same again is not drawn. */
    show(next: View) {
      if (next.origin === view.origin && next.span === view.span) return;
      view = next;
      if (phrases.length) paint();
    },
    /** The name under `x`, and the one rekordbox has there when ours is shown. */
    nameAt: (x: number) => ({
      name: phraseAt(blocks, x),
      theirs: theirs.length ? phraseAt(layoutPhrases(theirs, duration, view, size.width), x) : "",
    }),
    drop() {
      observer.disconnect();
    },
  };
}
