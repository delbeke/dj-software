// The library pane's logic without the DOM: the tree and its search, columns
// and sorting, the next track in a set, and the footer totals. Components
// call these. motion.test.ts runs the same way as the tests next to this.

import type { AnalysisLive, LoadedFrom } from "../api";

export type Analysis = "done" | "running" | "queued" | "failed" | "needed";

export type Row = {
  id: number;
  entryId?: number;
  position?: number;
  playId?: number;
  sessionId?: number;
  playedMs?: number;
  deck?: number;
  title: string;
  artist: string;
  album: string;
  genre: string;
  year: number | null;
  label: string;
  comment: string;
  rating: number;
  colour: string | null;
  musicalKey: string | null;
  bpm: number | null;
  durationSeconds: number | null;
  played: boolean;
  playCount: number;
  lastPlayedMs: number | null;
  addedMs: number | null;
  analysis: Analysis;
  /** Why it failed. */
  analysisNote?: string;
  missing: boolean;
};

export type NodeKind = "folder" | "playlist" | "smart";

export type SmartQuery = {
  text: string;
  key: string;
  minBpm: number | null;
  maxBpm: number | null;
  genre: string;
  played: boolean | null;
};

export type NodeView = {
  id: number;
  parentId: number | null;
  kind: NodeKind;
  name: string;
  notes: string;
  colour: string | null;
  locked: boolean;
  /** The place in the pinned list, lowest first. `null` is not pinned. */
  pinned: number | null;
  query: SmartQuery | null;
  tracks: number;
  seconds: number;
  played: number;
};

export type SessionView = {
  id: number;
  startedMs: number;
  endedMs: number | null;
  plays: number;
};

/** What the list shows. */
export type Source =
  | { kind: "collection" }
  | { kind: "history"; session: number | null }
  | { kind: "node"; id: number };

export function sameSource(a: Source, b: Source): boolean {
  if (a.kind !== b.kind) return false;
  if (a.kind === "history" && b.kind === "history") return a.session === b.session;
  if (a.kind === "node" && b.kind === "node") return a.id === b.id;
  return true;
}

export function sourceKey(source: Source): string {
  if (source.kind === "history") return `history:${source.session ?? "all"}`;
  if (source.kind === "node") return `node:${source.id}`;
  return "collection";
}

/** A row's identity in its list. A playlist can hold one track twice. */
export function rowKey(row: Row): string {
  if (row.entryId != null) return `e${row.entryId}`;
  if (row.playId != null) return `p${row.playId}`;
  return `t${row.id}`;
}

// --- Tree -----------------------------------------------------------------

export type TreeItem = {
  node: NodeView;
  depth: number;
  hasChildren: boolean;
  open: boolean;
  /** Where the search matched in the name, for highlighting. */
  match: [number, number] | null;
};

/**
 * The nodes the tree draws, in order. A closed folder hides its children.
 * With a search, a node shows when its name matches or something inside it
 * does, and every folder on the way is open, whatever was stored.
 */
export function visibleTree(nodes: NodeView[], expanded: Set<number>, search: string): TreeItem[] {
  const children = new Map<number | null, NodeView[]>();
  const ids = new Set(nodes.map((node) => node.id));
  for (const node of nodes) {
    const parent = node.parentId != null && ids.has(node.parentId) ? node.parentId : null;
    const list = children.get(parent) ?? [];
    list.push(node);
    children.set(parent, list);
  }
  const needle = search.trim().toLowerCase();
  const keep = new Set<number>();
  const matches = new Map<number, [number, number]>();
  if (needle) {
    const visit = (node: NodeView): boolean => {
      const at = node.name.toLowerCase().indexOf(needle);
      let shown = at >= 0;
      if (shown) matches.set(node.id, [at, at + needle.length]);
      for (const child of children.get(node.id) ?? []) {
        if (visit(child)) shown = true;
      }
      if (shown) keep.add(node.id);
      return shown;
    };
    for (const top of children.get(null) ?? []) visit(top);
  }
  const out: TreeItem[] = [];
  const walk = (parent: number | null, depth: number) => {
    for (const node of children.get(parent) ?? []) {
      if (needle && !keep.has(node.id)) continue;
      const kids = children.get(node.id) ?? [];
      const hasChildren = needle ? kids.some((kid) => keep.has(kid.id)) : kids.length > 0;
      const open = needle ? hasChildren : expanded.has(node.id);
      out.push({ node, depth, hasChildren, open, match: matches.get(node.id) ?? null });
      if (open) walk(node.id, depth + 1);
    }
  };
  walk(null, 0);
  return out;
}

