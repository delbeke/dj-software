import { drawnAt, follow, type Glide, HostClock, type Motion } from "./motion.ts";

function sample(patch: Partial<Motion> & Pick<Motion, "position" | "speed" | "at">): Motion {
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

const near = (a: number, b: number) => Math.abs(a - b) < 1e-6;

const opening = follow(null, sample({ position: 1_000, speed: 48_000, at: 0 }), 5);
check("the drawn frame moves at the last speed", near(drawnAt(opening, 40), 1_000 + 48_000 * 0.04));
check("a report counts from its own moment, not from when it came", near(drawnAt(opening, 5), 1_000 + 48_000 * 0.005));

const onTime = follow(opening, sample({ position: 1_000 + 48_000 * 0.08, speed: 48_000, at: 80 }), 97);
check("a late message on the same line changes nothing", near(drawnAt(onTime, 120), drawnAt(opening, 120)));
check("a video frame from before the message is not drawn ahead", near(drawnAt(onTime, 90), drawnAt(opening, 90)));

const between = drawnAt(opening, 40);
const caught = follow(opening, sample({ position: between + 400, speed: 48_000, at: 40 }), 40);
check("a new message does not snap the drawn frame", near(drawnAt(caught, 40), between));
const eased = drawnAt(caught, 70);
const uncorrected = drawnAt(opening, 70);
check("the gap starts closing after the message", eased > uncorrected && eased < uncorrected + 400);
check("the gap is gone after a moment", Math.abs(drawnAt(caught, 300) - uncorrected - 48_000 * 0.23 - 400) < 5);
const behind = follow(opening, sample({ position: between - 300, speed: 48_000, at: 40 }), 40);
check("a deck that fell back does not snap", near(drawnAt(behind, 40), between) && drawnAt(behind, 70) < uncorrected);

const seek = follow(caught, sample({ position: 80_000, speed: 48_000, at: 70 }), 70);
check("a seek lands at once", near(drawnAt(seek, 70), 80_000));
check("without messages the guess stops", near(drawnAt(opening, 900), drawnAt(opening, 300)));
const paused = follow(null, sample({ position: 2_000, speed: 0, at: 0 }), 0);
check("a paused deck stays put", drawnAt(paused, 80) === 2_000);

const loop = { speed: 10_000, loopStart: 0, loopEnd: 1_000 };
const looped = follow(null, sample({ ...loop, position: 900, at: 0 }), 0);
check("a loop wraps the drawn frame", near(drawnAt(looped, 20), 100));
const around = follow(looped, sample({ ...loop, position: 10, at: 10 }), 9.5);
check("a small gap over the end of a loop stays small", near(drawnAt(around, 9.5), 995) && Math.abs(drawnAt(around, 12) - 30) < 11);

const repeated = follow(caught, sample({ position: between + 400, speed: 48_000, at: 40 }), 55);
check("hearing the same message again does not jump", near(drawnAt(repeated, 55), drawnAt(caught, 55)));

// Buffers of 10 ms that come up to a millisecond early or late, messages that
// take up to 9 ms, and a page that began to count at another moment.
let seed = 1;
const random = () => (seed = (seed * 16_807) % 2_147_483_647) / 2_147_483_647;
const clock = new HostClock();
let glide: Glide | null = null;
let last: number | null = null;
let worst = 0;
let heard = 0;
for (let frame = 0; frame < 1_200; frame += 1) {
  const now = 5_000 + (frame * 1000) / 60;
  for (; heard * 16.9 + 9 < now - 5_000; heard += 1) {
    const sent = heard * 16.9;
    const buffer = Math.floor(sent / 10);
    const at = clock.local(buffer * 10 + (random() - 0.5) * 2, sent, 5_000 + sent + random() * 9);
    glide = follow(glide, sample({ position: buffer * 480, speed: 48_000, at, duration: 1e9 }), now);
  }
  if (!glide) continue;
  const drawn = drawnAt(glide, now);
  if (last != null && frame > 120) worst = Math.max(worst, Math.abs((drawn - last) / 800 - 1));
  last = drawn;
}
check(`every video frame moves as far as the last, within 2%, not ${(worst * 100).toFixed(1)}%`, worst < 0.02);

const restarted = new HostClock();
restarted.local(9_000, 9_000, 10_000);
check("a host that starts again gets a new clock", restarted.local(20, 25, 11_000) === 10_995);
