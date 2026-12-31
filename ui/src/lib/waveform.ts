import type { CueMark, DeckLive, LoopMark } from "./api";
import { FLAG_FONT, glsl, headAt, layered, layoutTags, MARK, paintTags, type Rgb, tagAt } from "./marks.ts";
import { beatAt, frameOf, MAX_RUNS, stretchOf, type Stretch, visibleRuns } from "./tempos.ts";
import { DEFAULT_BEATS } from "./zoom.ts";

export type Wave = {
  peaks: Uint8Array;
  durationFrames: number | null;
  sampleRate: number | null;
  /** The usual tempo and the first beat, when `tempos` has more than one. */
  bpm: number | null;
  originFrame: number | null;
  tempos: Stretch[];
  cues: CueMark[];
  loops: LoopMark[];
};

/** The loop the deck is in now, and a loop in still waiting for its loop out.
 * Both in source frames. */
export type LiveLoop = {
  active: LoopMark | null;
  pending: number | null;
};

export const NO_LOOP: LiveLoop = { active: null, pending: null };

/** What the deck says about its loop, for the track the screen shows. A deck
 * that holds another track has nothing to say about this one. */
export function liveLoop(state: DeckLive | null, trackId: number | null): LiveLoop {
  if (!state || trackId == null || state.trackId !== trackId) return NO_LOOP;
  const active =
    state.loopStart != null && state.loopEnd != null && state.loopEnd > state.loopStart
      ? { startFrame: state.loopStart, endFrame: state.loopEnd }
      : null;
  const pending = active ? null : (state.loopIn ?? null);
  return { active, pending };
}

/** A pad whose loop runs forward. Anything else draws as a plain pad. */
export function isHotLoop(cue: CueMark): boolean {
  return cue.kind === "hot" && cue.endFrame != null && cue.endFrame > cue.frame;
}

export function loopKey(loop: LiveLoop): string {
  const active = loop.active ? `${loop.active.startFrame}-${loop.active.endFrame}` : "";
  return `${active}|${loop.pending ?? ""}`;
}

const MAX_CUES = 24;
const MAX_LOOPS = 4;

/** The colours of the bands, back to front, and of the peak behind them. */
export const BAND = {
  peak: [0.28, 0.22, 0.24],
  low: [0.82, 0.24, 0.2],
  mid: [0.96, 0.74, 0.46],
  high: [0.62, 0.88, 1.0],
} as const satisfies Record<string, Rgb>;

/** How much of a band covers the layers behind it. The lows are at the back
 * and cover only the ground. */
export const BAND_OPACITY = { mid: 0.75, high: 0.7 } as const;

/** Each band is drawn at its RMS amplitude times this. A mastered track's
 * mids and highs sit well under its lows, so without a trim the front two
 * shapes would be slivers. With it, the lows of a four-to-the-floor track
 * show around the mids, and the highs are a core inside them. The mids and
 * highs lean up a little, because the ear hears them better than the lows. */
export const BAND_GAIN = { low: 2.0, mid: 2.2, high: 1.8 } as const;

/** The cue that will start the armed deck, and the line that leads to it. */
const FIRING = [0.45, 0.95, 0.72] as const;

/**
 * The line from the playhead to the cue that will start the armed deck, as
 * parts of the visible window. A cue past the window takes it to the edge.
 * Null while nothing is armed, or when the cue is not ahead.
 */
export function leadIn(playhead: number, firing: number, view: View): { from: number; to: number } | null {
  if (playhead < 0 || firing <= playhead || view.span <= 0) return null;
  const from = Math.max(0, (playhead - view.origin) / view.span);
  const to = Math.min(1, (firing - view.origin) / view.span);
  return to > from ? { from, to } : null;
}

/** A track has more slices than a texture may be wide, so they go on in the next row. */
const TEXTURE_WIDTH = 4096;

/**
 * How far the zoomed wave looks around each place, in slices of 5 ms. The level
 * of a bass note goes up and down twice in each of its waves, which is a tooth
 * about every two slices. The wave moves about that far in one video frame, so
 * the teeth would flash like the spokes of a wheel in a film. This averages
 * them out, and a kick keeps its shape. It is a time and not a width, so it
 * holds at every zoom: a frame moves the wave by the same number of slices.
 */
const STEADY_SLICES = 2;

const VERT = `#version 300 es
layout(location = 0) in vec2 position;
out vec2 uv;
void main() {
  uv = position * 0.5 + 0.5;
  gl_Position = vec4(position, 0.0, 1.0);
}`;

