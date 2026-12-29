import { depth, outcome, picked, playlistsIn, progress, targetNote, toggled, unreadable, type StickNode, type StickRun } from "./sticks.ts";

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

same(picked(nodes, new Set()), "Nothing chosen");
same(picked(nodes, new Set([5])), "1 playlist, 38 tracks");
same(picked(nodes, new Set([2, 4])), "2 playlists, 12 tracks");

const run: StickRun = {
  running: false, export: false, cancelled: false, what: "Friday", drive: "USB", done: 38, total: 38, title: "",
  added: 37, known: 1, phrasesOnly: false, phrases: 0, playlists: [8], notes: [], error: null, part: 1, leftSeconds: null,
};
same(outcome(run), { line: "“Friday” is in your library.", counts: "37 tracks copied, 1 already in your library", next: "You can take the USB out." });
same(outcome({ ...run, added: 1, known: 0 }).counts, "1 track copied");
same(outcome({ ...run, what: "2 playlists", playlists: [8, 9] }).line, "2 playlists are in your library.");
same(outcome({ ...run, playlists: [] }).line, "No playlist was made.");
same(outcome({ ...run, cancelled: true }).next, "Import again to go on from here.");
same(outcome({ ...run, error: "the disk is full" }).line, "The import stopped.");

same(outcome({ ...run, phrases: 30 }).counts, "37 tracks copied, 1 already in your library, phrases for 30");

const alone = { ...run, added: 0, known: 0, playlists: [], phrasesOnly: true, phrases: 8 };
same(outcome(alone), { line: "Phrases for 8 tracks came over.", counts: "", next: "You can take the USB out." });
same(outcome({ ...alone, phrases: 0 }).line, "No phrases came over.");
same(outcome({ ...alone, phrases: 1, cancelled: true }).counts, "Phrases for 1 track came over");
same(outcome({ ...alone, error: "the disk is full" }).line, "The import stopped.");

const out = { ...run, export: true };
same(outcome(out).line, "“Friday” is on USB.");
same(outcome(out).counts, "37 tracks copied, 1 already on it");
same(outcome({ ...out, cancelled: true }).next, "The USB is as it was.");
same(outcome({ ...out, error: "the drive is full" }).next, "The playlists on the USB are as they were.");

const busy = { ...out, running: true, done: 13, title: "Waterfall", part: 0.3, leftSeconds: 250 };
same(progress(busy), { count: "Track 14 of 38", left: "about 4 min left", now: "Waterfall" });
same(progress({ ...busy, leftSeconds: null }).left, "");
same(
  [3, 10, 31, 57, 100].map((leftSeconds) => progress({ ...busy, leftSeconds }).left),
  ["a few seconds left", "about 10 s left", "about 40 s left", "about 1 min left", "about 2 min left"],
);
same(progress({ ...busy, done: 38, title: "" }).now, "Finishing…");
same(progress({ ...busy, done: 0, total: 0, title: "", leftSeconds: null }), { count: "", left: "", now: "Reading the playlist…" });

const usb = { name: "USB", path: "E:\\", prepared: true, format: "FAT32" };
same(targetNote(usb, nodes, "Friday").includes("with 3 tracks"), true);
same(targetNote(usb, [...nodes, { ...nodes[4], name: "Friday" }], "Friday").includes("with 38 tracks"), true);
same(targetNote(usb, nodes, "Sets"), "The other playlists on the USB stay.");
same(unreadable(usb), false);
same(unreadable({ ...usb, format: "NTFS" }), true);

console.log("sticks ok");
