import { sliceWindow } from "./waveform.ts";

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