// Cue kinds in the shader: 0 main, 1 pad, 2 memory.
const FRAG = `#version 300 es
precision highp float;
in vec2 uv;
out vec4 color;
uniform sampler2D wave;
// The place in the texture at the left edge, as a whole texel and the rest.
// One float for both runs out of digits near the end of a long track.
uniform int texelAt;
uniform float texelPart;
uniform float texelSpan;
uniform int texels;
// Runs of beats at one tempo, from left to right.
uniform int runs;
uniform float runFrom[${MAX_RUNS}];
uniform float beatOrigin[${MAX_RUNS}];
uniform float beatEvery[${MAX_RUNS}];
uniform float cueAt[24];
uniform float cueKind[24];
uniform float cueEnd[24];
uniform float cueLoops[24];
uniform int cueCount;
uniform float loopStart[4];
uniform float loopEnd[4];
uniform int loopCount;
uniform float activeOn;
uniform float activeStart;
uniform float activeEnd;
uniform float pendingOn;
uniform float pendingIn;
uniform float playhead;
uniform float ghost;
uniform float firing;
uniform float leadFrom;
uniform float leadTo;
uniform float detailView;
uniform float banded;

vec4 texel(int index) {
  if (index < 0 || index >= texels) return vec4(0.0);
  return texelFetch(wave, ivec2(index % ${TEXTURE_WIDTH}, index / ${TEXTURE_WIDTH}), 0);
}

// How much of the pixel a band of this level fills. A band without any level
// fills nothing, also on the pixel that lies on the centre line.
float filled(float level, float dist, float aa) {
  // On a steep part the level passes many pixels of height within one of width.
  // A sharp edge there would jump from pixel to pixel while the wave slides.
  float soft = max(aa, detailView * abs(dFdx(level)));
  return smoothstep(level + soft, level - soft, dist) * min(1.0, level / aa);
}

// The levels at a place between texels.
vec4 levelAt(float place) {
  float from = floor(place - 0.5);
  int index = texelAt + int(from);
  return mix(texel(index), texel(index + 1), place - 0.5 - from);
}

void main() {
  float place = texelPart + uv.x * texelSpan;
  float wide = max(fwidth(place), 1.0e-6);
  // Outside the track (before the start, after the end) is empty.
  float onTrack = clamp((float(texelAt) + place) / wide + 0.5, 0.0, 1.0)
    * clamp((float(texels - texelAt) - place) / wide + 0.5, 0.0, 1.0);
  // Banded: low, mid, high, peak. An older picture: body, unused, unused, peak.
  // The columns of the overview already are what a pixel covers. In the zoomed
  // wave a pixel takes in what is around it, less from further away.
  float reach = detailView * max(wide, ${STEADY_SLICES.toFixed(1)});
  vec4 level = vec4(0.0);
  float sum = 0.0;
  for (int i = -6; i <= 6; i++) {
    float along = float(i) / 7.0;
    float part = 1.0 - abs(along);
    level += part * levelAt(place + along * reach);
    sum += part;
  }
  level *= onTrack / sum;
  float peak = max(level.a, max(level.r, max(level.g, level.b)));
  // Full scale stops short of the top and bottom. The band that is left is
  // where the beat marks stay visible, because a loud peak cannot cover them.
  const float margin = 0.14;
  float halfBand = 0.5 - margin;
  float fromCentre = abs(uv.y - 0.5);
  float dist = fromCentre / halfBand;
  float inMargin = smoothstep(halfBand - 0.004, halfBand + 0.004, fromCentre);
  float aa = max(fwidth(dist), 0.004);
  vec3 bg = vec3(0.071, 0.078, 0.102);
  // The overview can show time before and after the track. The window's own
  // ground there makes the ends of the track visible, also a silent one.
  if (detailView < 0.5) bg = mix(vec3(0.055, 0.059, 0.071), bg, onTrack);
  float peakAmt = filled(peak, dist, aa) * onTrack;
  vec3 shade;
  if (banded > 0.5) {
    // Lows at the back, highs in front, so each band shows where it is
    // louder than the ones in front of it. The peak is a dim fringe in the
    // zoomed wave. The overview leaves it out: there a column holds hundreds
    // of slices, its loudest sample is near full scale, and the fringe would
    // be a solid bar.
    shade = mix(bg, ${glsl(BAND.peak)}, peakAmt * detailView);
    shade = mix(shade, ${glsl(BAND.low)}, filled(level.r, dist, aa) * onTrack);
    // The front two are partly see-through, so a band keeps showing where
    // another lies over it.
    shade = mix(shade, ${glsl(BAND.mid)}, filled(level.g, dist, aa) * onTrack * ${BAND_OPACITY.mid.toFixed(2)});
    shade = mix(shade, ${glsl(BAND.high)}, filled(level.b, dist, aa) * onTrack * ${BAND_OPACITY.high.toFixed(2)});
  } else {
    float bodyAmt = filled(level.r, dist, aa) * onTrack;
    shade = mix(bg, vec3(0.80, 0.86, 0.92), peakAmt);
    shade = mix(shade, vec3(0.38, 0.52, 0.66), bodyAmt);
  }
  float px = max(fwidth(uv.x), 1.0e-5);
  for (int i = 0; i < 4; i++) {
    if (i >= loopCount) break;
    if (uv.x >= loopStart[i] && uv.x <= loopEnd[i]) {
      shade += vec3(0.03, 0.07, 0.02) * onTrack * (1.0 - inMargin);
    }
  }
  // The loop the deck is in: the wave takes a green cast, and the bands above
  // and below the wave turn into a green bar from the in point to the out.
  if (activeOn > 0.5 && uv.x >= activeStart && uv.x <= activeEnd) {
    shade = mix(shade, ${glsl(MARK.loop)}, onTrack * mix(0.14, 0.38, inMargin));
  }
  // A loop in waiting for its out: the bands fill from the in point to the
  // playhead, so the loop grows as the track plays.
  if (pendingOn > 0.5 && playhead >= 0.0) {
    float grownFrom = min(pendingIn, playhead);
    float grownTo = max(pendingIn, playhead);
    if (uv.x >= grownFrom && uv.x <= grownTo) {
      shade = mix(shade, ${glsl(MARK.loop)}, onTrack * inMargin * 0.22);
    }
  }
  if (runs > 0) {
    int run = 0;
    for (int i = 1; i < runs; i++) {
      if (uv.x >= runFrom[i]) run = i;
    }
    float every = beatEvery[run];
    float along = (uv.x - beatOrigin[run]) / every;
    vec3 beatColor = vec3(0.62, 0.68, 0.76);
    vec3 barColor = vec3(0.18, 0.78, 0.70);
    float mark = 0.0;
    float barLine = 0.0;
    if (detailView > 0.5) {
      float phase = min(fract(along), 1.0 - fract(along));
      mark = smoothstep(px * 1.35, 0.0, phase * every);
      float barPhase = min(fract(along * 0.25), 1.0 - fract(along * 0.25));
      barLine = smoothstep(px * 1.9, 0.0, barPhase * every * 4.0);
      mark = max(mark, barLine);
    } else {
      // The overview has no bar marks. A line every 16 beats, or every 32
      // when 16 would sit closer than a few pixels.
      float division = 16.0;
      if (beatEvery[0] * division < px * 8.0) division = 32.0;
      float phase = min(fract(along / division), 1.0 - fract(along / division));
      mark = smoothstep(px * 1.35, 0.0, phase * every * division);
    }
    vec3 grid = mix(beatColor, barColor, barLine);
    float strength = mix(mix(0.18, 0.72, inMargin), mix(0.7, 1.0, inMargin), barLine);
    shade = mix(shade, grid, mark * onTrack * strength);
  }
  for (int i = 0; i < 4; i++) {
    if (i >= loopCount) break;
    float edge = min(abs(uv.x - loopStart[i]), abs(uv.x - loopEnd[i]));
    shade = mix(shade, ${glsl(MARK.loop)}, smoothstep(px * 1.2, 0.0, edge) * 0.85);
  }
  if (activeOn > 0.5) {
    float edge = min(abs(uv.x - activeStart), abs(uv.x - activeEnd));
    shade = mix(shade, ${glsl(MARK.loop)}, smoothstep(px * 2.0, px * 0.6, edge));
  }
  if (pendingOn > 0.5) {
    float edge = abs(uv.x - pendingIn);
    shade = mix(shade, ${glsl(MARK.loop)}, smoothstep(px * 2.0, px * 0.6, edge));
  }
  // A pad that holds a loop: a blue bar in the band above the wave, from the
  // pad's line to a thin out line.
  for (int i = 0; i < 24; i++) {
    if (i >= cueCount) break;
    if (cueLoops[i] < 0.5) continue;
    float upper = step(0.5, uv.y) * inMargin * onTrack;
    if (uv.x >= cueAt[i] && uv.x <= cueEnd[i]) {
      shade = mix(shade, ${glsl(MARK.hot)}, upper * 0.45);
    }
    float outLine = smoothstep(px * 1.2, 0.0, abs(uv.x - cueEnd[i])) * onTrack;
    shade = mix(shade, ${glsl(MARK.hot)}, outLine * mix(0.45, 0.9, inMargin));
  }
  // Uploaded memory first and main last, so the main cue is on top.
  for (int i = 0; i < 24; i++) {
    if (i >= cueCount) break;
    float cueDist = abs(uv.x - cueAt[i]);
    vec3 mark = ${glsl(MARK.main)};
    float wide = 1.0;
    if (cueKind[i] > 1.5) mark = ${glsl(MARK.memory)};
    else if (cueKind[i] > 0.5) mark = ${glsl(MARK.hot)};
    else wide = 1.4;
    float line = smoothstep(px * wide, px * (wide - 1.0), cueDist) * onTrack;
    shade = mix(shade, mark, line * mix(0.8, 1.0, inMargin));
  }
  // The way to the cue that will start the armed deck, along the bottom.
  if (leadTo > leadFrom && uv.x >= leadFrom && uv.x <= leadTo && uv.y <= 0.08) {
    shade = mix(shade, ${glsl(FIRING)}, 0.3);
  }
  if (firing >= 0.0) {
    float x = clamp(firing, 0.002, 0.998);
    float fired = abs(uv.x - x);
    float glow = smoothstep(0.007, 0.0, fired);
    float core = smoothstep(0.002, 0.0, fired);
    shade = mix(shade, ${glsl(FIRING)}, glow * 0.9);
    shade = mix(shade, vec3(0.92, 1.0, 0.96), core);
  }
  if (ghost >= 0.0) {
    float x = clamp(ghost, 0.002, 0.998);
    float ghostLine = smoothstep(0.0022, 0.0, abs(uv.x - x));
    shade = mix(shade, vec3(0.78, 0.82, 0.88), ghostLine);
  }
  if (playhead >= 0.0) {
    float x = clamp(playhead, 0.002, 0.998);
    float head = abs(uv.x - x);
    float needle = smoothstep(0.0035, 0.0, head);
    shade = mix(shade, vec3(1.0, 0.42, 0.18), needle);
  }
  color = vec4(shade, 1.0);
}`;