/** `id` and every node inside it. */
export function descendantsOf(nodes: NodeView[], id: number): Set<number> {
  const out = new Set<number>([id]);
  let grew = true;
  while (grew) {
    grew = false;
    for (const node of nodes) {
      if (node.parentId != null && out.has(node.parentId) && !out.has(node.id)) {
        out.add(node.id);
        grew = true;
      }
    }
  }
  return out;
}

/** The folders above a node, outermost first. */
export function ancestorsOf(nodes: NodeView[], id: number): number[] {
  const byId = new Map(nodes.map((node) => [node.id, node]));
  const out: number[] = [];
  let at = byId.get(id)?.parentId ?? null;
  while (at != null && !out.includes(at)) {
    out.unshift(at);
    at = byId.get(at)?.parentId ?? null;
  }
  return out;
}

/** The names of the folders a node is in, outermost first. */
function folderNames(nodes: NodeView[], node: NodeView): string[] {
  const byId = new Map(nodes.map((item) => [item.id, item]));
  return ancestorsOf(nodes, node.id).map((id) => byId.get(id)?.name ?? "");
}

// --- Pinned playlists ------------------------------------------------------

/** The pinned playlists, in the order they were pinned. A folder is never one. */
export function pinnedNodes(nodes: NodeView[]): NodeView[] {
  return nodes
    .filter((node) => node.pinned != null && node.kind !== "folder")
    .sort((a, b) => (a.pinned ?? 0) - (b.pinned ?? 0) || a.id - b.id);
}

/**
 * The pinned playlist `step` places on from `from`, going round at either end,
 * as the browse knob turns. From one that is not pinned, a step forward lands
 * on the first and a step back on the last.
 */
export function stepPinned(pinned: NodeView[], from: number | null, step: number): NodeView | null {
  const count = pinned.length;
  if (count === 0) return null;
  const at = pinned.findIndex((node) => node.id === from);
  if (step === 0) return at >= 0 ? pinned[at] : null;
  const start = at >= 0 ? at : step > 0 ? -1 : count;
  return pinned[(((start + step) % count) + count) % count];
}

// --- Playlists that play -----------------------------------------------------

/** A deck that plays a track it got from a playlist. */
export type Playing = { deck: number; trackId: number } & LoadedFrom;

/** The decks that play from each playlist, by its id. */
export function playingDecks(playing: Playing[]): Map<number, number[]> {
  const out = new Map<number, number[]>();
  for (const { playlistId, deck } of playing) out.set(playlistId, [...(out.get(playlistId) ?? []), deck]);
  return out;
}

/**
 * The place right after the playing track in a playlist, as an index in
 * `rows`. With both decks playing from it, that is after the later one, so
 * nothing lands between two tracks that are being mixed. `null` when the
 * playlist holds none of them any more.
 */
export function afterPlaying(rows: Row[], playing: Playing[], playlistId: number): number | null {
  const places = playing
    .filter((item) => item.playlistId === playlistId)
    .map((item) => {
      const entry = rows.findIndex((row) => row.entryId === item.entryId);
      // Taken out and put back, it has a new entry.
      return entry >= 0 ? entry : rows.findIndex((row) => row.id === item.trackId);
    });
  const last = Math.max(-1, ...places);
  return last < 0 ? null : last + 1;
}

// --- Adding to a playlist ----------------------------------------------------

/** Where tracks go in the playlist they are added to. */
export type AddPlace = "start" | "playing" | "end";

export type AddChoice = { node: NodeView; label: string };

/**
 * The playlists the menu offers at once: first the ones that play, then the
 * pinned ones. A smart playlist takes no tracks. The label is the name, with
 * its folders when another one here has the same name.
 */
export function addChoices(nodes: NodeView[], playing: Playing[]): { playing: AddChoice[]; pinned: AddChoice[] } {
  const decks = playingDecks(playing);
  const plays = nodes.filter((node) => node.kind === "playlist" && decks.has(node.id));
  const pinned = pinnedNodes(nodes).filter((node) => node.kind === "playlist" && !decks.has(node.id));
  const offered = [...plays, ...pinned];
  const choice = (node: NodeView): AddChoice => {
    const twice = offered.some((other) => other !== node && other.name === node.name);
    return { node, label: twice ? [...folderNames(nodes, node), node.name].join(" / ") : node.name };
  };
  return { playing: plays.map(choice), pinned: pinned.map(choice) };
}

