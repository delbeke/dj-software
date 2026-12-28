import type { DeckLive } from "./api.ts";
import { BAND_GAIN, column, isHotLoop, leadIn, liveLoop, loopKey, NO_LOOP, readWaveform, texelWindow } from "./waveform.ts";

function check(name: string, ok: boolean) {
  if (!ok) throw new Error(name);
}

const texels = 150_357;
const zoom = 0.025;
const place = (origin: number) => {
  const window = texelWindow(texels, origin, zoom);
  return window.at + window.part + window.span / 2;
};
check("the zoomed wave is centred on the playhead", Math.abs(place(0.4 - zoom / 2) - 0.4 * texels) < 1e-6);
check(
  "a move of a part of a slice moves the wave by that part",
  [0.1, 0.5, 1.3].every((slices) => Math.abs(place(0.4 + slices / texels) - place(0.4) - slices) < 1e-6),
);
const early = texelWindow(texels, -zoom / 2, zoom);
check("before the start the window begins outside the picture", early.at < 0 && early.part >= 0 && early.part < 1);
const late = texelWindow(texels, 1 - zoom / 2, zoom);
check("after the end it runs past the picture", late.at + late.part + late.span > texels);
const whole = texelWindow(texels, 0, 1);
check("the overview is the whole track", whole.at === 0 && whole.part === 0 && whole.span === texels);

function deckWith(fields: Partial<DeckLive>): DeckLive {
  return {
    trackId: 7,
    position: 0,
    speed: 0,
    playing: false,
    sampleRate: 48_000,
    duration: 480_000,
    loopStart: null,
    loopEnd: null,
    slipPosition: null,
    firingCue: null,
    ...fields,
  };
}

const looping = liveLoop(deckWith({ loopStart: 24_000, loopEnd: 48_000 }), 7);
check(
  "the deck's loop is drawn for its own track",
  looping.active?.startFrame === 24_000 && looping.active?.endFrame === 48_000,
);
check(
  "another track on the deck draws no loop",
  liveLoop(deckWith({ loopStart: 24_000, loopEnd: 48_000 }), 8) === NO_LOOP,
);
check("a deck with no state draws no loop", liveLoop(null, 7) === NO_LOOP);
const waiting = liveLoop(deckWith({ loopIn: 24_000 }), 7);
check("a loop in waits for its out", waiting.active === null && waiting.pending === 24_000);
check(
  "an older host without loopIn draws no waiting in point",
  liveLoop(deckWith({}), 7).pending === null,
);
check(
  "the key changes when the loop moves and stays when it does not",
  loopKey(looping) === loopKey(liveLoop(deckWith({ loopStart: 24_000, loopEnd: 48_000 }), 7)) &&
    loopKey(looping) !== loopKey(liveLoop(deckWith({ loopStart: 24_000, loopEnd: 36_000 }), 7)) &&
    loopKey(waiting) !== loopKey(NO_LOOP),
);

check("a pad with an out point holds a loop", isHotLoop({ kind: "hot", slot: 0, frame: 10, endFrame: 20 }));
check("a plain pad is not a loop", !isHotLoop({ kind: "hot", slot: 0, frame: 10 }));
check(
  "a backward out point draws a plain pad",
  !isHotLoop({ kind: "hot", slot: 0, frame: 10, endFrame: 10 }),
);
check(
  "only a pad holds a loop",
  !isHotLoop({ kind: "memory", slot: 0, frame: 10, endFrame: 20 }),
);

/** A stored picture: `magic`, then `slices` rows of `row`. */
function picture(magic: string, row: number[], slices: number): Uint8Array {
  const bytes = new Uint8Array(12 + row.length * slices);
  bytes.set([...magic].map((letter) => letter.charCodeAt(0)));
  const view = new DataView(bytes.buffer);
  view.setUint32(4, 200, true);
  view.setUint32(8, slices, true);
  for (let index = 0; index < slices; index++) bytes.set(row, 12 + index * row.length);
  return bytes;
}

const banded = readWaveform(picture("DJW2", [250, 90, 160, 110, 80], 3));
check(
  "a banded picture keeps each band apart",
  banded.bands !== null &&
    banded.peak[2] === 250 &&
    banded.body[2] === 90 &&
    banded.bands.low[2] === 160 &&
    banded.bands.mid[2] === 110 &&
    banded.bands.high[2] === 80,
);
const older = readWaveform(picture("DJW1", [250, 90], 3));
check("a picture from before the bands is drawn without them", older.bands === null && older.body[1] === 90);
check(
  "a picture whose length does not match is drawn as peaks",
  readWaveform(picture("DJW2", [1, 2, 3, 4, 5], 3).subarray(0, 20)).bands === null,
);

// Stored 160 is an amplitude of (160/255)^2, about 0.39; the low trim lifts it.
const [low, mid, high, peak] = column(banded, 0, 3);
check(
  "a column draws each band at its amplitude with its trim, and the loudest peak",
  Math.abs(low - Math.round((160 / 255) ** 2 * BAND_GAIN.low * 255)) <= 1 &&
    Math.abs(mid - Math.round((110 / 255) ** 2 * BAND_GAIN.mid * 255)) <= 1 &&
    Math.abs(high - Math.round((80 / 255) ** 2 * BAND_GAIN.high * 255)) <= 1 &&
    peak === 250,
);
const loudLow = readWaveform(picture("DJW2", [255, 255, 255, 0, 0], 1));
check("a band that the trim lifts past the top stops at full height", column(loudLow, 0, 1)[0] === 255);
const quietThenLoud = readWaveform(
  new Uint8Array([...picture("DJW2", [10, 0, 0, 0, 0], 2).subarray(0, 17), 200, 0, 160, 0, 0]),
);
// The loud slice alone would be (160/255)^2 * trim; with a silent one beside
// it the column is that over the square root of two.
check(
  "a column over a quiet and a loud slice is their RMS, not the loud one",
  Math.abs(column(quietThenLoud, 0, 2)[0] - Math.round(((160 / 255) ** 2 * BAND_GAIN.low * 255) / Math.SQRT2)) <= 1,
);

// The zoomed window shows 0.4 to 0.6 with the playhead at its centre.
const seen = { origin: 0.4, span: 0.2 };
const near = leadIn(0.5, 0.55, seen);
check("the line runs from the playhead to the cue", near?.from.toFixed(6) === "0.500000" && near.to.toFixed(6) === "0.750000");
check("a cue past the window takes the line to the edge", leadIn(0.5, 0.9, seen)?.to === 1);
check(
  "no line without an armed cue, with one behind, or without a track",
  [leadIn(0.5, -1, seen), leadIn(0.5, 0.45, seen), leadIn(-1, 0.5, seen)].every((line) => line === null),
);
