import { drawnAt, follow, type Motion } from "./motion.ts";

function sample(patch: Partial<Motion> & Pick<Motion, "position" | "speed" | "receivedAt">): Motion {
  return {
    loopStart: null,
    loopEnd: null,
    duration: 1_000_000,
    ...patch,
  };
}

function check(name: string, ok: boolean) {
  if (!ok) throw new Error(name);
}

const opening = follow(null, sample({ position: 1_000, speed: 48_000, receivedAt: 0 }));
const secondAt = 80;
const secondPos = 1_000 + 48_000 * (secondAt / 1000);
const closing = follow(opening, sample({ position: secondPos, speed: 48_000, receivedAt: secondAt }));
const between = drawnAt(opening, 40);
check(
  "the drawn frame advances between two live messages",
  between > drawnAt(opening, 0) && between < secondPos && between < drawnAt(opening, secondAt),
);
check("the second message continues that motion", Math.abs(drawnAt(closing, secondAt) - secondPos) < 1e-6);
check(
  "the advance is the last speed",
  Math.abs(between - (1_000 + 48_000 * 0.04)) < 1e-6,
);

const reported = between + 400;
const caught = follow(opening, sample({ position: reported, speed: 48_000, receivedAt: 40 }));
check("a new message does not snap the drawn frame", Math.abs(drawnAt(caught, 40) - between) < 1e-6);
const eased = drawnAt(caught, 70);
const uncorrected = drawnAt(opening, 70);
check("the gap starts closing after the message", eased > uncorrected && eased < reported + 48_000 * 0.03);

const behind = follow(opening, sample({ position: between - 300, speed: 48_000, receivedAt: 40 }));
check("a late report does not snap backward", Math.abs(drawnAt(behind, 40) - between) < 1e-6);
check("a late report eases back without a jump", drawnAt(behind, 70) < uncorrected);

const seek = follow(caught, sample({ position: 80_000, speed: 48_000, receivedAt: 70 }));
check("a seek lands at once", Math.abs(drawnAt(seek, 70) - 80_000) < 1e-6);

const held = drawnAt(opening, 500);
check(
  "a late message stops the guess at a tenth of a second",
  Math.abs(held - drawnAt(opening, 100)) < 1e-6,
);

const paused = follow(null, sample({ position: 2_000, speed: 0, receivedAt: 0 }));
check("a paused deck stays put", drawnAt(paused, 80) === 2_000);

const looped = follow(
  null,
  sample({
    position: 900,
    speed: 10_000,
    receivedAt: 0,
    loopStart: 0,
    loopEnd: 1_000,
  }),
);
const wrapped = drawnAt(looped, 20);
check("a loop wraps the drawn frame", wrapped > 50 && wrapped < 200);
const around = follow(
  looped,
  sample({
    position: wrapped,
    speed: 10_000,
    receivedAt: 20,
    loopStart: 0,
    loopEnd: 1_000,
  }),
);
check("a wrapped message does not throw the frame back", Math.abs(drawnAt(around, 20) - wrapped) < 1e-6);

const repeated = follow(caught, sample({ position: reported, speed: 48_000, receivedAt: 40 }));
check(
  "hearing the same message again does not jump",
  Math.abs(drawnAt(repeated, 40) - drawnAt(caught, 40)) < 1e-6 &&
    Math.abs(drawnAt(repeated, 70) - drawnAt(caught, 70)) < 1e-6,
);
