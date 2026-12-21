// Edits to the tree (folders, playlists, smart playlists) and to the history.
// A delete asks first. The rest goes on the undo list.

import {
  analyseNode,
  analyseTracks,
  createNode,
  deleteNode,
  deleteSession,
  duplicateNode,
  editNode,
  exportNode,
  readRows,
  resetNodePlayed,
  setPlayed,
  type NodeChange,
} from "./client";
import { descendantsOf, sessionLabel, type NodeKind, type NodeView, type Source } from "./model";
import { pickSavePath } from "./native";
import { EVERYTHING, plural, type Pane } from "./pane.svelte";
import type { TreeTarget } from "./Tree.svelte";

/** `wanted`, or `wanted 2` and up when the folder already holds that name. */
export function freeName(nodes: NodeView[], parent: number | null, wanted: string): string {
  const taken = new Set(nodes.filter((node) => node.parentId === parent).map((node) => node.name.toLowerCase()));
  if (!taken.has(wanted.toLowerCase())) return wanted;
  for (let n = 2; ; n += 1) {
    const name = `${wanted} ${n}`;
    if (!taken.has(name.toLowerCase())) return name;
  }
}

export async function create(pane: Pane, parent: number | null, kind: NodeKind) {
  const base = kind === "folder" ? "New folder" : kind === "smart" ? "New smart playlist" : "New playlist";
  await pane.act(async () => {
    const created = await createNode(parent, kind, freeName(pane.nodes, parent, base));
    if (parent != null) pane.toggle(parent, true);
    pane.did(`Made ${base.toLowerCase().replace("new ", "a ")}`, () => deleteNode(created.id));
    await pane.refresh();
    if (kind !== "folder") pane.open({ kind: "node", id: created.id });
    const node = pane.nodes.find((item) => item.id === created.id);
    if (kind === "smart" && node) pane.nodeDialog = node;
    else pane.renaming = created.id;
  });
}

export async function rename(pane: Pane, id: number, name: string) {
  if (pane.renaming !== id) return;
  pane.renaming = null;
  const node = pane.nodes.find((item) => item.id === id);
  const trimmed = name.trim();
  if (!node || !trimmed || trimmed === node.name) return;
  const old = node.name;
  await pane.act(async () => {
    await editNode(id, { name: trimmed });
    pane.did(`Renamed ${old} to ${trimmed}`, () => editNode(id, { name: old }));
  });
}

/** Save the node dialog. A failure goes to the dialog, which stays open. */
export async function saveNode(pane: Pane, node: NodeView, change: NodeChange) {
  const before: NodeChange = {
    name: node.name,
    notes: node.notes,
    colour: node.colour,
    locked: node.locked,
    ...(node.query ? { query: node.query } : {}),
  };
  await editNode(node.id, change);
  pane.did(`Saved ${change.name ?? node.name}`, async () => {
    // Unlock first so the rest of the old fields can go back.
    await editNode(node.id, { locked: false });
    await editNode(node.id, before);
  });
  await pane.refresh();
}

export async function duplicate(pane: Pane, node: NodeView) {
  await pane.act(async () => {
    const copy = await duplicateNode(node.id);
    pane.did(`Duplicated ${node.name}`, () => deleteNode(copy.id));
  });
}

export async function toggleLock(pane: Pane, node: NodeView) {
  await pane.act(async () => {
    await editNode(node.id, { locked: !node.locked });
    pane.did(`${node.locked ? "Unlocked" : "Locked"} ${node.name}`, () => editNode(node.id, { locked: node.locked }));
  });
}

/** Pin to the end of the pinned list, or take it out. */
export async function togglePin(pane: Pane, node: NodeView) {
  const pinned = node.pinned != null;
  await pane.act(async () => {
    await editNode(node.id, { pinned: !pinned });
    pane.did(`${pinned ? "Unpinned" : "Pinned"} ${node.name}`, () => editNode(node.id, { pinned }));
  });
}

