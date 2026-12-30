import {
  addChoices,
  afterPlaying,
  alsoFound,
  alsoLimit,
  analyseChoices,
  analysisLine,
  camelotOrder,
  draggedRows,
  findPlaylists,
  folderHolds,
  moveKeys,
  nextSort,
  nextAfter,
  pinnedNodes,
  sortRows,
  stepPinned,
  timeLeft,
  totals,
  visibleTree,
  type NodeView,
  type Row,
} from "./model.ts";

function same(actual: unknown, expected: unknown, name = "") {
  const a = JSON.stringify(actual);
  const b = JSON.stringify(expected);
  if (a !== b) throw new Error(`${name} expected ${b}, got ${a}`);
}

function ok(value: boolean, name = "") {
  if (!value) throw new Error(`${name} failed`);
}

function node(id: number, parentId: number | null, name: string, kind: NodeView["kind"] = "playlist"): NodeView {
  return {
    id,
    parentId,
    kind,
    name,
    notes: "",
    colour: null,
    locked: false,
    pinned: null,
    query: null,
    tracks: 0,
    seconds: 0,
    played: 0,
  };
}

function row(id: number, extra: Partial<Row> = {}): Row {
  return {
    id,
    title: `T${id}`,
    artist: "",
    album: "",
    genre: "",
    year: null,
    label: "",
    comment: "",
    rating: 0,
    colour: null,
    musicalKey: null,
    bpm: null,
    durationSeconds: 60,
    played: false,
    playCount: 0,
    lastPlayedMs: null,
    addedMs: null,
    analysis: "done",
    missing: false,
    ...extra,
  };
}

const tree = [
  node(1, null, "Sets", "folder"),
  node(2, 1, "Club", "folder"),
  node(3, 2, "Friday warmup"),
  node(4, 1, "Saturday"),
  node(5, null, "Inbox"),
];

// A closed folder hides its children; an open one shows them one level deeper.
same(
  visibleTree(tree, new Set(), "").map((item) => item.node.id),
  [1, 5],
);
same(
  visibleTree(tree, new Set([1]), "").map((item) => [item.node.id, item.depth]),
  [
    [1, 0],
    [2, 1],
    [4, 1],
    [5, 0],
  ],
);

// A search keeps the folders above a match open and drops what does not match.
const found = visibleTree(tree, new Set(), "warm");
same(
  found.map((item) => item.node.id),
  [1, 2, 3],
);
same(found[2].match, [7, 11]);
same(found[0].match, null);

// Sorting keeps empty values last and ties in list order.
const rows = [row(1, { bpm: 128 }), row(2, { bpm: null }), row(3, { bpm: 120 }), row(4, { bpm: 128 })];
same(
  sortRows(rows, { column: "bpm", descending: false }).map((item) => item.id),
  [3, 1, 4, 2],
);
same(
  sortRows(rows, { column: "bpm", descending: true }).map((item) => item.id),
  [1, 4, 3, 2],
);
same(sortRows(rows, null).map((item) => item.id), [1, 2, 3, 4]);
same(nextSort(null, "bpm"), { column: "bpm", descending: false });
same(nextSort({ column: "bpm", descending: false }, "bpm"), { column: "bpm", descending: true });
same(nextSort({ column: "bpm", descending: true }, "bpm"), null);
ok((camelotOrder("2A") as number) < (camelotOrder("10A") as number));

// After a load the cursor skips what was played, is missing, or is on a deck.
const set = [row(1, { played: true }), row(2), row(3, { played: true }), row(4), row(5, { missing: true }), row(6)];
same(nextAfter(set, "t2", [2, null]), 3);
same(nextAfter(set, "t1", [null, null]), 1);
same(nextAfter(set, "t2", [2, 4]), 5, "the other deck's track is skipped");
same(nextAfter(set, "t6", [6, null]), null, "the last row stays");
same(nextAfter(set, "t9", [null, null]), null);

const sum = totals([row(1, { played: true }), row(2), row(3, { durationSeconds: null })]);
same(sum, { count: 3, seconds: 120, left: 2, leftSeconds: 60 });

// Dropping two rows below the row they were dropped on keeps them together.
same(moveKeys(["a", "b", "c", "d", "e"], ["a", "c"], 4), ["b", "d", "a", "c", "e"]);
same(moveKeys(["a", "b", "c"], ["c"], 0), ["c", "a", "b"]);

ok(folderHolds("C:\\Music\\New", "c:/music/new/a/b.mp3"));
ok(!folderHolds("C:\\Music\\New", "C:\\Music\\Newer\\b.mp3"));

// Pinned playlists come in the order they were pinned, and the knob goes round.
const pins = pinnedNodes([
  { ...node(1, null, "Warm"), pinned: 4 },
  node(2, null, "Not pinned"),
  { ...node(3, null, "Peak"), pinned: 1 },
  { ...node(4, null, "Crate", "folder"), pinned: 0 },
  { ...node(5, null, "Fresh", "smart"), pinned: 7 },
]);
same(pins.map((item) => item.id), [3, 1, 5]);
same(stepPinned(pins, 3, 1)?.id, 1);
same(stepPinned(pins, 5, 1)?.id, 3, "past the last");
same(stepPinned(pins, 3, -1)?.id, 5, "before the first");
same(stepPinned(pins, 1, 5)?.id, 3, "a fast turn");
same(stepPinned(pins, 2, 1)?.id, 3, "from outside, forward");
same(stepPinned(pins, null, -1)?.id, 5, "from outside, back");
same(stepPinned(pins, 2, 0), null);
same(stepPinned([], 3, 1), null);

