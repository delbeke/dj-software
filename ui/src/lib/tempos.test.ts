import { place } from "./strip.ts";
import { beatAt, frameOf, lineAt, MAX_RUNS, stretchOf, visibleRuns, type Stretch } from "./tempos.ts";

function check(name: string, ok: boolean) {
  if (!ok) throw new Error(name);
}
const near = (a: number, b: number) => Math.abs(a - b) < 1e-6;

const rate = 48_000;
// 32 beats at 120 BPM from frame 1000, and then 100 BPM.
const change = 1_000 + 32 * 24_000;
const tempos: Stretch[] = [
  { start: 1_000, beat: 0, period: 24_000 },
  { start: change, beat: 32, period: 28_800 },
];
check("the tempo of the place", lineAt(tempos, rate, change - 1).bpm === 120 && lineAt(tempos, rate, change).bpm === 100);
check("bars count on", place(lineAt(tempos, rate, change), rate, change + 4 * 28_800).name === "10.1");
check("a beat and back", near(frameOf(tempos, beatAt(tempos, change + 5_000)), change + 5_000));
check("a loop over the change", near(frameOf(tempos, beatAt(tempos, change - 48_000) + 4), change + 57_600));
check("before the first beat", near(beatAt(tempos, 1_000 - 24_000), -1));
check("one tempo is one stretch", near(frameOf([stretchOf({ bpm: 120, origin: 7 }, rate)], 8), 7 + 8 * 24_000));

const duration = 2_000_000;
const runs = visibleRuns(tempos, duration, 0.25, 0.5);
check("both tempos in the window", runs.length === 2 && runs[0].from < 0);
check("the second starts on its beat", near(runs[1].from, (change / duration - 0.25) / 0.5));
check("its beats are counted from beat 0", near((runs[1].from - runs[1].origin) / runs[1].every, 32));
check("only what is visible", visibleRuns(tempos, duration, 0, 0.1).length === 1 && visibleRuns(tempos, duration, 0.8, 0.1).length === 1);
check("before the track", visibleRuns(tempos, duration, -0.2, 0.1).length === 1);
check("no beats", visibleRuns([], duration, 0, 1).length === 0);

const drifting: Stretch[] = [];
for (let index = 0, start = 0; index < 150; index++) {
  const period = 24_000 * (1 + 0.02 * Math.sin(index / 5));
  drifting.push({ start, beat: index * 4, period });
  start += 4 * period;
}
const whole = drifting[149].start * 1.01;
const all = visibleRuns(drifting, whole, 0, 1);
check("never more than the shader takes", all.length <= MAX_RUNS && all.length > MAX_RUNS / 2);
check("and still on the beat", all.every((run, index) => index === 0 || near((run.from - run.origin) / run.every % 4 % 1, 0) || Math.abs(((run.from - run.origin) / run.every) % 1) > 1 - 1e-6));