/** What the settings strip has open on this deck. */
export type Edit = { kind: "grid" } | { kind: "mark"; mark: Pick<CueMark, "kind" | "slot"> } | null;

/** The visible part of the track, as fractions of it. */
export type View = { origin: number; span: number };

/** While a grid or a mark is open, whatever the zoom is. */
const EDIT_BEATS = 4;
const OPEN_BAR = "#7fe3dc";
const BAR_FONT = "600 11px 'Segoe UI', system-ui, sans-serif";
/** A track without a tempo shows this many seconds for each beat of the zoom. */
const SECONDS_PER_BEAT = 1;
/** The columns of the overview are made again at most this often while its scale moves. */
const COLUMNS_MS = 200;

export function attachWaveform(
  canvas: HTMLCanvasElement,
  detail = false,
  overlay: HTMLCanvasElement | null = null,
) {
  const context = canvas.getContext("webgl2", { alpha: false, antialias: false, depth: false });
  if (!context) {
    return {
      draw(_wave: Wave) {},
      marks(_cues: CueMark[]) {},
      grid(_bpm: number | null, _originFrame: number | null, _tempos: Stretch[]) {},
      edit(_edit: Edit) {},
      zoom(_beats: number) {},
      centre(_fraction: number | null) {},
      show(_view: View) {},
      view: (): View => ({ origin: 0, span: 1 }),
      markAt: (_x: number): CueMark | null => null,
      loop(_loop: LiveLoop) {},
      head(_fraction: number, _ghost = -1, _firing = -1) {},
      drop() {},
    };
  }
  const tags = overlay?.getContext("2d") ?? null;
  const gl: WebGL2RenderingContext = context;
  const program = programOf(gl, VERT, FRAG);
  gl.useProgram(program);
  // Asking for a location is slow, so each is asked for once.
  const places = new Map<string, WebGLUniformLocation | null>();
  const at = (name: string) => {
    let place = places.get(name);
    if (place === undefined) places.set(name, (place = gl.getUniformLocation(program, name)));
    return place;
  };
  const buffer = gl.createBuffer();
  gl.bindBuffer(gl.ARRAY_BUFFER, buffer);
  gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 3, -1, -1, 3]), gl.STATIC_DRAW);
  gl.enableVertexAttribArray(0);
  gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0);
  const texture = gl.createTexture();
  gl.bindTexture(gl.TEXTURE_2D, texture);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.NEAREST);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.NEAREST);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
  gl.pixelStorei(gl.UNPACK_ALIGNMENT, 1);

  // The size in device pixels as the browser lays the canvas out. Rounding it
  // here from CSS pixels can be one off, and the browser then stretches the
  // picture, which blurs it by a different amount in every column.
  let size = { width: 0, height: 0, cssWidth: 0, cssHeight: 0 };
  const observer = new ResizeObserver(([entry]) => {
    const css = entry.contentRect;
    const device = entry.devicePixelContentBoxSize?.[0];
    size = {
      width: Math.max(1, device?.inlineSize ?? Math.round(css.width * devicePixelRatio)),
      height: Math.max(1, device?.blockSize ?? Math.round(css.height * devicePixelRatio)),
      cssWidth: css.width,
      cssHeight: css.height,
    };
    for (const each of overlay ? [canvas, overlay] : [canvas]) {
      each.width = size.width;
      each.height = size.height;
    }
    gl.viewport(0, 0, size.width, size.height);
    paint();
  });
  try {
    observer.observe(canvas, { box: "device-pixel-content-box" });
  } catch {
    observer.observe(canvas);
  }
  let playAt = -1;
  let ghostAt = -1;
  let firingAt = -1;
  let viewOrigin = 0;
  let viewSpan = 1;
  /** What the last picture was made for. The same again is not drawn. */
  let drawnFor = "";
  let tagged = false;
  const labels = new Map<string, number>();
  let editing: Edit = null;
  let zoomBeats = DEFAULT_BEATS;
  let centreAt: number | null = null;
  let shownView: View = { origin: 0, span: 1 };
  /** The columns in the texture. Null when they have to be made again. */
  let columns: number | null = null;
  let columnsAt = 0;
  /** The scale has moved on from the columns, which are to follow. */
  let behind = false;
  /** Each texel is one pixel wide. */
  let perPixel = false;
  // The zoom of an open grid keeps the tempo it opened with. Otherwise an
  // edit of the BPM would also zoom.
  let zoomBpm: number | null = null;
  let parsed: Picture = { peak: new Uint8Array(), body: new Uint8Array(), bands: null };
  let deckLoop: LiveLoop = NO_LOOP;
  let current: Wave = {
    peaks: new Uint8Array(),
    durationFrames: null,
    sampleRate: null,
    bpm: null,
    originFrame: null,
    tempos: [],
    cues: [],
    loops: [],
  };

  function paint() {
    if (size.width === 0) return;
    ({ origin: viewOrigin, span: viewSpan } = visible());
    const count = upload();
    const texel = perPixel
      ? { at: Math.round((viewOrigin / viewSpan) * size.width), part: 0, span: size.width }
      : texelWindow(count, viewOrigin, viewSpan);
    gl.uniform1i(at("texels"), count);
    gl.uniform1i(at("texelAt"), texel.at);
    gl.uniform1f(at("texelPart"), texel.part);
    gl.uniform1f(at("texelSpan"), texel.span);
    const duration = current.durationFrames ?? 0;
    const rate = current.sampleRate ?? 0;
    const runs = visibleRuns(stretches(), duration, viewOrigin, viewSpan);
    gl.uniform1i(at("runs"), runs.length);
    if (runs.length > 0) {
      gl.uniform1fv(at("runFrom"), runs.map((run) => run.from));
      gl.uniform1fv(at("beatOrigin"), runs.map((run) => run.origin));
      gl.uniform1fv(at("beatEvery"), runs.map((run) => run.every));
    }
    gl.uniform1f(at("detailView"), detail ? 1 : 0);
    gl.uniform1f(at("banded"), parsed.bands ? 1 : 0);
    const cueAt = new Float32Array(MAX_CUES);
    const cueKind = new Float32Array(MAX_CUES);
    const cueEnd = new Float32Array(MAX_CUES);
    const cueLoops = new Float32Array(MAX_CUES);
    let cueCount = 0;
    if (duration > 0) {
      for (const cue of layered(current.cues)) {
        if (cueCount >= MAX_CUES) break;
        cueAt[cueCount] = intoView(cue.frame / duration);
        cueKind[cueCount] = cue.kind === "main" ? 0 : cue.kind === "hot" ? 1 : 2;
        if (isHotLoop(cue)) {
          cueEnd[cueCount] = intoView((cue.endFrame as number) / duration);
          cueLoops[cueCount] = 1;
        }
        cueCount += 1;
      }
    }
    gl.uniform1fv(at("cueAt"), cueAt);
    gl.uniform1fv(at("cueKind"), cueKind);
    gl.uniform1fv(at("cueEnd"), cueEnd);
    gl.uniform1fv(at("cueLoops"), cueLoops);
    gl.uniform1i(at("cueCount"), cueCount);
    const loopStart = new Float32Array(MAX_LOOPS);
    const loopEnd = new Float32Array(MAX_LOOPS);
    let loopCount = 0;
    if (duration > 0) {
      for (const loop of current.loops) {
        if (loopCount >= MAX_LOOPS) break;
        loopStart[loopCount] = intoView(loop.startFrame / duration);
        loopEnd[loopCount] = intoView(loop.endFrame / duration);
        loopCount += 1;
      }
    }
    gl.uniform1fv(at("loopStart"), loopStart);
    gl.uniform1fv(at("loopEnd"), loopEnd);
    gl.uniform1i(at("loopCount"), loopCount);
    const active = duration > 0 ? deckLoop.active : null;
    gl.uniform1f(at("activeOn"), active ? 1 : 0);
    gl.uniform1f(
      at("activeStart"),
      active ? intoView(active.startFrame / duration) : 0,
    );
    gl.uniform1f(
      at("activeEnd"),
      active ? intoView(active.endFrame / duration) : 0,
    );
    const pending = duration > 0 ? deckLoop.pending : null;
    gl.uniform1f(at("pendingOn"), pending != null ? 1 : 0);
    gl.uniform1f(
      at("pendingIn"),
      pending != null ? intoView(pending / duration) : 0,
    );
    gl.uniform1f(at("playhead"), needle());
    gl.uniform1f(at("ghost"), ghostNeedle());
    gl.uniform1f(at("firing"), firingNeedle());
    // Only in the zoomed wave. The overview keeps the mark alone.
    const lead = detail ? leadIn(playAt, firingAt, { origin: viewOrigin, span: viewSpan }) : null;
    gl.uniform1f(at("leadFrom"), lead?.from ?? 0);
    gl.uniform1f(at("leadTo"), lead?.to ?? 0);
    gl.drawArrays(gl.TRIANGLES, 0, 3);
    paintOverlay();
  }

  /** The heads and numbered flags. The lines under them are the shader's. */
  function paintOverlay() {
    if (!overlay || !tags) return;
    const { cssWidth, cssHeight } = size;
    const placed = visibleTags(cssWidth);
    const bars = detail && editing?.kind === "grid";
    // Most of the time there is nothing to draw and nothing to wipe.
    if (placed.length === 0 && !bars && !tagged) return;
    tagged = placed.length > 0 || bars;
    paintTags(tags, placed, cssWidth, cssHeight, size.width / cssWidth);
    if (bars) paintBars(tags, cssWidth, cssHeight);
  }

  function labelWidth(label: string): number {
    if (!tags) return 0;
    let width = labels.get(label);
    if (width === undefined) {
      tags.font = FLAG_FONT;
      labels.set(label, (width = tags.measureText(label).width));
    }
    return width;
  }

  function visibleTags(cssWidth: number) {
    return layoutTags(
      current.cues,
      current.durationFrames ?? 0,
      viewOrigin,
      viewSpan,
      cssWidth,
      labelWidth,
      editing?.kind === "mark" ? editing.mark : null,
    );
  }

  /** The bars of an open grid, with their numbers. */
  function paintBars(on: CanvasRenderingContext2D, width: number, height: number) {
    const duration = current.durationFrames;
    const tempos = stretches();
    if (!duration || !tempos.length) return;
    const right = Math.min(1, viewOrigin + viewSpan);
    on.fillStyle = OPEN_BAR;
    on.font = BAR_FONT;
    on.textAlign = "left";
    on.textBaseline = "alphabetic";
    for (let n = Math.ceil(beatAt(tempos, Math.max(0, viewOrigin * duration)) / 4 - 1e-6); ; n++) {
      const bar = frameOf(tempos, n * 4) / duration;
      if (!(bar < right)) break;
      if (bar < 0) continue;
      const x = ((bar - viewOrigin) / viewSpan) * width;
      on.fillRect(x - 1, 0, 2, height);
      on.fillText(String(n + 1), x + 5, height - 5);
    }
  }

  /** The beats of the track. Empty without a grid. */
  function stretches(): Stretch[] {
    if (current.tempos.length) return current.tempos;
    const { bpm, originFrame, sampleRate: rate } = current;
    return bpm && bpm > 0 && rate ? [stretchOf({ bpm, origin: originFrame ?? 0 }, rate)] : [];
  }

  function visible(): View {
    if (!detail) {
      // The overview creeps, a pixel or two a second. Its columns are one pixel
      // wide, so between two pixels their heights would swell and shrink. It
      // moves by whole pixels, with everything on it.
      const pixel = shownView.span / Math.max(1, size.width);
      return { origin: Math.round(shownView.origin / pixel) * pixel, span: shownView.span };
    }
    const span = visibleSpan(current, editing ? EDIT_BEATS : zoomBeats, zoomBpm);
    const fraction = centreAt ?? Math.max(0, playAt);
    // The detail needle stays at the centre. Before the start, and after
    // the end, that leaves an empty side instead of sliding the needle.
    return { origin: fraction - span / 2, span };
  }

  /**
   * Put the whole track in the texture, and only when it or its scale changes.
   * The zoomed wave has every slice. A pixel of the overview covers hundreds,
   * so there it is a column for each pixel. A window over it is all that moves.
   */
  function upload(): number {
    const slices = parsed.peak.length;
    const wanted = Math.max(1, detail ? slices : Math.min(slices, Math.round(size.width / viewSpan)));
    // The scale follows the tempo fader, and making the columns takes too long
    // to do on every frame of a move.
    const now = performance.now();
    behind = columns != null && columns !== wanted && now - columnsAt < COLUMNS_MS;
    perPixel = !detail && !behind && wanted < slices;
    if (columns != null && (behind || columns === wanted)) return columns;
    columns = wanted;
    columnsAt = now;
    const rows = Math.max(1, Math.ceil(wanted / TEXTURE_WIDTH));
    const bytes = new Uint8Array(TEXTURE_WIDTH * rows * 4);
    for (let x = 0; x < wanted && slices > 0; x++) {
      const from = Math.floor((x * slices) / wanted);
      const to = Math.max(from + 1, Math.floor(((x + 1) * slices) / wanted));
      bytes.set(column(parsed, from, to), x * 4);
    }
    gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA8, TEXTURE_WIDTH, rows, 0, gl.RGBA, gl.UNSIGNED_BYTE, bytes);
    return wanted;
  }

  function intoView(fraction: number): number {
    return (fraction - viewOrigin) / viewSpan;
  }

  /** Where the playhead is, also between two pixels of the overview. */
  function needle(): number {
    const x = marker(playAt);
    return x < 0 || detail ? x : (playAt - shownView.origin) / shownView.span;
  }

  function ghostNeedle(): number {
    return marker(ghostAt);
  }

  function firingNeedle(): number {
    return marker(firingAt);
  }

  function marker(at: number): number {
    if (at < 0 || viewSpan <= 0) return -1;
    const x = intoView(at);
    if (x < 0 || x > 1) return -1;
    return x;
  }

  return {
    draw(wave: Wave) {
      current = wave;
      parsed = readWaveform(wave.peaks);
      columns = null;
      paint();
    },
    /** New cues for the same file: the picture stays, the marks move. */
    marks(cues: CueMark[]) {
      current = { ...current, cues };
      paint();
    },
    /** The grid the deck plays on, which moves while it is edited. */
    grid(bpm: number | null, originFrame: number | null, tempos: Stretch[]) {
      current = { ...current, bpm, originFrame, tempos };
      paint();
    },
    edit(next: Edit) {
      editing = next;
      zoomBpm = next?.kind === "grid" ? current.bpm : null;
      paint();
    },
    /** How many beats the zoomed wave shows. The texture holds every slice, so
     * this only moves the window over it. */
    zoom(beats: number) {
      zoomBeats = beats;
      paint();
    },
    /** Look at this part of the track instead of the playhead. */
    centre(fraction: number | null) {
      centreAt = fraction;
    },
    /** The part of the track the overview shows from the next `head` on. It may reach past both ends. */
    show(view: View) {
      shownView = view;
    },
    view(): View {
      return { origin: viewOrigin, span: viewSpan };
    },
    /** The mark under `x`, in CSS pixels from the left. With `y`, only its head counts. */
    markAt(x: number, y: number | null = null): CueMark | null {
      const tags = visibleTags(size.cssWidth);
      const tag = y == null ? tagAt(tags, x) : headAt(tags, x, y, size.cssHeight);
      return tag ? (current.cues.find((cue) => cue.kind === tag.kind && cue.slot === tag.slot) ?? null) : null;
    },
    /** The deck's own loop. Drawn over the stored loops of the track. */
    loop(next: LiveLoop) {
      deckLoop = next;
      paint();
    },
    head(fraction: number, ghostFraction = -1, firingFraction = -1) {
      playAt = fraction;
      ghostAt = ghostFraction;
      firingAt = firingFraction;
      const { origin, span } = visible();
      // The playhead of the overview creeps as well. A sixteenth of a pixel is
      // not visible, so most frames need no new picture.
      const fine = (at: number) => (detail ? at : Math.round((at / span) * size.width * 16));
      const next = `${origin}:${span}:${fine(playAt)}:${fine(ghostAt)}:${firingAt}`;
      if (next === drawnFor && !behind) return;
      drawnFor = next;
      paint();
    },
    drop() {
      observer.disconnect();
    },
  };
}

