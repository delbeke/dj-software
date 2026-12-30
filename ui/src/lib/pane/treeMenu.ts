// The right-click menu of the tree: what each kind of line offers.

import type { MenuItem } from "./ContextMenu.svelte";
import { rowKey, type NodeView } from "./model";
import { startAutoplay } from "./client";
import {
  analyseAll,
  analyseMissing,
  clearHistory,
  create,
  duplicate,
  exportPlaylist,
  remove,
  removeSession,
  resetPlayed,
  toggleLock,
  togglePin,
} from "./nodeActions";
import type { Pane } from "./pane.svelte";
import { startImport } from "./trackActions";
import type { TreeTarget } from "./Tree.svelte";

export function openTreeMenu(pane: Pane, event: MouseEvent, target: TreeTarget) {
  pane.menu = { items: itemsFor(pane, target), x: event.clientX, y: event.clientY };
}

function itemsFor(pane: Pane, target: TreeTarget): MenuItem[] {
  switch (target.kind) {
    case "empty":
      return [...creating(pane, null), { separator: true }, fromStick(pane)];
    case "collection":
      return [
        { label: "Add files…", action: () => startImport(pane, null, null) },
        fromStick(pane),
        { label: "Analyse what is missing", action: () => void analyseMissing(pane) },
        { separator: true },
        { label: "Reset played state", action: () => void resetPlayed(pane, target) },
        { separator: true },
        ...creating(pane, null),
      ];
    case "history":
      return [
        { label: "Reset played state of these tracks", action: () => void resetPlayed(pane, target) },
        { separator: true },
        {
          label: "Clear the whole history…",
          danger: true,
          disabled: pane.sessions.length === 0,
          action: () => clearHistory(pane),
        },
      ];
    case "session":
      return [
        { label: "Reset played state of these tracks", action: () => void resetPlayed(pane, target) },
        { separator: true },
        { label: "Delete this session…", danger: true, action: () => removeSession(pane, target.id) },
      ];
    case "node":
      return nodeItems(pane, target.node);
  }
}

function fromStick(pane: Pane): MenuItem {
  return { label: "Import from rekordbox USB…", action: () => (pane.stickDialog = true) };
}

function creating(pane: Pane, parent: number | null): MenuItem[] {
  return [
    { label: "New playlist", action: () => void create(pane, parent, "playlist") },
    { label: "New folder", action: () => void create(pane, parent, "folder") },
    { label: "New smart playlist", action: () => void create(pane, parent, "smart") },
  ];
}

/** Mounts the playlist at the right of the library, or takes it away again. */
function preparing(pane: Pane, node: NodeView): MenuItem {
  if (pane.prepared.id === node.id) return { label: "Stop preparing", action: () => pane.prepared.show(null) };
  return { label: "Prepare", disabled: node.locked, action: () => pane.prepared.show(node.id) };
}

/** Plays the playlist by itself. In the open list it starts at the chosen row, and the menu names that track. */
function autoplay(pane: Pane, node: NodeView): MenuItem {
  const open = pane.source.kind === "node" && pane.source.id === node.id;
  const chosen = open ? pane.cursorRow() : null;
  // Not a track that the search found outside the playlist.
  const at = chosen ? pane.rows.findIndex((row) => rowKey(row) === rowKey(chosen)) : -1;
  const from = at < 0 ? null : pane.rows[at];
  const busy = pane.host.busy();
  return {
    label: from && at > 0 ? `Autoplay from “${short(from.title)}”` : "Autoplay",
    hint: busy ? "A deck plays" : undefined,
    disabled: busy,
    action: () => void pane.act(() => startAutoplay(node.id, from)),
  };
}

function short(title: string): string {
  return title.length > 32 ? `${title.slice(0, 31).trimEnd()}…` : title;
}

function nodeItems(pane: Pane, node: NodeView): MenuItem[] {
  const items: MenuItem[] = [];
  if (node.kind === "folder") items.push(...creating(pane, node.id), { separator: true });
  if (node.kind !== "folder") items.push(autoplay(pane, node), { separator: true });
  if (node.kind === "playlist") {
    items.push(
      { label: "Add files…", disabled: node.locked, action: () => startImport(pane, null, node) },
      { separator: true },
      preparing(pane, node),
    );
  }
  if (node.kind !== "folder") {
    items.push(
      { label: node.pinned != null ? "Unpin" : "Pin", action: () => void togglePin(pane, node) },
      { separator: true },
    );
  }
  items.push(
    { label: "Rename", hint: "F2", disabled: node.locked, action: () => (pane.renaming = node.id) },
    {
      label: node.kind === "smart" ? "Edit search and info…" : "Edit info…",
      action: () => (pane.nodeDialog = node),
    },
    { label: "Duplicate", action: () => void duplicate(pane, node) },
  );
  if (node.kind === "playlist") {
    items.push({ label: node.locked ? "Unlock" : "Lock", action: () => void toggleLock(pane, node) });
  }
  items.push(
    { separator: true },
    { label: "Reset played state", action: () => void resetPlayed(pane, { kind: "node", node }) },
    { label: "Analyse what is missing", action: () => void analyseAll(pane, node, false) },
    { label: "Reanalyse all", action: () => void analyseAll(pane, node, true) },
  );
  if (node.kind !== "folder") {
    items.push(
      { label: "Export as M3U…", action: () => void exportPlaylist(pane, node) },
      { label: "Export to rekordbox USB…", action: () => (pane.stickExport = node) },
    );
  }
  items.push(
    { separator: true },
    { label: "Delete…", hint: "Del", danger: true, disabled: node.locked, action: () => remove(pane, node) },
  );
  return items;
}
