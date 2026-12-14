import type { DeckLive } from "./api.ts";
import { isHotLoop, liveLoop, loopKey, NO_LOOP, sliceWindow } from "./waveform.ts";

function check(name: string, ok: boolean) {
  if (!ok) throw new Error(name);
}

function centre(count: number, origin: number, span: number): number {
  const window = sliceWindow(count, origin, span);
  const covered = window.end - window.start;
  const slice =
    window.start + (window.sampleAt + 0.5 * window.sampleSpan) * covered;
  return slice / count;
}

const count = 2_000;
const span = 0.25;
const play = 0.4;
const origin = play - span / 2;
check(
  "the zoomed wave stays centred on the playhead",
  Math.abs(centre(count, origin, span) - play) < 1e-6,
);

const step = 1.5 / count;
check(
  "crossing a slice does not pull the wave back",
  Math.abs(centre(count, origin + step, span) - (play + step)) < 1e-6,
);

check(
  "at the start the needle stays centred and the left side is outside the picture",
  Math.abs(centre(count, 0 - span / 2, span) - 0) < 1e-6 &&
    sliceWindow(count, 0 - span / 2, span).sampleAt < 0,
);

check(
  "at the end the needle stays centred and the right side runs past the picture",
  Math.abs(centre(count, 1 - span / 2, span) - 1) < 1e-6 &&
    sliceWindow(count, 1 - span / 2, span).sampleAt +
      sliceWindow(count, 1 - span / 2, span).sampleSpan >
      1,
);

const whole = sliceWindow(count, 0, 1);
check(
  "the overview stays the whole track",
  whole.start === 0 &&
    whole.end === count &&
    whole.sampleAt === 0 &&
    whole.sampleSpan === 1 &&
    whole.origin === 0 &&
    whole.span === 1,
);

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