export function remove(pane: Pane, node: NodeView) {
  const inside = node.kind === "folder" ? descendantsOf(pane.nodes, node.id).size - 1 : 0;
  pane.confirm = {
    title: `Delete ${node.kind === "folder" ? "folder" : "playlist"}`,
    text: `Delete ${node.name}${inside ? ` and the ${plural(inside, "playlist")} and folders inside it` : ""}? The tracks stay in your collection.`,
    label: "Delete",
    run: () =>
      pane.act(async () => {
        await deleteNode(node.id);
        const { source } = pane;
        if (source.kind === "node" && descendantsOf(pane.nodes, node.id).has(source.id)) pane.open({ kind: "collection" });
        pane.say(`Deleted ${node.name}`);
      }),
  };
}

export async function analyseAll(pane: Pane, node: NodeView, force: boolean) {
  await pane.act(async () => {
    const done = await analyseNode(node.id, force);
    pane.say(force ? `Measuring ${plural(done.tracks, "track")} again` : `Analysing ${plural(done.tracks, "track")}`);
  });
}

export async function analyseMissing(pane: Pane) {
  await pane.act(async () => {
    const list = await readRows({ kind: "collection" }, EVERYTHING);
    const waiting = list.filter((row) => row.analysis !== "done" && !row.missing).map((row) => row.id);
    await analyseTracks(waiting, false);
    pane.say(`Analysing ${plural(waiting.length, "track")}`);
  });
}

export async function exportPlaylist(pane: Pane, node: NodeView) {
  const path = await pickSavePath(node.name);
  if (!path) return;
  await pane.act(async () => {
    const written = await exportNode(node.id, path);
    pane.say(`Wrote ${plural(written.written, "track")}${written.skipped ? `, ${written.skipped} missing left out` : ""}`);
  });
}

// --- Played marks and history -----------------------------------------------

/** Clear the played marks. The collection and a folder ask first. */
export async function resetPlayed(pane: Pane, target: TreeTarget) {
  const ask = (where: string, run: () => Promise<void>) => {
    pane.confirm = {
      title: "Reset played state",
      text: `Clear the played mark on every track in ${where}? The history stays.`,
      label: "Reset",
      run,
    };
  };
  if (target.kind === "collection") ask("the collection", () => clearPlayed(pane, { kind: "collection" }));
  else if (target.kind === "history") await clearPlayed(pane, { kind: "history", session: null });
  else if (target.kind === "session") await clearPlayed(pane, { kind: "history", session: target.id });
  else if (target.kind === "node") {
    const { node } = target;
    if (node.kind === "folder") ask(node.name, () => clearFolderPlayed(pane, node));
    else await clearPlayed(pane, { kind: "node", id: node.id });
  }
}

/** The list does not show a folder, so the host finds its tracks. There is no undo. */
async function clearFolderPlayed(pane: Pane, folder: NodeView) {
  await pane.act(async () => {
    const done = await resetNodePlayed(folder.id);
    pane.say(`Cleared the played mark on ${plural(done.tracks, "track")}`);
  });
}

async function clearPlayed(pane: Pane, source: Source) {
  await pane.act(async () => {
    const list = await readRows(source, EVERYTHING);
    const was = [...new Set(list.filter((row) => row.played).map((row) => row.id))];
    if (!was.length) {
      pane.say("Nothing in there is marked played.");
      return;
    }
    await setPlayed(was, false);
    pane.did(`Cleared the played mark on ${plural(was.length, "track")}`, () => setPlayed(was, true));
  });
}

export function clearHistory(pane: Pane) {
  pane.confirm = {
    title: "Clear history",
    text: `Forget ${plural(pane.sessions.length, "session")} and every play in them? Played marks stay.`,
    label: "Clear",
    run: () =>
      pane.act(async () => {
        for (const session of pane.sessions) await deleteSession(session.id);
        if (pane.source.kind === "history") pane.open({ kind: "history", session: null });
        pane.say("History cleared");
      }),
  };
}

export function removeSession(pane: Pane, id: number) {
  const session = pane.sessions.find((item) => item.id === id);
  pane.confirm = {
    title: "Delete session",
    text: `Forget ${session ? sessionLabel(session) : "this session"} and its ${plural(session?.plays ?? 0, "play")}? Played marks stay.`,
    label: "Delete",
    run: () =>
      pane.act(async () => {
        await deleteSession(id);
        const { source } = pane;
        if (source.kind === "history" && source.session === id) pane.open({ kind: "history", session: null });
        pane.say("Session deleted");
      }),
  };
}
