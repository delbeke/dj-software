// Where a drag may land and what the drop does: rows and tree nodes dragged
// inside the window, and files from the file manager. drag.svelte.ts follows
// the pointer.

import {
  deleteNode,
  duplicateNode,
  insertEntries,
  moveEntries,
  moveNode,
  orderEntries,
  orderPins,
  readRows,
  removeEntries,
} from "./client";
import type { DragHandlers, DragPayload, DropTarget } from "./drag.svelte";
import { descendantsOf, moveKeys, sameSource, type NodeView, type Row } from "./model";
import { EVERYTHING, plural, type Pane } from "./pane.svelte";
import { addTo, placed, putBack, startImport } from "./trackActions";

type RowsPayload = Extract<DragPayload, { kind: "rows" }>;
type NodePayload = Extract<DragPayload, { kind: "node" }>;
type NodeDrop = Extract<DropTarget, { kind: "node" }>;

export function dragHandlers(pane: Pane): DragHandlers {
  return {
    resolve: (payload, element, _x, y, copy) => {
      if (payload.kind === "rows") return resolveRows(pane, payload, element, y, copy);
      if (payload.kind === "pin") return resolvePin(element, y);
      return resolveNode(pane, payload, element, y);
    },
    drop: (payload, target, copy) => {
      if (payload.kind === "rows") void dropRows(pane, payload, target, copy);
      else if (payload.kind === "pin" && target.kind === "pin") void dropPin(pane, payload.node, target.index);
      else if (payload.kind === "node" && target.kind === "node") void dropNode(pane, payload.node, target, copy);
    },
  };
}

function nodeFrom(pane: Pane, element: Element | null): { line: HTMLElement; node: NodeView } | null {
  const line = element?.closest<HTMLElement>("[data-tree-node]");
  if (!line) return null;
  const node = pane.nodes.find((item) => item.id === Number(line.dataset.treeNode));
  return node ? { line, node } : null;
}

// --- Tracks -----------------------------------------------------------------

function resolveRows(
  pane: Pane,
  payload: RowsPayload,
  element: Element | null,
  y: number,
  copy: boolean,
): DropTarget | null {
  const deck = element?.closest<HTMLElement>("[data-deck]");
  if (deck && payload.rows.length === 1 && !payload.rows[0].missing) {
    const index = Number(deck.dataset.deck);
    return { kind: "deck", deck: index, refused: pane.host.refuses(index) };
  }
  if (element?.closest("[data-drop='prepared']")) {
    const { prepared } = pane;
    return prepared.takes ? { kind: "prepared", index: indexAt(element, y, prepared.rows.length) } : null;
  }
  const from = payload.source;
  const over = nodeFrom(pane, element);
  if (over) {
    const { node } = over;
    if (node.kind !== "playlist" || node.locked) return null;
    if (from.kind === "node" && from.id === node.id && !copy) return null;
    return { kind: "node", id: node.id, place: "into" };
  }
  if (!element?.closest("[data-drop='list']")) return null;
  // A row found in the collection below the list goes into the list: where it
  // is dropped while the list is in its own order, else at the end.
  if (from.kind === "collection" && pane.split && pane.canMove) {
    const end = pane.shown.length;
    return { kind: "list", index: pane.canReorder ? indexAt(element, y, end) : end };
  }
  if (!pane.canReorder) return null;
  if (from.kind !== "node" || !sameSource(from, pane.source)) return null;
  return { kind: "list", index: indexAt(element, y, pane.shown.length) };
}

/** The place between two rows of a list, or `end` below them. */
function indexAt(element: Element, y: number, end: number): number {
  const line = element.closest<HTMLElement>("[data-row-index]");
  if (!line || line.dataset.also != null) return end;
  const box = line.getBoundingClientRect();
  const index = Number(line.dataset.rowIndex);
  return y > box.top + box.height / 2 ? index + 1 : index;
}

/** Nothing leaves another playlist for the one being prepared, wherever its line is. */
function copies(pane: Pane, payload: RowsPayload, target: DropTarget, copy: boolean): boolean {
  if (target.kind === "prepared") return copy || !payload.mounted;
  if (target.kind === "node") return copy || target.id === pane.prepared.id;
  return copy;
}

