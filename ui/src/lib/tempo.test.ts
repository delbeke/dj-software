import { heardBpm, tempoPercent } from "./tempo.ts";

function check(name: string, ok: boolean) {
  if (!ok) throw new Error(name);
}

check("unity is 0.00%", tempoPercent(1) === "0.00%");
check("faster has a plus", tempoPercent(1.0125) === "+1.25%");
check("slower has a minus sign", tempoPercent(0.92) === "−8.00%");
check("a hair off unity rounds to 0.00%", tempoPercent(0.99999) === "0.00%");
check("not a number reads as unity", tempoPercent(Number.NaN) === "0.00%");
check("bpm follows the fader", Math.abs((heardBpm(128, 1.02) ?? 0) - 130.56) < 1e-9);
check("no grid, no bpm", heardBpm(null, 1.02) === null);

console.log("tempo ok");