/** Lower case, without accents. */
function folded(text: string): string {
  return text.normalize("NFD").replace(/\p{M}/gu, "").toLowerCase();
}

/**
 * The playlists with every word of `text` in their name or folders, in the
 * order of the tree. Those with all of it in the name come first.
 */
export function findPlaylists(nodes: NodeView[], text: string): { node: NodeView; folders: string }[] {
  const words = folded(text).split(/\s+/).filter(Boolean);
  const all = visibleTree(nodes, new Set(nodes.map((node) => node.id)), "")
    .filter(({ node }) => node.kind === "playlist")
    .map(({ node }) => ({ node, folders: folderNames(nodes, node).join(" / ") }));
  const holds = (where: string) => words.every((word) => folded(where).includes(word));
  const named = all.filter(({ node }) => holds(node.name));
  return [...named, ...all.filter((item) => !named.includes(item) && holds(`${item.folders} ${item.node.name}`))];
}

// --- Columns and sorting --------------------------------------------------

export type ColumnId =
  | "order"
  | "state"
  | "title"
  | "artist"
  | "album"
  | "genre"
  | "bpm"
  | "key"
  | "time"
  | "year"
  | "label"
  | "rating"
  | "colour"
  | "comment"
  | "plays"
  | "lastPlayed"
  | "added"
  | "playedAt"
  | "deck";

export type Column = {
  id: ColumnId;
  label: string;
  width: number;
  /** Number columns line up on the right. */
  numeric?: boolean;
  /** Cannot be hidden from the column menu. */
  fixed?: boolean;
  /** Only in this kind of list. */
  only?: "playlist" | "history";
};

export const COLUMNS: Column[] = [
  { id: "order", label: "#", width: 44, numeric: true, only: "playlist" },
  { id: "state", label: "", width: 52, fixed: true },
  { id: "title", label: "Title", width: 260, fixed: true },
  { id: "artist", label: "Artist", width: 180 },
  { id: "album", label: "Album", width: 160 },
  { id: "genre", label: "Genre", width: 110 },
  { id: "bpm", label: "BPM", width: 64, numeric: true },
  { id: "key", label: "Key", width: 56 },
  { id: "time", label: "Time", width: 60, numeric: true },
  { id: "year", label: "Year", width: 56, numeric: true },
  { id: "label", label: "Label", width: 130 },
  { id: "rating", label: "Rating", width: 84 },
  { id: "colour", label: "Colour", width: 56 },
  { id: "comment", label: "Comment", width: 180 },
  { id: "plays", label: "Plays", width: 56, numeric: true },
  { id: "lastPlayed", label: "Last played", width: 112 },
  { id: "added", label: "Added", width: 96 },
  { id: "playedAt", label: "Played at", width: 112, only: "history" },
  { id: "deck", label: "Deck", width: 48, numeric: true, only: "history" },
];

export const DEFAULT_VISIBLE: ColumnId[] = [
  "order",
  "state",
  "title",
  "artist",
  "genre",
  "bpm",
  "key",
  "time",
  "rating",
  "playedAt",
  "deck",
];

export type Sort = { column: ColumnId; descending: boolean } | null;

function sortValue(row: Row, column: ColumnId): string | number | null {
  switch (column) {
    case "order":
      return row.position ?? null;
    case "state":
      return row.played ? 1 : 0;
    case "title":
      return row.title.toLowerCase();
    case "artist":
      return row.artist.toLowerCase();
    case "album":
      return row.album.toLowerCase();
    case "genre":
      return row.genre.toLowerCase();
    case "bpm":
      return row.bpm;
    case "key":
      return camelotOrder(row.musicalKey);
    case "time":
      return row.durationSeconds;
    case "year":
      return row.year;
    case "label":
      return row.label.toLowerCase();
    case "rating":
      return row.rating;
    case "colour":
      return row.colour;
    case "comment":
      return row.comment.toLowerCase();
    case "plays":
      return row.playCount;
    case "lastPlayed":
      return row.lastPlayedMs;
    case "added":
      return row.addedMs;
    case "playedAt":
      return row.playedMs ?? null;
    case "deck":
      return row.deck ?? null;
  }
}

/**
 * The analyser writes keys like `8A` or `Am`. Sorting by the wheel number
 * puts neighbours together; anything else sorts after, by its text.
 */