/** What letting go now would do, for the label at the pointer. */
export function dropVerb(pane: Pane, payload: DragPayload, target: DropTarget, copy: boolean): string {
  if (target.kind === "deck") return target.refused ? `Deck ${target.deck + 1} is playing` : `Load on deck ${target.deck + 1}`;
  if (payload.kind === "pin") return "Move";
  if (payload.kind === "node") return copy ? "Copy" : "Move";
  if (payload.source.kind !== "node") return "Add";
  if (target.kind === "node" && !payload.canMove) return "Add";
  return copies(pane, payload, target, copy) ? "Copy" : "Move";
}

async function dropRows(pane: Pane, payload: RowsPayload, target: DropTarget, copy: boolean) {
  if (target.kind === "deck") {
    pane.load(target.deck, payload.rows[0], payload.source);
  } else if (target.kind === "node") {
    const to = pane.nodes.find((node) => node.id === target.id);
    if (!to) return;
    const from = payload.source;
    if (from.kind === "node" && payload.canMove) await moveBetween(pane, payload, from.id, to, copies(pane, payload, target, copy));
    else await addTo(pane, to, payload.rows);
  } else if (target.kind === "list") {
    const list = { playlist: pane.openPlaylist, shown: pane.shown };
    if (payload.source.kind === "collection") {
      await insertAt(pane, list, payload.rows, target.index);
    } else {
      const added = await reorder(pane, list, payload.rows, target.index, copy);
      if (added.length) pane.selected = new Set(added.map((id) => `e${id}`));
    }
  } else if (target.kind === "prepared") {
    const { prepared } = pane;
    const list = { playlist: prepared.node, shown: prepared.rows };
    const added = payload.mounted
      ? await reorder(pane, list, payload.rows, target.index, copy)
      : await insertAt(pane, list, payload.rows, target.index);
    await prepared.reveal(added);
  }
}

/** A playlist and its rows as they are drawn. */
type DropList = { playlist: NodeView | null; shown: Row[] };

/** Put tracks from elsewhere into a playlist before `index`. Returns the new entries. */
async function insertAt(pane: Pane, { playlist, shown }: DropList, rows: Row[], index: number): Promise<number[]> {
  if (!playlist || playlist.locked) return [];
  let entries: number[] = [];
  const at = index < shown.length ? (shown[index].position ?? index) : null;
  await pane.act(async () => {
    const added = await insertEntries(
      playlist.id,
      rows.map((row) => row.id),
      at ?? undefined,
    );
    entries = added.entryIds;
    pane.did(`Added ${plural(rows.length, "track")} to ${playlist.name}`, () =>
      removeEntries(playlist.id, added.entryIds),
    );
  });
  return entries;
}

async function moveBetween(pane: Pane, payload: RowsPayload, from: number, to: NodeView, copy: boolean) {
  const entries = placed(payload.rows);
  await pane.act(async () => {
    const moved = await moveEntries(
      from,
      entries.map((item) => item.entry),
      to.id,
      null,
      copy,
    );
    if (copy) {
      pane.did(`Copied ${plural(entries.length, "track")} to ${to.name}`, () => removeEntries(to.id, moved.entryIds));
    } else {
      pane.did(`Moved ${plural(entries.length, "track")} to ${to.name}`, async () => {
        await removeEntries(to.id, moved.entryIds);
        await putBack(from, entries);
      });
    }
  });
}

/** Move rows within their playlist, or copy them there. Returns the entries a copy made. */
async function reorder(
  pane: Pane,
  { playlist, shown }: DropList,
  rows: Row[],
  index: number,
  copy: boolean,
): Promise<number[]> {
  if (!playlist) return [];
  let made: number[] = [];
  const entries = rows.map((row) => row.entryId).filter((id): id is number => id != null);
  const at = index < shown.length ? (shown[index].position ?? index) : (shown.at(-1)?.position ?? -1) + 1;
  await pane.act(async () => {
    const full = await readRows({ kind: "node", id: playlist.id }, EVERYTHING);
    const before = full.map((row) => row.entryId as number);
    const moved = await moveEntries(playlist.id, entries, playlist.id, at, copy);
    if (copy) {
      pane.did(`Copied ${plural(entries.length, "track")}`, () => removeEntries(playlist.id, moved.entryIds));
      made = moved.entryIds;
    } else {
      pane.did(`Moved ${plural(entries.length, "track")}`, () => orderEntries(playlist.id, before));
    }
  });
  return made;
}

// --- Tree nodes -------------------------------------------------------------

