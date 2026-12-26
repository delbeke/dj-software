import { depth, playlistsIn, summary, targetNote, toggled, unreadable, type StickNode, type StickRun } from "./sticks.ts";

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
  running: false, export: false, cancelled: false, done: 38, total: 38, title: "",
  added: 37, known: 1, playlists: [8], notes: [], error: null,
};
same(summary(run), "37 tracks copied, 1 already in your library.");
same(summary({ ...run, added: 1, known: 0 }), "1 track copied.");
same(summary({ ...run, cancelled: true }).startsWith("Stopped before a playlist was made. "), true);
same(summary({ ...run, error: "the disk is full" }).startsWith("The import stopped. "), true);

const out = { ...run, export: true };
same(summary(out).startsWith("The playlist is on the USB. 37 tracks copied, 1 already on it."), true);
same(summary({ ...out, cancelled: true }), "Stopped. The USB is as it was.");
same(summary({ ...out, error: "the drive is full" }).startsWith("The export stopped. "), true);

const usb = { name: "USB", path: "E:\\", prepared: true, format: "FAT32" };
same(targetNote(usb, nodes, "Friday").includes("with 3 tracks"), true);
same(targetNote(usb, [...nodes, { ...nodes[4], name: "Friday" }], "Friday").includes("with 38 tracks"), true);
same(targetNote(usb, nodes, "Sets"), "The other playlists on the USB stay.");
same(unreadable(usb), false);
same(unreadable({ ...usb, format: "NTFS" }), true);

console.log("sticks ok");