/** Where a window begins and how wide it is, in texels of a picture of `count`.
 * The start is a whole texel and the rest, which may lie before the first. */
export function texelWindow(count: number, origin: number, span: number): { at: number; part: number; span: number } {
  const at = Math.floor(origin * count);
  return { at, part: origin * count - at, span: span * count };
}

function visibleSpan(wave: Wave, beats: number, zoomBpm: number | null): number {
  const duration = wave.durationFrames ?? 0;
  const rate = wave.sampleRate ?? 0;
  if (duration <= 0 || rate <= 0) return 1;
  const bpm = zoomBpm ?? wave.bpm;
  const seconds =
    bpm != null && bpm > 0 ? (beats * 60) / bpm : beats * SECONDS_PER_BEAT;
  return Math.min(1, (seconds * rate) / duration);
}

/** The stored picture. `bands` is null for a picture from before the bands. */
export type Picture = {
  peak: Uint8Array;
  body: Uint8Array;
  bands: { low: Uint8Array; mid: Uint8Array; high: Uint8Array } | null;
};

/** One texel for slices `from` up to `to`: the RMS of each band with its
 * trim, or of the body for an older picture, and the loudest peak. */
export function column(picture: Picture, from: number, to: number): [number, number, number, number] {
  let maxPeak = 0;
  for (let index = from; index < to; index++) maxPeak = Math.max(maxPeak, picture.peak[index]);
  const bands = picture.bands;
  if (!bands) {
    return [byte(rms(picture.body, from, to, (stored) => stored / 255)), 0, 0, maxPeak];
  }
  // A band is stored as the square root of its amplitude.
  const amplitude = (stored: number) => (stored / 255) ** 2;
  return [
    byte(rms(bands.low, from, to, amplitude) * BAND_GAIN.low),
    byte(rms(bands.mid, from, to, amplitude) * BAND_GAIN.mid),
    byte(rms(bands.high, from, to, amplitude) * BAND_GAIN.high),
    maxPeak,
  ];
}