/** A node moves before, after, or into another, but not into itself. */
function resolveNode(pane: Pane, payload: NodePayload, element: Element | null, y: number): DropTarget | null {
  const over = nodeFrom(pane, element);
  if (!over) return element?.closest(".tree") ? { kind: "node", id: 0, place: "into" } : null;
  const { line, node } = over;
  // The pinned list is a shortcut, not a place in the tree.
  if (line.dataset.pinned) return null;
  if (descendantsOf(pane.nodes, payload.node.id).has(node.id)) return null;
  const box = line.getBoundingClientRect();
  const part = (y - box.top) / box.height;
  if (node.kind === "folder" && part > 0.25 && part < 0.75) return { kind: "node", id: node.id, place: "into" };
  return { kind: "node", id: node.id, place: part < 0.5 ? "before" : "after" };
}

/** The folder a drop means and the place in it. Node 0 is the top level. */
function landing(pane: Pane, node: NodeView, target: NodeDrop): { parent: number | null; index: number } | null {
  const others = (parent: number | null) => pane.nodes.filter((item) => item.parentId === parent && item.id !== node.id);
  if (target.id === 0) return { parent: null, index: others(null).length };
  const over = pane.nodes.find((item) => item.id === target.id);
  if (!over) return null;
  if (target.place === "into") return { parent: over.id, index: others(over.id).length };
  const at = others(over.parentId).findIndex((item) => item.id === over.id);
  return { parent: over.parentId, index: at + (target.place === "after" ? 1 : 0) };
}

async function dropNode(pane: Pane, node: NodeView, target: NodeDrop, copy: boolean) {
  const to = landing(pane, node, target);
  if (!to) return;
  if (target.place === "into" && to.parent != null) pane.toggle(to.parent, true);
  const oldParent = node.parentId;
  const oldIndex = pane.nodes.filter((item) => item.parentId === oldParent).findIndex((item) => item.id === node.id);
  await pane.act(async () => {
    if (copy) {
      const made = await duplicateNode(node.id);
      await moveNode(made.id, to.parent, to.index);
      pane.did(`Copied ${node.name}`, () => deleteNode(made.id));
    } else {
      await moveNode(node.id, to.parent, to.index);
      pane.did(`Moved ${node.name}`, () => moveNode(node.id, oldParent, oldIndex));
    }
  }, "A folder already holds something with that name.");
}

// --- The pinned list ----------------------------------------------------------

/** A pinned line lands between two others, and only in the pinned list. */
function resolvePin(element: Element | null, y: number): DropTarget | null {
  const list = element?.closest<HTMLElement>(".pinned");
  if (!list) return null;
  const line = element?.closest<HTMLElement>("[data-pin-index]");
  if (!line) return { kind: "pin", index: list.querySelectorAll("[data-pin-index]").length };
  const box = line.getBoundingClientRect();
  const index = Number(line.dataset.pinIndex);
  return { kind: "pin", index: y > box.top + box.height / 2 ? index + 1 : index };
}

async function dropPin(pane: Pane, node: NodeView, index: number) {
  const before = pane.pinned.map((item) => item.id);
  const after = moveKeys(before, [node.id], index);
  if (after.every((id, at) => id === before[at])) return;
  await pane.act(async () => {
    await orderPins(after);
    pane.did(`Moved ${node.name}`, () => orderPins(before));
  });
}

// --- Files from the file manager --------------------------------------------

export function droppedFiles(pane: Pane, paths: string[], element: Element | null) {
  const over = nodeFrom(pane, element);
  if (over && over.node.kind === "playlist" && !over.node.locked) startImport(pane, paths, over.node);
  else if (element?.closest("[data-drop='prepared']")) startImport(pane, paths, pane.prepared.node);
  else if (element?.closest("[data-drop='list']")) startImport(pane, paths, pane.openPlaylist);
  else startImport(pane, paths, null);
}

export function hoverFiles(pane: Pane, element: Element | null) {
  const over = nodeFrom(pane, element);
  if (over && over.node.kind === "playlist" && !over.node.locked) pane.fileTarget = over.node.id;
  else if (element?.closest("[data-drop='prepared']") && pane.prepared.takes) pane.fileTarget = pane.prepared.id;
  else if (element?.closest("[data-tree-kind='collection']")) pane.fileTarget = "collection";
  else pane.fileTarget = null;
}
