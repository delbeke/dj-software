import type { CueMark, DeckLive, LoopMark } from "./api";
import { FLAG_FONT, glsl, layered, layoutTags, MARK, paintTags, tagAt } from "./marks.ts";

export type Wave = {
  peaks: Uint8Array;
  durationFrames: number | null;
  sampleRate: number | null;
  bpm: number | null;
  originFrame: number | null;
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
uniform float beatOrigin;
uniform float beatEvery;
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
uniform float sampleAt;
uniform float sampleSpan;
uniform float detailView;

void main() {
  // Outside the track (before the start, after the end) is empty. Clamping
  // would smear the first or last slice across that gap.
  float heard = sampleAt + uv.x * sampleSpan;
  float onTrack = step(0.0, heard) * step(heard, 1.0);
  vec2 level = texture(wave, vec2(clamp(heard, 0.0, 1.0), 0.5)).rg * onTrack;
  float body = level.r;
  float peak = max(level.g, body);
  // Full scale stops short of the top and bottom. The band that is left is
  // where the beat marks stay visible, because a loud peak cannot cover them.
  const float margin = 0.14;
  float halfBand = 0.5 - margin;
  float fromCentre = abs(uv.y - 0.5);
  float dist = fromCentre / halfBand;
  float inMargin = smoothstep(halfBand - 0.004, halfBand + 0.004, fromCentre);
  float aa = max(fwidth(dist), 0.004);
  vec3 bg = vec3(0.071, 0.078, 0.102);
  vec3 peakColor = vec3(0.80, 0.86, 0.92);
  vec3 bodyColor = vec3(0.38, 0.52, 0.66);
  float peakAmt = smoothstep(peak + aa, peak - aa, dist) * onTrack;
  float bodyAmt = smoothstep(body + aa, body - aa, dist) * onTrack;
  vec3 shade = mix(bg, peakColor, peakAmt);
  shade = mix(shade, bodyColor, bodyAmt);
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
  if (beatEvery > 0.0) {
    float along = (uv.x - beatOrigin) / beatEvery;
    vec3 beatColor = vec3(0.62, 0.68, 0.76);
    vec3 barColor = vec3(0.18, 0.78, 0.70);
    float mark = 0.0;
    float barLine = 0.0;
    if (detailView > 0.5) {
      float phase = min(fract(along), 1.0 - fract(along));
      mark = smoothstep(px * 1.35, 0.0, phase * beatEvery);
      float barPhase = min(fract(along * 0.25), 1.0 - fract(along * 0.25));
      barLine = smoothstep(px * 1.9, 0.0, barPhase * beatEvery * 4.0);
      mark = max(mark, barLine);
    } else {
      // The overview has no bar marks. A line every 16 beats, or every 32
      // when 16 would sit closer than a few pixels.
      float division = 16.0;
      if (beatEvery * division < px * 8.0) division = 32.0;
      float phase = min(fract(along / division), 1.0 - fract(along / division));
      mark = smoothstep(px * 1.35, 0.0, phase * beatEvery * division);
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
  if (firing >= 0.0) {
    float x = clamp(firing, 0.002, 0.998);
    float fired = abs(uv.x - x);
    float glow = smoothstep(0.007, 0.0, fired);
    float core = smoothstep(0.002, 0.0, fired);
    shade = mix(shade, vec3(0.45, 0.95, 0.72), glow * 0.9);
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

const DETAIL_BEATS = 8;
/** Closer by while a grid or a mark is open. */
const EDIT_BEATS = 4;
const OPEN_BAR = "#7fe3dc";
const BAR_FONT = "600 11px 'Segoe UI', system-ui, sans-serif";
const DETAIL_SECONDS = 8;

export function attachWaveform(
  canvas: HTMLCanvasElement,
  detail = false,
  overlay: HTMLCanvasElement | null = null,
) {
  const context = canvas.getContext("webgl2", { alpha: false, antialias: false });
  if (!context) {
    return {
      draw(_wave: Wave) {},
      marks(_cues: CueMark[]) {},
      grid(_bpm: number | null, _originFrame: number | null) {},
      edit(_edit: Edit) {},
      centre(_fraction: number | null) {},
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
  const buffer = gl.createBuffer();
  gl.bindBuffer(gl.ARRAY_BUFFER, buffer);
  gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 3, -1, -1, 3]), gl.STATIC_DRAW);
  const texture = gl.createTexture();
  gl.bindTexture(gl.TEXTURE_2D, texture);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.NEAREST);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.NEAREST);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
  gl.pixelStorei(gl.UNPACK_ALIGNMENT, 1);

  const observer = new ResizeObserver(() => {
    paint();
  });
  observer.observe(canvas);
  let playAt = -1;
  let ghostAt = -1;
  let firingAt = -1;
  let viewOrigin = 0;
  let viewSpan = 1;
  let waveAt = 0;
  let waveSpan = 1;
  let drawnKey = "";
  let editing: Edit = null;
  let centreAt: number | null = null;
  // The zoom of an open grid keeps the tempo it opened with. Otherwise an
  // edit of the BPM would also zoom.
  let zoomBpm: number | null = null;
  let parsed: ReturnType<typeof readWaveform> = {
    peak: new Uint8Array(),
    body: new Uint8Array(),
  };
  let deckLoop: LiveLoop = NO_LOOP;
  let current: Wave = {
    peaks: new Uint8Array(),
    durationFrames: null,
    sampleRate: null,
    bpm: null,
    originFrame: null,
    cues: [],
    loops: [],
  };

  function paint() {
    const width = Math.max(1, Math.floor(canvas.clientWidth * devicePixelRatio));
    const height = Math.max(1, Math.floor(canvas.clientHeight * devicePixelRatio));
    if (canvas.width !== width || canvas.height !== height) {
      canvas.width = width;
      canvas.height = height;
    }
    gl.viewport(0, 0, canvas.width, canvas.height);
    gl.useProgram(program);
    gl.bindBuffer(gl.ARRAY_BUFFER, buffer);
    gl.enableVertexAttribArray(0);
    gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0);
    gl.activeTexture(gl.TEXTURE0);
    gl.bindTexture(gl.TEXTURE_2D, texture);
    const projected = frameView(width);
    viewOrigin = projected.origin;
    viewSpan = projected.span;
    waveAt = projected.sampleAt;
    waveSpan = projected.sampleSpan;
    const key = `${width}:${projected.start}:${projected.end}`;
    if (key !== drawnKey) {
      gl.texImage2D(
        gl.TEXTURE_2D,
        0,
        gl.RG8,
        width,
        1,
        0,
        gl.RG,
        gl.UNSIGNED_BYTE,
        projected.bytes,
      );
      drawnKey = key;
    }
    const duration = current.durationFrames ?? 0;
    const rate = current.sampleRate ?? 0;
    const beatEvery =
      duration > 0 && rate > 0 && current.bpm && current.bpm > 0
        ? (rate * 60) / current.bpm / duration
        : 0;
    const origin = duration > 0 && current.originFrame != null ? current.originFrame / duration : 0;
    gl.uniform1f(gl.getUniformLocation(program, "beatOrigin"), intoView(origin));
    gl.uniform1f(gl.getUniformLocation(program, "beatEvery"), beatEvery / viewSpan);
    gl.uniform1f(gl.getUniformLocation(program, "detailView"), detail ? 1 : 0);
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
    gl.uniform1fv(gl.getUniformLocation(program, "cueAt"), cueAt);
    gl.uniform1fv(gl.getUniformLocation(program, "cueKind"), cueKind);
    gl.uniform1fv(gl.getUniformLocation(program, "cueEnd"), cueEnd);
    gl.uniform1fv(gl.getUniformLocation(program, "cueLoops"), cueLoops);
    gl.uniform1i(gl.getUniformLocation(program, "cueCount"), cueCount);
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
    gl.uniform1fv(gl.getUniformLocation(program, "loopStart"), loopStart);
    gl.uniform1fv(gl.getUniformLocation(program, "loopEnd"), loopEnd);
    gl.uniform1i(gl.getUniformLocation(program, "loopCount"), loopCount);
    const active = duration > 0 ? deckLoop.active : null;
    gl.uniform1f(gl.getUniformLocation(program, "activeOn"), active ? 1 : 0);
    gl.uniform1f(
      gl.getUniformLocation(program, "activeStart"),
      active ? intoView(active.startFrame / duration) : 0,
    );
    gl.uniform1f(
      gl.getUniformLocation(program, "activeEnd"),
      active ? intoView(active.endFrame / duration) : 0,
    );
    const pending = duration > 0 ? deckLoop.pending : null;
    gl.uniform1f(gl.getUniformLocation(program, "pendingOn"), pending != null ? 1 : 0);
    gl.uniform1f(
      gl.getUniformLocation(program, "pendingIn"),
      pending != null ? intoView(pending / duration) : 0,
    );
    gl.uniform1i(gl.getUniformLocation(program, "wave"), 0);
    gl.uniform1f(gl.getUniformLocation(program, "sampleAt"), projected.sampleAt);
    gl.uniform1f(gl.getUniformLocation(program, "sampleSpan"), projected.sampleSpan);
    gl.uniform1f(gl.getUniformLocation(program, "playhead"), needle());
    gl.uniform1f(gl.getUniformLocation(program, "ghost"), ghostNeedle());
    gl.uniform1f(gl.getUniformLocation(program, "firing"), firingNeedle());
    gl.drawArrays(gl.TRIANGLES, 0, 3);
    paintOverlay();
  }

  /** The heads and numbered flags. The lines under them are the shader's. */
  function paintOverlay() {
    if (!overlay || !tags) return;
    const cssWidth = overlay.clientWidth;
    const cssHeight = overlay.clientHeight;
    const width = Math.max(1, Math.floor(cssWidth * devicePixelRatio));
    const height = Math.max(1, Math.floor(cssHeight * devicePixelRatio));
    if (overlay.width !== width || overlay.height !== height) {
      overlay.width = width;
      overlay.height = height;
    }
    const placed = visibleTags(cssWidth);
    paintTags(tags, placed, cssWidth, cssHeight, devicePixelRatio);
    if (detail && editing?.kind === "grid") paintBars(tags, cssWidth, cssHeight);
  }

  function visibleTags(cssWidth: number) {
    if (tags) tags.font = FLAG_FONT;
    return layoutTags(
      current.cues,
      current.durationFrames ?? 0,
      viewOrigin,
      viewSpan,
      cssWidth,
      (label) => tags?.measureText(label).width ?? 0,
      editing?.kind === "mark" ? editing.mark : null,
    );
  }

  /** The bars of an open grid, with their numbers. */
  function paintBars(on: CanvasRenderingContext2D, width: number, height: number) {
    const { durationFrames: duration, sampleRate: rate, bpm, originFrame } = current;
    if (!duration || !rate || !bpm || originFrame == null) return;
    const bar = (rate * 240) / bpm / duration;
    const first = originFrame / duration;
    on.fillStyle = OPEN_BAR;
    on.font = BAR_FONT;
    on.textAlign = "left";
    on.textBaseline = "alphabetic";
    for (let n = Math.ceil((viewOrigin - first) / bar); first + n * bar < Math.min(1, viewOrigin + viewSpan); n++) {
      if (first + n * bar < 0) continue;
      const x = ((first + n * bar - viewOrigin) / viewSpan) * width;
      on.fillRect(x - 1, 0, 2, height);
      on.fillText(String(n + 1), x + 5, height - 5);
    }
  }

  function frameView(width: number): Projected {
    const span = detail ? visibleSpan(current, editing ? EDIT_BEATS : DETAIL_BEATS, zoomBpm) : 1;
    const fraction = centreAt ?? (playAt < 0 ? 0 : playAt);
    // The detail needle stays at the centre. Before the start, and after
    // the end, that leaves an empty side instead of sliding the needle.
    const origin = detail ? fraction - span / 2 : 0;
    return projectWindow(parsed.peak, parsed.body, width, origin, span);
  }

  function intoView(fraction: number): number {
    return (fraction - viewOrigin) / viewSpan;
  }

  function needle(): number {
    return marker(playAt);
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

  function mark() {
    const width = Math.max(1, Math.floor(canvas.clientWidth * devicePixelRatio));
    const height = Math.max(1, Math.floor(canvas.clientHeight * devicePixelRatio));
    if (canvas.width !== width || canvas.height !== height) {
      paint();
      return;
    }
    gl.viewport(0, 0, canvas.width, canvas.height);
    gl.useProgram(program);
    gl.uniform1f(gl.getUniformLocation(program, "sampleAt"), waveAt);
    gl.uniform1f(gl.getUniformLocation(program, "sampleSpan"), waveSpan);
    gl.uniform1f(gl.getUniformLocation(program, "playhead"), needle());
    gl.uniform1f(gl.getUniformLocation(program, "ghost"), ghostNeedle());
    gl.uniform1f(gl.getUniformLocation(program, "firing"), firingNeedle());
    gl.drawArrays(gl.TRIANGLES, 0, 3);
  }

  return {
    draw(wave: Wave) {
      current = wave;
      parsed = readWaveform(wave.peaks);
      drawnKey = "";
      paint();
    },
    /** New cues for the same file: the picture stays, the marks move. */
    marks(cues: CueMark[]) {
      current = { ...current, cues };
      paint();
    },
    /** The grid the deck plays on, which moves while it is edited. */
    grid(bpm: number | null, originFrame: number | null) {
      current = { ...current, bpm, originFrame };
      paint();
    },
    edit(next: Edit) {
      editing = next;
      zoomBpm = next?.kind === "grid" ? current.bpm : null;
      paint();
    },
    /** Look at this part of the track instead of the playhead. */
    centre(fraction: number | null) {
      centreAt = fraction;
    },
    view(): View {
      return { origin: viewOrigin, span: viewSpan };
    },
    /** The mark under `x`, in CSS pixels from the left. */
    markAt(x: number): CueMark | null {
      const tag = tagAt(visibleTags(canvas.clientWidth), x);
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
      if (detail) paint();
      else mark();
    },
    drop() {
      observer.disconnect();
    },
  };
}

type Projected = {
  bytes: Uint8Array;
  origin: number;
  span: number;
  start: number;
  end: number;
  sampleAt: number;
  sampleSpan: number;
};

export type SliceWindow = {
  start: number;
  end: number;
  origin: number;
  span: number;
  sampleAt: number;
  sampleSpan: number;
};

/** The picture is whole slices. A zoomed window stays centred on the playhead,
 * including when that puts part of the window before the first slice or after
 * the last. That side has no slices, so it draws empty. Within the picture the
 * window shifts by a fraction of a slice, so the wave slides instead of stepping.
 */
export function sliceWindow(count: number, origin: number, span: number): SliceWindow {
  if (count <= 0) {
    return { start: 0, end: 0, origin: 0, span: 1, sampleAt: 0, sampleSpan: 1 };
  }
  if (span >= 1 && origin === 0) {
    return { start: 0, end: count, origin: 0, span: 1, sampleAt: 0, sampleSpan: 1 };
  }
  const slices = Math.max(1, span * count);
  const exact = origin * count;
  const start = Math.max(0, Math.min(count, Math.floor(exact)));
  const end = Math.max(start, Math.min(count, Math.ceil(exact + slices - 1e-9)));
  const covered = end - start;
  if (covered <= 0) {
    const past = exact + slices <= 0;
    return {
      start,
      end,
      origin: exact / count,
      span: slices / count,
      sampleAt: past ? 1 : -1,
      sampleSpan: 0,
    };
  }
  return {
    start,
    end,
    origin: exact / count,
    span: slices / count,
    sampleAt: (exact - start) / covered,
    sampleSpan: slices / covered,
  };
}

function visibleSpan(wave: Wave, beats: number, zoomBpm: number | null): number {
  const duration = wave.durationFrames ?? 0;
  const rate = wave.sampleRate ?? 0;
  if (duration <= 0 || rate <= 0) return 1;
  const bpm = zoomBpm ?? wave.bpm;
  const seconds =
    bpm != null && bpm > 0 ? (beats * 60) / bpm : (DETAIL_SECONDS * beats) / DETAIL_BEATS;
  return Math.min(1, (seconds * rate) / duration);
}

function projectWindow(
  peak: Uint8Array,
  body: Uint8Array,
  width: number,
  origin: number,
  span: number,
): Projected {
  const columns = new Uint8Array(Math.max(1, width) * 2);
  const count = peak.length;
  if (count === 0 || width === 0) {
    return { bytes: columns, origin: 0, span: 1, start: 0, end: 0, sampleAt: 0, sampleSpan: 1 };
  }
  const placed = sliceWindow(count, origin, span);
  const start = placed.start;
  const end = placed.end;
  const used = end - start;
  if (used <= 0) {
    return {
      bytes: columns,
      origin: placed.origin,
      span: placed.span,
      start,
      end,
      sampleAt: placed.sampleAt,
      sampleSpan: placed.sampleSpan,
    };
  }
  for (let x = 0; x < width; x++) {
    const from = start + Math.floor((x * used) / width);
    const to = Math.max(from + 1, start + Math.floor(((x + 1) * used) / width));
    let maxPeak = 0;
    let power = 0;
    let seen = 0;
    for (let index = from; index < to && index < count; index++) {
      maxPeak = Math.max(maxPeak, peak[index]);
      const level = body[index] / 255;
      power += level * level;
      seen += 1;
    }
    const rms = seen > 0 ? Math.sqrt(power / seen) : 0;
    columns[x * 2] = Math.round(rms * 255);
    columns[x * 2 + 1] = maxPeak;
  }
  return {
    bytes: columns,
    origin: placed.origin,
    span: placed.span,
    start,
    end,
    sampleAt: placed.sampleAt,
    sampleSpan: placed.sampleSpan,
  };
}

function readWaveform(bytes: Uint8Array): { peak: Uint8Array; body: Uint8Array } {
  const magic =
    bytes.length >= 12 &&
    bytes[0] === 0x44 &&
    bytes[1] === 0x4a &&
    bytes[2] === 0x57 &&
    bytes[3] === 0x31;
  if (!magic) {
    return { peak: bytes, body: new Uint8Array(bytes.length) };
  }
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const count = view.getUint32(8, true);
  if (12 + count * 2 !== bytes.length) {
    return { peak: bytes, body: new Uint8Array(bytes.length) };
  }
  const peak = new Uint8Array(count);
  const body = new Uint8Array(count);
  for (let index = 0; index < count; index++) {
    peak[index] = bytes[12 + index * 2];
    body[index] = bytes[12 + index * 2 + 1];
  }
  return { peak, body };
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
