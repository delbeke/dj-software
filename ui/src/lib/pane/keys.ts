// The keys of the library pane. The tree and the table handle their own
// arrows; what they pass on, and what works anywhere, is here.

import { drag } from "./drag.svelte";
import { remove } from "./nodeActions";
import type { Pane } from "./pane.svelte";
import { removeFromHistory, removeFromPlaylist } from "./trackActions";
import { openPreparedMenu, openTrackMenu } from "./trackMenu";
import type { TreeTarget } from "./Tree.svelte";

export function treeKey(pane: Pane, key: "delete" | "rename" | "focus-list", target: TreeTarget) {
  if (key === "focus-list") {
    pane.table?.focus();
    return;
  }
  if (target.kind !== "node" || target.node.locked) return;
  if (key === "rename") pane.renaming = target.node.id;
  else remove(pane, target.node);
}

export function tableKey(pane: Pane, event: KeyboardEvent) {
  const list = pane.selection();
  const ctrl = event.ctrlKey || event.metaKey;
  if (event.key === "Delete" || event.key === "Backspace") {
    if (pane.source.kind === "history") removeFromHistory(pane, list);
    else void removeFromPlaylist(pane, list);
  } else if ((ctrl && event.key.toLowerCase() === "e") || event.key === "F2") {
    if (list.length) pane.trackDialog = list;
  } else if (event.key === "ArrowLeft" && !ctrl) {
    document.querySelector<HTMLElement>(".tree")?.focus();
  } else if (event.key === "ContextMenu" || (event.shiftKey && event.key === "F10")) {
    void openTrackMenu(pane, underCursor(event), pane.cursorRow());
  } else return;
  event.preventDefault();
}

/** Where a menu opened by a key belongs: under the cursor's row of that table. */
function underCursor(event: KeyboardEvent): MouseEvent {
  const table = event.currentTarget as Element;
  const box = (table.querySelector(".trow.cursor") ?? table).getBoundingClientRect();
  return new MouseEvent("contextmenu", { clientX: box.left + 40, clientY: box.bottom });
}

/** The keys of the playlist mounted at the right. What it does not take goes on to the window. */
export function preparedKey(pane: Pane, event: KeyboardEvent) {
  const { prepared } = pane;
  const list = prepared.selection();
  const ctrl = event.ctrlKey || event.metaKey;
  const row = prepared.cursorRow();
  if (event.key === "Delete" || event.key === "Backspace") {
    void removeFromPlaylist(pane, list, prepared.node);
  } else if ((ctrl && event.key.toLowerCase() === "e") || event.key === "F2") {
    if (list.length) pane.trackDialog = list;
  } else if (event.key === "ArrowLeft" && !ctrl) {
    pane.table?.focus();
  } else if (event.key === "ContextMenu" || (event.shiftKey && event.key === "F10")) {
    void openPreparedMenu(pane, underCursor(event), row);
  } else if ((event.key === "1" || event.key === "2") && row) {
    pane.load(event.key === "1" ? 0 : 1, row, prepared.source);
  } else return;
  event.preventDefault();
  event.stopPropagation();
}

function typing(target: EventTarget | null): boolean {
  return (
    target instanceof HTMLTextAreaElement ||
    target instanceof HTMLSelectElement ||
    (target instanceof HTMLInputElement && target.type !== "checkbox")
  );
}

/** How far a key in the search field moves the list's cursor. */
const SEARCH_STEPS: Record<string, number> = { ArrowDown: 1, ArrowUp: -1, PageDown: 10, PageUp: -10 };

export function windowKey(pane: Pane, event: KeyboardEvent) {
  if (pane.trackDialog || pane.addDialog || pane.nodeDialog || pane.importDialog || pane.stickDialog || pane.stickExport || pane.confirm || pane.menu || drag.active) return;
  const ctrl = event.ctrlKey || event.metaKey;
  const inSearch = event.target === pane.listSearch;
  if (ctrl && !event.shiftKey && event.key.toLowerCase() === "z" && !typing(event.target)) {
    event.preventDefault();
    void pane.undoLast();
    return;
  }
  if (ctrl && event.key.toLowerCase() === "f") {
    event.preventDefault();
    if (event.shiftKey) document.querySelector<HTMLInputElement>(".tree-pane .pane-search")?.focus();
    else pane.listSearch?.focus();
    return;
  }
  if (inSearch && event.key in SEARCH_STEPS) {
    event.preventDefault();
    pane.table?.step(SEARCH_STEPS[event.key], event);
    return;
  }
  if (inSearch && event.key === "Enter") {
    event.preventDefault();
    pane.table?.focus();
    return;
  }
  const deck = event.key === "1" ? 0 : event.key === "2" ? 1 : null;
  if (deck != null && (ctrl || !typing(event.target))) {
    const row = pane.cursorRow();
    if (row && !row.missing) {
      event.preventDefault();
      pane.load(deck, row);
    }
  }
}
