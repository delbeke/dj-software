import type { PartMark, PhraseMark } from "./api";
import { css, type Rgb } from "./marks.ts";
import type { View } from "./waveform";

type Mark = PartMark | PhraseMark;
type Kind = Mark["kind"];

/** Our names for the parts of a track, and then those only rekordbox has. */
export const PHRASE_NAME: Record<Kind, string> = {
  intro: "Intro",
  groove: "Groove",
  breakdown: "Break",
  buildup: "Build",
  full: "Full",
  outro: "Outro",
  up: "Up",
  down: "Down",
  verse: "Verse",
  bridge: "Bridge",
  chorus: "Chorus",
};

type Look = { ground: Rgb; ink: Rgb };

const LIGHT: Rgb = [0.91, 0.91, 0.93];
const DARK: Rgb = [0.06, 0.05, 0.12];
const EDGE: Look = { ground: [0.19, 0.19, 0.25], ink: LIGHT };
const CALM: Look = { ground: [0.24, 0.22, 0.38], ink: LIGHT };
const BUSY: Look = { ground: [0.37, 0.33, 0.6], ink: LIGHT };
const RISING: Look = { ground: [0.51, 0.47, 0.79], ink: DARK };
const PEAK: Look = { ground: [0.65, 0.6, 0.97], ink: DARK };

/** One violet, lighter where there is more going on. Nothing else on the
 * screen is violet, so a phrase is not taken for a state or a mark. */
export const PHRASE_LOOK: Record<Kind, Look> = {
  intro: EDGE,
  outro: EDGE,
  breakdown: CALM,
  groove: BUSY,
  buildup: RISING,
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
  /** The name, its first letter when that is all that fits, or nothing. */
  label: string;
};

/** Beside the name, on each side. */
const PAD = 4;
/** Between two phrases. */
const GAP = 1;

/** Where each phrase goes in a strip of `width` that shows `view`. */
export function layoutPhrases(
  phrases: Mark[],
  duration: number,
  view: View,
  width: number,
  measure: (label: string) => number,
): Block[] {
  if (!(duration > 0) || !(view.span > 0) || !(width > 0)) return [];
  const at = (frame: number) => ((frame / duration - view.origin) / view.span) * width;
  const blocks: Block[] = [];
  for (const { kind, startFrame, endFrame } of phrases) {
    const from = Math.max(0, at(startFrame));
    const to = Math.min(width, at(Math.min(endFrame, duration)) - GAP);
    if (to <= from) continue;
    const name = PHRASE_NAME[kind].toUpperCase();
    const label = [name, name[0]].find((text) => measure(text) + PAD * 2 <= to - from) ?? "";
    blocks.push({ kind, x: from, width: to - from, label });
  }
  return blocks;
}

/** The phrase under `x`, by its whole name. */
export function phraseAt(blocks: Block[], x: number): string {
  const block = blocks.find((block) => x >= block.x && x < block.x + block.width + GAP);
  return block ? PHRASE_NAME[block.kind] : "";
}

/** What the pointer shows: our name, and the one of rekordbox when it has one. */
export function nameOf(ours: string, theirs: string): string {
  if (!theirs) return ours;
  return ours ? `${ours} (rekordbox: ${theirs})` : theirs;
}

const FONT = "600 11px Bahnschrift, 'Arial Narrow', sans-serif";

/** The strip under the overview. */
export function attachPhrases(canvas: HTMLCanvasElement) {
  const context = canvas.getContext("2d");
  let phrases: Mark[] = [];
  let theirs: PhraseMark[] = [];
  let duration = 0;
  let view: View = { origin: 0, span: 1 };
  let size = { width: 0, height: 0 };
  let blocks: Block[] = [];
  const widths = new Map<string, number>();

  function measure(label: string): number {
    let width = widths.get(label);
    if (width === undefined) widths.set(label, (width = context?.measureText(label).width ?? Infinity));
    return width;
  }

  function paint() {
    if (!context || !size.width) return;
    const scale = canvas.width / size.width;
    context.setTransform(scale, 0, 0, scale, 0, 0);
    context.clearRect(0, 0, size.width, size.height);
    context.font = FONT;
    context.textBaseline = "middle";
    blocks = layoutPhrases(phrases, duration, view, size.width, measure);
    for (const { kind, x, width, label } of blocks) {
      const { ground, ink } = PHRASE_LOOK[kind];
      context.fillStyle = css(ground);
      context.fillRect(x, 0, width, size.height);
      context.fillStyle = css(ink);
      if (label) context.fillText(label, x + PAD, size.height / 2 + 1);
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
    nameAt: (x: number) =>
      nameOf(phraseAt(blocks, x), phraseAt(layoutPhrases(theirs, duration, view, size.width, measure), x)),
    drop() {
      observer.disconnect();
    },
  };
}