export function camelotOrder(key: string | null): string | number | null {
  if (!key) return null;
  const wheel = /^(\d{1,2})([AB])$/i.exec(key.trim());
  if (wheel) return Number(wheel[1]) * 2 + (wheel[2].toUpperCase() === "B" ? 1 : 0);
  return `~${key}`;
}

/** A sorted copy. Empty values go last either way, and ties keep the list order. */
export function sortRows(rows: Row[], sort: Sort): Row[] {
  if (!sort) return rows.slice();
  const direction = sort.descending ? -1 : 1;
  return rows
    .map((row, index) => ({ row, index, value: sortValue(row, sort.column) }))
    .sort((a, b) => {
      const empty = (value: unknown) => value == null || value === "";
      if (empty(a.value) && empty(b.value)) return a.index - b.index;
      if (empty(a.value)) return 1;
      if (empty(b.value)) return -1;
      let order: number;
      if (typeof a.value === "number" && typeof b.value === "number") order = a.value - b.value;
      else order = String(a.value).localeCompare(String(b.value), undefined, { numeric: true });
      return order === 0 ? a.index - b.index : order * direction;
    })
    .map((item) => item.row);
}

/** A click on a header: ascending, then descending, then the list's own order. */
export function nextSort(current: Sort, column: ColumnId): Sort {
  if (column === "order") return null;
  if (!current || current.column !== column) return { column, descending: false };
  if (!current.descending) return { column, descending: true };
  return null;
}

// --- The collection below a list --------------------------------------------

/** How many collection matches show below an open list. */
export const ALSO_CAP = 200;

/**
 * The rows a search finds in the whole collection, below the open list. The
 * host returns them in artist order; this drops the tracks the list already
 * shows and keeps the first `cap`. `more` says that the host had others.
 * Ask the host for `cap + 1` more than the list's distinct tracks, so the
 * tracks dropped here cannot hide that there are more.
 */
export function alsoFound(found: Row[], listed: Row[], cap = ALSO_CAP): { rows: Row[]; more: boolean } {
  const there = new Set(listed.map((row) => row.id));
  const rest = found.filter((row) => !there.has(row.id));
  return { rows: rest.slice(0, cap), more: rest.length > cap };
}

/** The rows a search asks the host for, so that `alsoFound` can fill its cap. */
export function alsoLimit(listed: Row[], cap = ALSO_CAP): number {
  return new Set(listed.map((row) => row.id)).size + cap + 1;
}

/**
 * What a drag that starts on `row` takes: the selected rows of its part of the
 * list, or `row` alone when it is not one of them. That holds with Ctrl too:
 * after a load the cursor is on the next track, not on the one that plays.
 */
export function draggedRows(part: Row[], row: Row, selected: Set<string>): Row[] {
  return selected.has(rowKey(row)) ? part.filter((item) => selected.has(rowKey(item))) : [row];
}

// --- Sets -----------------------------------------------------------------

/**
 * Where the cursor goes after its row is loaded, as a row index in `rows`:
 * the first row below it that is not played, not missing, and not on a deck.
 * `null` when there is none, and the cursor stays.
 */
export function nextAfter(rows: Row[], key: string, onDecks: (number | null)[]): number | null {
  const loaded = new Set(onDecks.filter((id): id is number => id != null));
  const at = rows.findIndex((row) => rowKey(row) === key);
  if (at < 0) return null;
  for (let index = at + 1; index < rows.length; index += 1) {
    const row = rows[index];
    if (!row.played && !row.missing && !loaded.has(row.id)) return index;
  }
  return null;
}

export type Totals = { count: number; seconds: number; left: number; leftSeconds: number };

export function totals(rows: Row[]): Totals {
  let seconds = 0;
  let left = 0;
  let leftSeconds = 0;
  for (const row of rows) {
    const length = row.durationSeconds ?? 0;
    seconds += length;
    if (!row.played) {
      left += 1;
      leftSeconds += length;
    }
  }
  return { count: rows.length, seconds, left, leftSeconds };
}

export function clock(seconds: number | null | undefined): string {
  if (seconds == null || !Number.isFinite(seconds)) return "";
  const whole = Math.max(0, Math.round(seconds));
  const hours = Math.floor(whole / 3600);
  const minutes = Math.floor((whole % 3600) / 60);
  const rest = String(whole % 60).padStart(2, "0");
  return hours > 0 ? `${hours}:${String(minutes).padStart(2, "0")}:${rest}` : `${minutes}:${rest}`;
}

