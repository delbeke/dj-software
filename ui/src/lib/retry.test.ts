import { keepReading, WAITS } from "./retry.ts";

function check(name: string, ok: boolean) {
  if (!ok) throw new Error(name);
}

/** Fails `drops` times, then answers. */
function dropping(drops: number) {
  let asked = 0;
  return {
    read: async () => {
      asked += 1;
      if (asked <= drops) throw new Error("dropped");
      return "track";
    },
    asked: () => asked,
  };
}

const waits: number[] = [];
const failures: number[] = [];
const wait = async (ms: number) => void waits.push(ms);
const failed = (tries: number) => void failures.push(tries);

const fine = dropping(0);
check("a read that works is asked once", (await keepReading(fine.read, () => true, failed, wait)) === "track" && fine.asked() === 1);
check("and waits for nothing", waits.length === 0 && failures.length === 0);

const once = dropping(1);
check("one dropped request recovers", (await keepReading(once.read, () => true, failed, wait)) === "track" && once.asked() === 2);
check("after the first wait", waits.join() === String(WAITS[0]) && failures.join() === "1");

waits.length = 0;
const often = dropping(7);
check("it keeps trying", (await keepReading(often.read, () => true, failed, wait)) === "track");
check("the last wait repeats", waits.join() === [...WAITS, 4000, 4000].join());

let on = true;
const gone = dropping(100);
const left = await keepReading(gone.read, () => on, failed, async () => void (on = false));
check("another track on the deck ends it", left === null && gone.asked() === 1);

on = true;
const late = await keepReading(async () => ((on = false), "old"), () => on, failed, wait);
check("an answer that is no longer wanted is dropped", late === null);
console.log("retry ok");