// The collection part leaves out what the open list already shows.
const inList = [row(2), row(2, { entryId: 9 }), row(5)];
same(alsoLimit(inList, 3), 6, "two distinct tracks, the cap, and one to see more");
const also = alsoFound([row(1), row(2), row(3), row(4), row(5), row(6)], inList, 3);
same(also.rows.map((item) => item.id), [1, 3, 4]);
same(also.more, true);
same(alsoFound([row(1), row(2)], inList, 3), { rows: [row(1)], more: false });

const run = { done: 13, total: 60, failed: 0, trackId: 1, title: "Tell Me Why", leftSeconds: 361 };
same(analysisLine(run), { count: "Analysing 14 of 60", title: "Tell Me Why", rest: "about 6 min left" });
same(analysisLine({ ...run, failed: 2, leftSeconds: null })?.rest, "2 failed");
same(analysisLine({ ...run, done: 60 }), null, "a run that ended");
same(analysisLine({ ...run, held: true, trackId: null }), { count: "Analysis waits while a deck plays", title: "", rest: "47 left" });
same(analysisLine(null), null);
same([59, 90, 3600, 5000].map(timeLeft), ["less than a minute left", "about 2 min left", "about 1 h left", "about 1 h 23 min left"]);

const at = (id: number, analysis: Row["analysis"], missing = false): Row => ({ ...row(id), analysis, missing });
const offered = (...list: Row[]) => analyseChoices(list).map((item) => `${item.label}: ${item.rows.map((one) => one.id)}`);
same(offered(at(1, "done")), ["Reanalyse: 1"]);
same(offered(at(1, "needed")), ["Analyse: 1"]);
same(offered(at(1, "failed")), ["Analyse: 1"]);
same(offered(at(1, "queued")), ["Analyse next: 1"]);
same(offered(at(1, "running")), ["Analysing…: "]);
same(offered(at(1, "needed", true)), ["Analyse: "], "a missing file cannot be measured");
same(offered(at(1, "done"), at(2, "needed"), at(2, "needed"), at(3, "failed"), at(4, "done", true)), ["Analyse 2 missing: 2,3", "Reanalyse all 3: 1,2,3"]);

const dragList = [row(1), row(2), row(3)];
const dragIds = (from: Row, ...keys: string[]) => draggedRows(dragList, from, new Set(keys)).map((item) => item.id);
same(dragIds(dragList[0], "t2"), [1], "a row outside the selection goes alone");
same(dragIds(dragList[2], "t1", "t3"), [1, 3], "a selected row takes the selection");

const plays = (deck: number, trackId: number, playlistId: number, entryId: number | null) => ({ deck, trackId, playlistId, entryId });
const listed = [row(1, { entryId: 11 }), row(2, { entryId: 12 }), row(1, { entryId: 13 }), row(3, { entryId: 14 })];
same(afterPlaying(listed, [plays(0, 1, 5, 13)], 5), 3, "the entry that was loaded, not the first of that track");
same(afterPlaying(listed, [plays(0, 1, 5, 13), plays(1, 1, 5, 11)], 5), 3, "both decks: after the later one");
same(afterPlaying(listed, [plays(0, 2, 5, 99)], 5), 2, "an entry that was put back is found by its track");
same(afterPlaying(listed, [plays(0, 9, 5, 99)], 5), null, "taken out of the playlist");
same(afterPlaying(listed, [plays(0, 1, 6, 11)], 5), null, "another playlist plays");

const many: NodeView[] = [
  node(1, null, "Weddings", "folder"),
  { ...node(2, 1, "Dinner"), pinned: 1 },
  { ...node(3, 1, "Dance"), pinned: 0 },
  node(4, null, "Été à la plage"),
  { ...node(5, null, "Unplayed", "smart"), pinned: 2 },
  { ...node(6, null, "Dance"), pinned: 3 },
  node(7, null, "Dance weddings"),
];
const labels = (...playing: Parameters<typeof addChoices>[1]) => {
  const choices = addChoices(many, playing);
  return [choices.playing.map((item) => item.label), choices.pinned.map((item) => item.label)];
};
same(labels(), [[], ["Weddings / Dance", "Dinner", "Dance"]], "pinned in their order, without the smart one");
same(labels(plays(0, 1, 2, 1), plays(1, 1, 4, 1)), [["Dinner", "Été à la plage"], ["Weddings / Dance", "Dance"]], "a playlist that plays is not repeated");
same(labels(plays(0, 1, 2, 1), plays(1, 2, 2, 2))[0], ["Dinner"], "both decks from one playlist");
same(labels(plays(0, 1, 5, null))[0], [], "a smart playlist takes no tracks");

const hits = (text: string) => findPlaylists(many, text).map((item) => item.node.id);
same(hits(""), [2, 3, 4, 6, 7], "every playlist, no folder and no smart one");
same(hits("ete plage"), [4], "without accents, any word");
same(hits("wedd dan"), [7, 3], "the name first, then the folder");
same(hits("nothing"), []);

console.log("model ok");
