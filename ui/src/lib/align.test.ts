import { type Lane, laneOf, PAST, sharedView, Timeline } from "./align.ts";

function check(name: string, ok: boolean) {
  if (!ok) throw new Error(name);
}

const near = (a: number, b: number) => Math.abs(a - b) < 1e-9;
const lane = (position: number, length: number): Lane => ({ position, length });
/** Where a second of the track lands, 0 at the left edge and 1 at the right. */
const at = (seconds: number, index: number, lanes: (Lane | null)[]) => {
  const view = sharedView(index, lanes);
  return (seconds / (lanes[index] as Lane).length - view.origin) / view.span;
};

const still = (index: number, before: Lane[], after: Lane[]) => near(at(0, index, before), at(0, index, after));

const alone = [lane(0, 300), null];
check("a track begins at the left edge and fits", near(at(0, 0, alone), 0) && at(300, 0, alone) <= 1);
check("a track alone never scrolls", [1, 150, 300].every((now) => near(at(0, 0, [lane(now, 300), null]), 0)));
const empty = sharedView(1, alone);
check("an empty deck has a plain view", empty.origin === 0 && empty.span === 1);

const early = [lane(100, 400), lane(0, 300)];
check("nothing scrolls while the next track fits", near(at(0, 0, early), 0) && near(at(300, 1, early), at(400, 0, early)));
check("the next track begins at the playhead of the playing one", near(at(0, 1, early), at(100, 0, early)));
const waiting = [lane(200, 400), lane(0, 300)];
check("also once the playing one scrolls", near(at(0, 1, waiting), at(200, 0, waiting)));
check("the played part leaves once the next track needs the room", at(0, 0, waiting) < 0 && near(at(300, 1, waiting), 1));
check("a minute is as wide on both", near(at(260, 0, waiting) - at(200, 0, waiting), at(60, 1, waiting) - at(0, 1, waiting)));

const late = [lane(399, 400), lane(0, 400)];
check("the next track is whole, also late in the playing one", near(at(400, 1, late), 1));
check("some of the past stays in view", near(at(399, 0, late), PAST));
check("the scale does not change while a track plays", near(sharedView(0, late).span, sharedView(0, waiting).span));

const cued = [lane(200, 400), lane(30, 300)];
check("a track that waits on a cue lines up from that cue", near(at(30, 1, cued), at(200, 0, cued)));
check("and its intro lies before the playhead", at(0, 1, cued) < at(200, 0, cued));

const mixing = [lane(210, 400), lane(10, 300)];
const later = [lane(300, 400), lane(100, 300)];
check("a mix keeps its offset", near(at(210, 0, mixing), at(10, 1, mixing)));
check("a mix stands still", still(0, mixing, later) && still(1, mixing, later));
check("and the playheads move over it", at(300, 0, later) > at(210, 0, mixing));

const fast = laneOf(48_000 * 60, 48_000 * 120, 48_000, 1.2);
check("a faster track is shorter", fast != null && near(fast.length, 100) && near(fast.position, 50));
check("a track of unknown length has no lane", laneOf(0, 0, 48_000, 1) === null && laneOf(0, 100, 0, 1) === null);

const timeline = new Timeline();
check("empty decks have a playhead at the left", timeline.playhead() === 0);
timeline.place(0, lane(0, 400));
check("the decks share a scale", near(timeline.place(1, lane(0, 200)).span, 2 / (1 - PAST)));
timeline.place(0, lane(210, 400));
timeline.place(1, lane(10, 300));
check("one playhead for both", near(timeline.playhead(), at(210, 0, mixing)) && near(timeline.playhead(), at(10, 1, mixing)));
timeline.place(1, lane(0, 200));
timeline.place(0, null);
check("an unloaded track gives up the scale", near(timeline.place(1, lane(0, 200)).span, 1 / (1 - PAST)));
