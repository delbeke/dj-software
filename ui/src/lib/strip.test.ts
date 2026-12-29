import {
  beatsName, faderGap, limiterBox, moment, moved, nextRange, outOfLine, place, sameMark, settled, signed, soundBox, tappedBpm, typedBpm,
} from "./strip.ts";

function check(name: string, ok: boolean) {
  if (!ok) throw new Error(name);
}

check("signs", signed(1.25, 2) === "+1.25" && signed(-0.5, 2) === "−0.50" && signed(-0.004, 2) === "0.00");
check("loop lengths", beatsName(4) === "4" && beatsName(1 / 32) === "1/32" && beatsName(3.98) === "3.98" && beatsName(3) === "3");
check("a moment rounds into the next minute", moment(59.9996, 3) === "1:00.000" && moment(0.412, 3) === "0:00.412");

const grid = { bpm: 120, origin: 1_000 };
const rate = 48_000;
check("beat 1", place(grid, rate, 1_000).name === "1.1");
check("the next bar", place(grid, rate, 1_000 + 24_000 * 4).name === "2.1");
check("past a beat", place(grid, rate, 25_480).name === "1.2" && place(grid, rate, 25_480).off === 480);
check("before the first bar", place(grid, rate, 1_000 - 24_000).name === "0.4");
check("a grid stays in the track", settled({ bpm: 120, origin: -10 }, rate).origin === 95_990);
check("a grid in the track stays put", settled(grid, rate) === grid);

const loop = { kind: "hot", slot: 1, frame: 100, endFrame: 300 } as const;
check("a loop moves whole", moved(loop, 50, 1_000).endFrame === 350);
check("a loop stops at the end", moved(loop, 5_000, 1_000).frame === 800);
check("a mark stops at the start", moved(loop, -500, 1_000).frame === 0);
check("a plain cue gains no end", moved({ kind: "main", slot: null, frame: 5 }, 1, 10).endFrame === undefined);
check("marks compare by kind and slot", sameMark({ kind: "hot", slot: 2 }, { kind: "hot", slot: 2 }) && !sameMark({ kind: "hot", slot: 2 }, { kind: "memory", slot: 2 }));

check("the fader is in line", !outOfLine(1.04, 0.5, 0.08) && Math.abs(faderGap(1.04, 0.5, 0.08)) < 1e-9);
check("sync leaves it behind", outOfLine(1.016, 0, 0.08) && Math.abs(faderGap(1.016, 0, 0.08) - 1.6) < 1e-9);
check("another range leaves it behind", outOfLine(1.04, 0.5, 0.16));
check("ranges step", nextRange(0.08, 1) === 0.1 && nextRange(0.08, -1) === 0.06 && nextRange(0.5, 1) === null);
check("a range from a map steps into the list", nextRange(0.12, 1) === 0.16 && nextRange(0.12, -1) === 0.1);
check("taps give the recorded tempo", Math.abs(tappedBpm([0, 500, 1_000, 1_500], 1) - 120) < 1e-9 && Math.abs(tappedBpm([0, 500], 1.5) - 80) < 1e-9);
check("typed", typedBpm(" 127,98 ") === 127.98 && typedBpm("") === null && typedBpm("12") === null && typedBpm("x") === null);

check("effect lengths", beatsName(0.0625) === "1/16" && beatsName(0.75) === "3/4" && beatsName(16) === "16");

check("the limiter's box is orange, then green for five seconds, then fades", [0, 999, 1_000, 5_999, 6_000, 6_199, 6_200, Infinity].map(limiterBox).join() === "warn,warn,good,good,leaving,leaving,,");

check("the sound's box is red after a late buffer, orange at a high load, and else not there", [[0, 0], [9_999, Infinity], [10_000, 1_999], [Infinity, 2_000]].map(([late, high]) => soundBox(late, high)).join() === "alarm,alarm,warn,");

console.log("strip ok");
