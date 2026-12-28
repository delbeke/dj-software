import type { CueMark } from "./api";

export type Rgb = readonly [number, number, number];

/** One colour per kind of mark, so a glance tells them apart. The playhead
 * keeps its orange-red, the grid its grey and teal, and the cue that will
 * start the other deck its mint glow.
 *
 * Main is amber, the CDJ cue colour. Pads are blue, as Traktor draws hot cues.
 * Memory cues are red, as Pioneer draws them. A loop is green. */
export const MARK = {
  main: [1.0, 0.71, 0.2],
  hot: [0.3, 0.6, 1.0],
  memory: [1.0, 0.32, 0.4],
  loop: [0.45, 0.85, 0.35],
} as const satisfies Record<string, Rgb>;

export function css(rgb: Rgb, alpha = 1): string {
  const [r, g, b] = rgb.map((value) => Math.round(value * 255));
  return alpha >= 1 ? `rgb(${r} ${g} ${b})` : `rgb(${r} ${g} ${b} / ${alpha})`;
}

export function glsl(rgb: Rgb): string {
  return `vec3(${rgb.map((value) => value.toFixed(3)).join(", ")})`;
}

/** Drawn order: memory under pads, pads under the main cue. */
const LAYER: Record<CueMark["kind"], number> = { memory: 0, hot: 1, main: 2 };

export function layered(cues: CueMark[]): CueMark[] {
  return [...cues].sort((a, b) => LAYER[a.kind] - LAYER[b.kind] || a.frame - b.frame);
}

/** Size of a flag, in CSS pixels. */
export const FLAG_HEIGHT = 14;
export const FLAG_FONT = "600 10px 'Segoe UI', system-ui, sans-serif";
const FLAG_PAD = 3;
const FLAG_MIN = 12;

export type Tag = {
  kind: CueMark["kind"];
  slot: number | null;
  /** The cue's own x, in CSS pixels from the left of the canvas. */
  x: number;
  /** Pad and memory cues count from 1, as the pads are printed. Main has none. */
  label: string;
  /** Flag width. 0 for the main cue, which is a pair of heads, not a flag. */
  width: number;
  /** The flag hangs left of its line, because there is no room on the right. */
  flip: boolean;
  /** The mark the settings strip has open. */
  selected: boolean;
  /** Where a pad's loop ends, in the same pixels. */
  end: number | null;
};

/**
 * Where each cue's head goes. Pads sit along the top edge and memory cues
 * along the bottom, each as a flag hanging right of its line with its number.
 * The main cue is an amber head at both edges. `origin` and `span` are the
 * visible window as fractions of the track; `measure` is the label's width.
 * Cues outside the window are left out.
 */
export function layoutTags(
  cues: CueMark[],
  duration: number,
  origin: number,
  span: number,
  width: number,
  measure: (label: string) => number,
  selected: Pick<CueMark, "kind" | "slot"> | null = null,
): Tag[] {
  if (!(duration > 0) || !(span > 0) || !(width > 0)) return [];
  const tags: Tag[] = [];
  for (const cue of layered(cues)) {
    const x = ((cue.frame / duration - origin) / span) * width;
    const number = String((cue.slot ?? 0) + 1);
    // A loop that turns itself on says so beside its number.
    const label = cue.kind === "main" ? "" : cue.auto ? `${number} ↻` : number;
    const flag = cue.kind === "main" ? 0 : Math.max(FLAG_MIN, Math.ceil(measure(label)) + FLAG_PAD * 2);
    if (x < -flag || x > width + flag) continue;
    tags.push({
      kind: cue.kind,
      slot: cue.slot,
      x,
      label,
      width: flag,
      flip: flag > 0 && x + flag > width,
      selected: !!selected && selected.kind === cue.kind && (selected.slot ?? 0) === (cue.slot ?? 0),
      end: cue.endFrame != null ? ((cue.endFrame / duration - origin) / span) * width : null,
    });
  }
  return tags;
}

/** How far from a mark's line a click still lands on it. */
const REACH = 9;

/** The mark under `x`: on its flag, or nearest to its line. */
export function tagAt(tags: Tag[], x: number): Tag | null {
  let best: Tag | null = null;
  let near = REACH;
  for (const tag of tags) {
    const along = tag.flip ? tag.x - x : x - tag.x;
    const far = along > 0 && along < tag.width ? 0 : Math.abs(along);
    if (far < near || (far === near && best)) {
      near = far;
      best = tag;
    }
  }
  return best;
}

/** The mark whose head is under the point: a flag, or a tip of the main cue.
 * Its line is not part of it, so the rest of the wave stays free. */
export function headAt(tags: Tag[], x: number, y: number, height: number): Tag | null {
  const top = y <= FLAG_HEIGHT;
  const bottom = y >= height - FLAG_HEIGHT;
  return tagAt(
    tags.filter((tag) => (top && tag.kind !== "memory") || (bottom && tag.kind !== "hot")),
    x,
  );
}

const HEAD = 5;
const HEAD_SELECTED = 8;
const SELECTED = "#ffffff";

/** Paint the heads and flags onto a 2D canvas the size of the wave. */
export function paintTags(
  context: CanvasRenderingContext2D,
  tags: Tag[],
  width: number,
  height: number,
  scale: number,
) {
  context.setTransform(scale, 0, 0, scale, 0, 0);
  context.clearRect(0, 0, width, height);
  context.font = FLAG_FONT;
  context.textBaseline = "middle";
  context.textAlign = "center";
  context.strokeStyle = SELECTED;
  context.lineWidth = 2;
  // Letters go where the flag is, not on the nearest whole pixel.
  context.textRendering = "geometricPrecision";
  for (const tag of tags) {
    if (tag.selected) {
      context.fillStyle = SELECTED;
      context.fillRect(tag.x - 1, 0, 2, height);
      if (tag.end != null) context.fillRect(tag.end - 1, 0, 2, height);
    }
    if (tag.kind === "main") {
      const head = tag.selected ? HEAD_SELECTED : HEAD;
      // A cue on the first or last pixel keeps a whole head, a few pixels in.
      const x = Math.min(Math.max(tag.x, head), width - head);
      context.fillStyle = css(MARK.main);
      context.beginPath();
      context.moveTo(x - head, 0);
      context.lineTo(x + head, 0);
      context.lineTo(x, head * 1.4);
      context.closePath();
      context.moveTo(x - head, height);
      context.lineTo(x + head, height);
      context.lineTo(x, height - head * 1.4);
      context.closePath();
      context.fill();
      if (tag.selected) context.stroke();
      continue;
    }
    const top = tag.kind === "hot";
    const y = top ? 0 : height - FLAG_HEIGHT;
    const left = tag.flip ? tag.x - tag.width : tag.x;
    // The square corners sit on the line and on the edge of the wave, so the
    // flag reads as hanging from its cue.
    const radii = top
      ? tag.flip
        ? [0, 0, 0, 3]
        : [0, 0, 3, 0]
      : tag.flip
        ? [3, 0, 0, 0]
        : [0, 3, 0, 0];
    context.fillStyle = css(top ? MARK.hot : MARK.memory);
    context.beginPath();
    context.roundRect(left, y, tag.width, FLAG_HEIGHT, radii);
    context.fill();
    if (tag.selected) context.stroke();
    context.fillStyle = "#101216";
    context.fillText(tag.label, left + tag.width / 2, y + FLAG_HEIGHT / 2 + 0.5);
  }
}
