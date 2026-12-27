// The keys of the library pane. The tree and the table handle their own
// arrows; what they pass on, and what works anywhere, is here.

import { drag } from "./drag.svelte";
import { remove } from "./nodeActions";
import type { Pane } from "./pane.svelte";
import { removeFromHistory, removeFromPlaylist } from "./trackActions";
import { openTrackMenu } from "./trackMenu";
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
    const line = document.querySelector(".trow.cursor") ?? document.querySelector(".table-scroll");
    const box = line?.getBoundingClientRect();
    if (box) {
      const at = new MouseEvent("contextmenu", { clientX: box.left + 40, clientY: box.bottom });
      void openTrackMenu(pane, at, pane.cursorRow());
    }
  } else return;
  event.preventDefault();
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
  if (pane.trackDialog || pane.nodeDialog || pane.importDialog || pane.stickDialog || pane.stickExport || pane.confirm || pane.menu || drag.active) return;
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
