import type { CueMark, LoopMark } from "./api";

export type Wave = {
  peaks: Uint8Array;
  durationFrames: number | null;
  sampleRate: number | null;
  bpm: number | null;
  originFrame: number | null;
  cues: CueMark[];
  loops: LoopMark[];
};

const MAX_CUES = 24;
const MAX_LOOPS = 4;

const VERT = `#version 300 es
layout(location = 0) in vec2 position;
out vec2 uv;
void main() {
  uv = position * 0.5 + 0.5;
  gl_Position = vec4(position, 0.0, 1.0);
}`;

const FRAG = `#version 300 es
precision highp float;
in vec2 uv;
out vec4 color;
uniform sampler2D wave;
uniform float beatOrigin;
uniform float beatEvery;
uniform float cueAt[24];
uniform float cueKind[24];
uniform int cueCount;
uniform float loopStart[4];
uniform float loopEnd[4];
uniform int loopCount;
uniform float playhead;

void main() {
  vec2 level = texture(wave, vec2(uv.x, 0.5)).rg;
  float body = level.r;
  float peak = max(level.g, body);
  float dist = abs(uv.y - 0.5) * 2.0;
  float aa = max(fwidth(dist), 0.004);
  vec3 bg = vec3(0.071, 0.078, 0.102);
  vec3 peakColor = vec3(0.80, 0.86, 0.92);
  vec3 bodyColor = vec3(0.38, 0.52, 0.66);
  float peakAmt = smoothstep(peak + aa, peak - aa, dist);
  float bodyAmt = smoothstep(body + aa, body - aa, dist);
  vec3 shade = mix(bg, peakColor, peakAmt);
  shade = mix(shade, bodyColor, bodyAmt);
  for (int i = 0; i < 4; i++) {
    if (i >= loopCount) break;
    if (uv.x >= loopStart[i] && uv.x <= loopEnd[i]) {
      shade += vec3(0.05, 0.06, 0.03);
    }
  }
  if (beatEvery > 0.0) {
    float along = (uv.x - beatOrigin) / beatEvery;
    float nearest = abs(fract(along) - 0.5);
    nearest = (0.5 - nearest) * beatEvery;
    float line = smoothstep(0.0016, 0.0, nearest);
    shade = mix(shade, vec3(1.0), line * 0.18);
  }
  for (int i = 0; i < 24; i++) {
    if (i >= cueCount) break;
    float cueDist = abs(uv.x - cueAt[i]);
    float line = smoothstep(0.0014, 0.0, cueDist);
    vec3 mark = vec3(0.95, 0.76, 0.32);
    if (cueKind[i] > 1.5) mark = vec3(0.55, 0.58, 0.64);
    else if (cueKind[i] > 0.5) mark = vec3(0.49, 0.71, 1.0);
    shade = mix(shade, mark, line);
  }
  if (playhead >= 0.0) {
    float x = clamp(playhead, 0.002, 0.998);
    float head = abs(uv.x - x);
    float needle = smoothstep(0.0035, 0.0, head);
    shade = mix(shade, vec3(1.0, 0.42, 0.18), needle);
  }
  color = vec4(shade, 1.0);
}`;

export function attachWaveform(canvas: HTMLCanvasElement) {
  const context = canvas.getContext("webgl2", { alpha: false, antialias: false });
  if (!context) {
    return { draw(_wave: Wave) {}, head(_fraction: number) {}, drop() {} };
  }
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
    const columns = project(current.peaks, width);
    gl.texImage2D(gl.TEXTURE_2D, 0, gl.RG8, width, 1, 0, gl.RG, gl.UNSIGNED_BYTE, columns);
    const duration = current.durationFrames ?? 0;
    const rate = current.sampleRate ?? 0;
    const beatEvery =
      duration > 0 && rate > 0 && current.bpm && current.bpm > 0
        ? (rate * 60) / current.bpm / duration
        : 0;
    const origin = duration > 0 && current.originFrame != null ? current.originFrame / duration : 0;
    gl.uniform1f(gl.getUniformLocation(program, "beatOrigin"), origin);
    gl.uniform1f(gl.getUniformLocation(program, "beatEvery"), beatEvery);
    const cueAt = new Float32Array(MAX_CUES);
    const cueKind = new Float32Array(MAX_CUES);
    let cueCount = 0;
    if (duration > 0) {
      for (const cue of current.cues) {
        if (cueCount >= MAX_CUES) break;
        cueAt[cueCount] = cue.frame / duration;
        cueKind[cueCount] = cue.kind === "main" ? 0 : cue.kind === "hot" ? 1 : 2;
        cueCount += 1;
      }
    }
    gl.uniform1fv(gl.getUniformLocation(program, "cueAt"), cueAt);
    gl.uniform1fv(gl.getUniformLocation(program, "cueKind"), cueKind);
    gl.uniform1i(gl.getUniformLocation(program, "cueCount"), cueCount);
    const loopStart = new Float32Array(MAX_LOOPS);
    const loopEnd = new Float32Array(MAX_LOOPS);
    let loopCount = 0;
    if (duration > 0) {
      for (const loop of current.loops) {
        if (loopCount >= MAX_LOOPS) break;
        loopStart[loopCount] = loop.startFrame / duration;
        loopEnd[loopCount] = loop.endFrame / duration;
        loopCount += 1;
      }
    }
    gl.uniform1fv(gl.getUniformLocation(program, "loopStart"), loopStart);
    gl.uniform1fv(gl.getUniformLocation(program, "loopEnd"), loopEnd);
    gl.uniform1i(gl.getUniformLocation(program, "loopCount"), loopCount);
    gl.uniform1i(gl.getUniformLocation(program, "wave"), 0);
    gl.uniform1f(gl.getUniformLocation(program, "playhead"), playAt);
    gl.drawArrays(gl.TRIANGLES, 0, 3);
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
    gl.uniform1f(gl.getUniformLocation(program, "playhead"), playAt);
    gl.drawArrays(gl.TRIANGLES, 0, 3);
  }

  return {
    draw(wave: Wave) {
      current = wave;
      paint();
    },
    head(fraction: number) {
      playAt = fraction;
      mark();
    },
    drop() {
      observer.disconnect();
    },
  };
}

function project(bytes: Uint8Array, width: number): Uint8Array {
  const { peak, body } = readWaveform(bytes);
  const columns = new Uint8Array(width * 2);
  const count = peak.length;
  if (count === 0 || width === 0) return columns;
  for (let x = 0; x < width; x++) {
    const start = Math.floor((x * count) / width);
    const end = Math.max(start + 1, Math.floor(((x + 1) * count) / width));
    let maxPeak = 0;
    let power = 0;
    let seen = 0;
    for (let index = start; index < end && index < count; index++) {
      maxPeak = Math.max(maxPeak, peak[index]);
      const level = body[index] / 255;
      power += level * level;
      seen += 1;
    }
    const rms = seen > 0 ? Math.sqrt(power / seen) : 0;
    columns[x * 2] = Math.round(rms * 255);
    columns[x * 2 + 1] = maxPeak;
  }
  return columns;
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