function rms(values: Uint8Array, from: number, to: number, level: (stored: number) => number): number {
  let power = 0;
  for (let index = from; index < to; index++) power += level(values[index]) ** 2;
  return to > from ? Math.sqrt(power / (to - from)) : 0;
}

function byte(unit: number): number {
  return Math.round(Math.min(1, Math.max(0, unit)) * 255);
}

const HEADER = 12;

/** Read a stored picture: `DJW2` has five bytes a slice (peak, body, low,
 * mid, high), `DJW1` two (peak, body). Anything else is drawn as peaks. */
export function readWaveform(bytes: Uint8Array): Picture {
  const plain: Picture = { peak: bytes, body: new Uint8Array(bytes.length), bands: null };
  if (bytes.length < HEADER || bytes[0] !== 0x44 || bytes[1] !== 0x4a || bytes[2] !== 0x57) return plain;
  const stride = bytes[3] === 0x32 ? 5 : bytes[3] === 0x31 ? 2 : 0;
  if (stride === 0) return plain;
  const count = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength).getUint32(8, true);
  if (HEADER + count * stride !== bytes.length) return plain;
  const take = (at: number) => {
    const out = new Uint8Array(count);
    for (let index = 0; index < count; index++) out[index] = bytes[HEADER + index * stride + at];
    return out;
  };
  return {
    peak: take(0),
    body: take(1),
    bands: stride === 5 ? { low: take(2), mid: take(3), high: take(4) } : null,
  };
}

function programOf(gl: WebGL2RenderingContext, vert: string, frag: string) {
  const program = gl.createProgram();
  if (!program) throw new Error("webgl program");
  gl.attachShader(program, shader(gl, gl.VERTEX_SHADER, vert));
  gl.attachShader(program, shader(gl, gl.FRAGMENT_SHADER, frag));
  gl.linkProgram(program);
  if (!gl.getProgramParameter(program, gl.LINK_STATUS)) {
    throw new Error(gl.getProgramInfoLog(program) ?? "link");
  }
  return program;
}

function shader(gl: WebGL2RenderingContext, kind: number, source: string) {
  const shader = gl.createShader(kind);
  if (!shader) throw new Error("shader");
  gl.shaderSource(shader, source);
  gl.compileShader(shader);
  if (!gl.getShaderParameter(shader, gl.COMPILE_STATUS)) {
    throw new Error(gl.getShaderInfoLog(shader) ?? "compile");
  }
  return shader;
}