export function dateLabel(ms: number | null | undefined, withTime = false): string {
  if (ms == null) return "";
  const date = new Date(ms);
  const day = date.toLocaleDateString(undefined, { day: "numeric", month: "short", year: "numeric" });
  if (!withTime) return day;
  const time = date.toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit" });
  return `${day} ${time}`;
}

export function sessionLabel(session: SessionView): string {
  const date = new Date(session.startedMs);
  const day = date.toLocaleDateString(undefined, { weekday: "short", day: "numeric", month: "short" });
  const time = date.toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit" });
  return `${day} · ${time}`;
}

/** The list order with the dragged rows taken out and put back at `at`. */
export function moveKeys<T>(order: T[], moved: T[], at: number): T[] {
  const picked = order.filter((item) => moved.includes(item));
  const before = order.slice(0, at).filter((item) => moved.includes(item)).length;
  const rest = order.filter((item) => !moved.includes(item));
  const place = Math.max(0, Math.min(rest.length, at - before));
  return [...rest.slice(0, place), ...picked, ...rest.slice(place)];
}

/** Whether `folder` holds `file`, ignoring case and the kind of slash. */
export function folderHolds(folder: string, file: string): boolean {
  const norm = (path: string) => path.replace(/[\\/]+/g, "/").replace(/\/$/, "").toLowerCase();
  const parent = norm(folder);
  const child = norm(file);
  return parent !== "" && child.startsWith(`${parent}/`);
}

export const COLOURS: { name: string; value: string }[] = [
  { name: "Red", value: "#e5484d" },
  { name: "Orange", value: "#f76b15" },
  { name: "Yellow", value: "#e2b93d" },
  { name: "Green", value: "#46a758" },
  { name: "Teal", value: "#12a594" },
  { name: "Blue", value: "#3e63dd" },
  { name: "Purple", value: "#8e4ec6" },
  { name: "Pink", value: "#d6409f" },
];

export type AnalyseChoice = { label: string; again: boolean; rows: Row[] };

/**
 * What the menu offers for these tracks: only what does something. `again`
 * measures everything anew. No rows means a line that cannot be chosen.
 */
export function analyseChoices(list: Row[]): AnalyseChoice[] {
  const rows = list.filter((row, index) => !row.missing && list.findIndex((other) => other.id === row.id) === index);
  const done = rows.filter((row) => row.analysis === "done");
  // One that waits can still go to the front.
  const todo = rows.filter((row) => row.analysis !== "done" && row.analysis !== "running");
  if (!done.length && !todo.length) {
    return [{ label: rows.length ? "Analysing…" : "Analyse", again: false, rows: [] }];
  }
  if (!todo.length) return [{ label: "Reanalyse", again: true, rows: done }];
  if (!done.length) {
    const waiting = todo.every((row) => row.analysis === "queued");
    return [{ label: waiting ? "Analyse next" : "Analyse", again: false, rows: todo }];
  }
  return [
    { label: `Analyse ${todo.length} missing`, again: false, rows: todo },
    { label: `Reanalyse all ${rows.length}`, again: true, rows },
  ];
}

/** `about 6 min left`, coarse on purpose: tracks differ in length. */
export function timeLeft(seconds: number): string {
  if (seconds < 60) return "less than a minute left";
  const minutes = Math.round(seconds / 60);
  if (minutes < 60) return `about ${minutes} min left`;
  const hours = Math.floor(minutes / 60);
  return minutes % 60 === 0 ? `about ${hours} h left` : `about ${hours} h ${minutes % 60} min left`;
}

/** The line under the list while the analyser works, and null when it does not. */
export function analysisLine(run: AnalysisLive | null): { count: string; title: string; rest: string } | null {
  if (!run || run.done >= run.total) return null;
  if (run.held) {
    return {
      count: "Analysis waits while a deck plays",
      title: "",
      rest: [`${run.total - run.done} left`, run.failed ? `${run.failed} failed` : ""].filter(Boolean).join(" · "),
    };
  }
  const rest = [
    run.leftSeconds == null ? "" : timeLeft(run.leftSeconds),
    run.failed ? `${run.failed} failed` : "",
  ];
  return {
    count: `Analysing ${run.done + 1} of ${run.total}`,
    title: run.title,
    rest: rest.filter(Boolean).join(" · "),
  };
}
