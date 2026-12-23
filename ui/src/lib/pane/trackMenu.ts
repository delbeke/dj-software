// The right-click menus of the track list: its header, its rows, and the
// empty part below them.

import { readDetails, revealTrack } from "./client";
import type { MenuItem } from "./ContextMenu.svelte";
import { analyseChoices, COLOURS, COLUMNS, rowKey, type ColumnId, type Row } from "./model";
import type { Pane } from "./pane.svelte";
import {
  addTo,
  adoptSort,
  analyse,
  colour,
  markPlayed,
  newPlaylistFrom,
  rate,
  removeFromHistory,
  removeFromPlaylist,
  startImport,
} from "./trackActions";

export function openHeaderMenu(pane: Pane, event: MouseEvent) {
  const items: MenuItem[] = COLUMNS.filter((column) => !column.fixed && column.id !== "state").map((column) => ({
    label: column.label === "#" ? "# (your order)" : column.label,
    checked: pane.visibleColumns.includes(column.id),
    action: () => toggleColumn(pane, column.id),
  }));
  items.push(
    { separator: true },
    ...adoptItems(pane),
    { label: "Reset column widths", action: () => (pane.widths = {}) },
  );
  pane.menu = { items, x: event.clientX, y: event.clientY };
}

export async function openTrackMenu(pane: Pane, event: MouseEvent, row: Row | null) {
  const items = row ? await rowItems(pane, pane.selection(row)) : listItems(pane);
  pane.menu = { items, x: event.clientX, y: event.clientY };
}

function toggleColumn(pane: Pane, id: ColumnId) {
  if (pane.visibleColumns.includes(id)) {
    pane.visibleColumns = pane.visibleColumns.filter((column) => column !== id);
  } else {
    const order = COLUMNS.map((column) => column.id);
    pane.visibleColumns = [...pane.visibleColumns, id].sort((a, b) => order.indexOf(a) - order.indexOf(b));
  }
}

/** One item when the open playlist is sorted by a column, else none. */
function adoptItems(pane: Pane): MenuItem[] {
  const playlist = pane.openPlaylist;
  if (!playlist || !pane.sort) return [];
  return [{ label: "Use this sort as the order", disabled: playlist.locked, action: () => void adoptSort(pane) }];
}

function listItems(pane: Pane): MenuItem[] {
  const items: MenuItem[] = [];
  const playlist = pane.openPlaylist;
  if (pane.source.kind === "collection" || playlist) {
    items.push({
      label: playlist ? `Add files to ${playlist.name}…` : "Add files…",
      disabled: playlist?.locked,
      action: () => startImport(pane, null, pane.openPlaylist),
    });
  }
  items.push(...adoptItems(pane));
  if (pane.shown.length) {
    items.push({
      label: "Select all",
      hint: "Ctrl+A",
      action: () => (pane.selected = new Set(pane.shown.map(rowKey))),
    });
  }
  return items.length ? items : [{ label: "Nothing to do here", disabled: true }];
}

async function rowItems(pane: Pane, list: Row[]): Promise<MenuItem[]> {
  const single = list.length === 1 ? list[0] : null;
  const playlist = pane.openPlaylist;
  const items: MenuItem[] = [];
  if (single) {
    items.push(
      { label: "Load on deck 1", hint: "Ctrl+1", disabled: single.missing, action: () => pane.load(0, single) },
      { label: "Load on deck 2", hint: "Ctrl+2", disabled: single.missing, action: () => pane.load(1, single) },
      { separator: true },
    );
  }
  items.push({ label: "Add to playlist", items: addItems(pane, list) });
  if (playlist && list.some((item) => item.entryId != null)) {
    items.push({
      label: "Remove from playlist",
      hint: "Del",
      disabled: playlist.locked,
      danger: true,
      action: () => void removeFromPlaylist(pane, list),
    });
  }
  if (pane.source.kind === "history" && list.some((item) => item.playId != null)) {
    items.push({ label: "Remove from history", hint: "Del", danger: true, action: () => removeFromHistory(pane, list) });
  }
  items.push(
    { separator: true },
    list.every((item) => item.played)
      ? { label: "Mark as not played", action: () => void markPlayed(pane, list, false) }
      : { label: "Mark as played", action: () => void markPlayed(pane, list, true) },
    { label: "Rating", items: ratingItems(pane, list) },
    { label: "Colour", items: colourItems(pane, list) },
    { separator: true },
    ...analyseChoices(list).map(({ label, again, rows }) => ({
      label,
      disabled: rows.length === 0,
      action: () => void analyse(pane, rows, again),
    })),
    { separator: true },
    {
      label: single ? "Edit track…" : `Edit ${list.length} tracks…`,
      hint: "Ctrl+E",
      action: () => (pane.trackDialog = list),
    },
  );
  if (single) {
    items.push(
      {
        label: "Show in Explorer",
        disabled: single.missing,
        action: () => void pane.act(() => revealTrack(single.id), "The file could not be shown."),
      },
      { label: "Show in playlists", items: await holderItems(pane, single) },
    );
  }
  const adopt = adoptItems(pane);
  if (adopt.length) items.push({ separator: true }, ...adopt);
  return items;
}

function addItems(pane: Pane, list: Row[]): MenuItem[] {
  const items: MenuItem[] = pane.targets.length
    ? pane.targets.map(({ node, path }) => ({
        label: path,
        disabled: node.locked,
        hint: node.locked ? "locked" : undefined,
        action: () => void addTo(pane, node, list),
      }))
    : [{ label: "No playlists yet", disabled: true }];
  items.push(
    { separator: true },
    { label: "New playlist from selection", action: () => void newPlaylistFrom(pane, list) },
  );
  return items;
}

function ratingItems(pane: Pane, list: Row[]): MenuItem[] {
  const now = list.every((item) => item.rating === list[0].rating) ? list[0].rating : -1;
  return [0, 1, 2, 3, 4, 5].map((stars) => ({
    label: stars === 0 ? "No rating" : "★".repeat(stars),
    checked: now === stars,
    action: () => void rate(pane, list, stars),
  }));
}

function colourItems(pane: Pane, list: Row[]): MenuItem[] {
  return [
    {
      label: "None",
      swatch: null,
      checked: list.every((item) => item.colour === null),
      action: () => void colour(pane, list, null),
    },
    ...COLOURS.map((choice) => ({
      label: choice.name,
      swatch: choice.value,
      action: () => void colour(pane, list, choice),
    })),
  ];
}

/** The playlists that hold a track. Choosing one opens it at the track. */
async function holderItems(pane: Pane, row: Row): Promise<MenuItem[]> {
  try {
    const { playlists } = await readDetails(row.id);
    if (!playlists.length) return [{ label: "In no playlist", disabled: true }];
    return playlists.map((id) => ({
      label: pane.nodes.find((item) => item.id === id)?.name ?? `#${id}`,
      action: () => void pane.openAndReveal({ kind: "node", id }, row.id),
    }));
  } catch {
    return [{ label: "Could not look", disabled: true }];
  }
}
