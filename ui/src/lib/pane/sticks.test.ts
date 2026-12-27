import { depth, playlistsIn, summary, toggled, type StickNode, type StickRun } from "./sticks.ts";

function same(actual: unknown, expected: unknown) {
  const [left, right] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (left !== right) throw new Error(`expected ${right}, got ${left}`);
}

const nodes: StickNode[] = [
  { id: 1, parentId: null, name: "Sets", folder: true, tracks: 0 },
  { id: 2, parentId: 1, name: "Friday", folder: false, tracks: 3 },
  { id: 3, parentId: 1, name: "Old", folder: true, tracks: 0 },
  { id: 4, parentId: 3, name: "2019", folder: false, tracks: 9 },
  { id: 5, parentId: null, name: "DAGDISCO", folder: false, tracks: 38 },
];

same(playlistsIn(nodes, nodes[0]), [2, 4]);
same(playlistsIn(nodes, nodes[4]), [5]);
same(depth(nodes, nodes[3]), 2);

// A folder ticks what is in it, and unticks it only when all of it was on.
const some = toggled(nodes, new Set([4, 5]), nodes[0]);
same([...some].sort(), [2, 4, 5]);
same([...toggled(nodes, some, nodes[0])], [5]);

const run: StickRun = {
  running: false, cancelled: false, done: 38, total: 38, title: "",
  added: 37, known: 1, playlists: [8], notes: [], error: null,
};
same(summary(run), "37 tracks copied, 1 already in your library.");
same(summary({ ...run, added: 1, known: 0 }), "1 track copied.");
same(summary({ ...run, cancelled: true }).startsWith("Stopped before a playlist was made. "), true);
same(summary({ ...run, error: "the disk is full" }).startsWith("The import stopped. "), true);

console.log("sticks ok");
