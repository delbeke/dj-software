// The state of the library pane: what is open, what is selected, the stored
// view preferences, and the dialogs. It reads from the host and keeps the
// undo list. The edits are functions over it in trackActions.ts,
// nodeActions.ts, and drop.ts, and the components only draw it.

import { tick, untrack } from "svelte";
import { CatalogueError, HOST_DOWN, type AnalysisLive, type CatalogueQuery, type LoadedFrom } from "../api";
import { keep, stored } from "../prefs";
import { readCollection, readRows, readTree } from "./client";
import type { MenuItem } from "./ContextMenu.svelte";
import {
  alsoFound,
  alsoLimit,
  analysisLine,
  DEFAULT_VISIBLE,
  nextAfter,
  pinnedNodes,
  playingDecks,
  stepPinned,
  rowKey,
  sameSource,
  sessionLabel,
  sortRows,
  sourceKey,
  totals,
  type ColumnId,
  type NodeView,
  type Playing,
  type Row,
  type SessionView,
  type Sort,
  type Source,
} from "./model";
import { Prepared } from "./prepared.svelte";
import type TrackTable from "./TrackTable.svelte";

/** What the pane needs from the window around it. */
export type PaneHost = {
  /** The track on each deck, from the live feed. */
  onDecks: () => (number | null)[];
  /** The decks that play a track from a playlist. */
  playing: () => Playing[];
  /** The live feed's catalogue counter. A change means read again. */
  catalogue: () => number;
  /** The analyser's current run, from the live feed. */
  analysis: () => AnalysisLive | null;
  /** The deck plays and the load lock is on, so it takes no other track. */
  refuses: (deck: number) => boolean;
  /** The DJ plays a deck, so autoplay cannot start. */
  busy: () => boolean;
  load: (deck: number, row: Row, from: LoadedFrom | null) => void;
  connection: (up: boolean) => void;
};

export type Confirm = { title: string; text: string; label: string; run: () => Promise<void> };
export type ImportRequest = {
  paths: string[] | null;
  playlist: { id: number; name: string } | null;
  at: number | null;
};

type Undo = { label: string; run: () => Promise<unknown> };

/** A query that leaves nothing out. */
export const EVERYTHING: CatalogueQuery = { text: "", key: "", minBpm: "", maxBpm: "" };

export function plural(count: number, word: string): string {
  return `${count} ${word}${count === 1 ? "" : "s"}`;
}

/** Made while a component starts, because it registers effects. */
export class Pane {
  readonly host: PaneHost;

  // --- Stored view preferences ---------------------------------------------

  visibleColumns = $state<ColumnId[]>(stored("dj.pane.columns", DEFAULT_VISIBLE));
  widths = $state<Partial<Record<ColumnId, number>>>(stored("dj.pane.widths", {}));
  sorts = $state<Record<string, Sort>>(stored("dj.pane.sorts", {}));
  expanded = $state(new Set<number>(stored<number[]>("dj.pane.expanded", [])));
  historyOpen = $state(stored("dj.pane.history", false));
  treeWidth = $state(stored("dj.pane.treeWidth", 240));

  // --- Catalogue state -----------------------------------------------------

  nodes = $state<NodeView[]>([]);
  sessions = $state<SessionView[]>([]);
  source = $state<Source>(stored("dj.pane.source", { kind: "collection" }));
  rows = $state<Row[]>([]);
  /** What the search finds in the whole collection, below an open list. */
  found = $state<Row[]>([]);
  status = $state("Opening the catalogue…");
  selected = $state(new Set<string>());
  cursor = $state<string | null>(null);
  text = $state("");
  musicalKey = $state("");
  minTempo = $state("");
  maxTempo = $state("");
  treeSearch = $state("");
  /** The node whose name is being typed. */
  renaming = $state<number | null>(null);
  /** Where files held over the window would land. */
  fileTarget = $state<number | "collection" | null>(null);
  /**
   * What the controller's browse knob steps through: the open list's tracks,
   * or the pinned playlists. A press of the knob switches.
   */
  knob = $state<"tracks" | "pinned">("tracks");

  /** The playlist mounted at the right. */
  readonly prepared = new Prepared(() => this.nodes);

  // --- What is on top of the pane ------------------------------------------

  menu = $state<{ items: MenuItem[]; x: number; y: number } | null>(null);
  trackDialog = $state<Row[] | null>(null);
  /** The tracks that wait for a playlist to be chosen. */
  addDialog = $state<Row[] | null>(null);
  nodeDialog = $state<NodeView | null>(null);
  importDialog = $state<ImportRequest | null>(null);
  stickDialog = $state(false);
  stickExport = $state<NodeView | null>(null);
  confirm = $state<Confirm | null>(null);
  notice = $state<{ text: string; undo: boolean; error?: boolean } | null>(null);

  table = $state<ReturnType<typeof TrackTable> | null>(null);
  listSearch = $state<HTMLInputElement | null>(null);

  // --- Worked out from the above -------------------------------------------

  readonly query = $derived<CatalogueQuery>({
    text: this.text,
    key: this.musicalKey,
    minBpm: this.minTempo,
    maxBpm: this.maxTempo,
  });
  readonly filtered = $derived(Object.values(this.query).some((field) => field.trim() !== ""));
  readonly sort = $derived(this.sorts[sourceKey(this.source)] ?? null);
  readonly shown = $derived(sortRows(this.rows, this.sort));
  /** A playlist or the history is open and there are words to look for. */
  readonly split = $derived(this.source.kind !== "collection" && this.query.text.trim() !== "");
  readonly also = $derived(
    this.split ? alsoFound(this.found, this.rows) : { rows: [] as Row[], more: false },
  );
  /** The collection part, sorted the same way as the list above it. */
  readonly alsoShown = $derived(sortRows(this.also.rows, this.sort));
  /** Both parts, in the order the cursor and the browse knob step through them. */
  readonly listed = $derived([...this.shown, ...this.alsoShown]);
  readonly openNode = $derived.by(() => {
    const current = this.source;
    return current.kind === "node" ? (this.nodes.find((node) => node.id === current.id) ?? null) : null;
  });
  readonly openPlaylist = $derived(this.openNode?.kind === "playlist" ? this.openNode : null);
  readonly canMove = $derived(!!this.openPlaylist && !this.openPlaylist.locked);
  readonly canReorder = $derived(this.canMove && this.sort == null);
  readonly sum = $derived(totals(this.shown));
  readonly chosen = $derived(this.listed.filter((row) => this.selected.has(rowKey(row))));
  readonly chosenSum = $derived(totals(this.chosen));
  readonly analysisLine = $derived.by(() => analysisLine(this.host.analysis()));
  readonly genres = $derived([...new Set(this.rows.map((row) => row.genre).filter(Boolean))].sort());
  /** The decks that play from each playlist. */
  readonly playing = $derived.by(() => playingDecks(this.host.playing()));
  readonly pinned = $derived(pinnedNodes(this.nodes));
  /** The knob is on the pinned list. With nothing pinned it is on the tracks. */
  readonly knobOnPinned = $derived(this.knob === "pinned" && this.pinned.length > 0);
  readonly title = $derived.by(() => {
    const current = this.source;
    if (current.kind === "collection") return "Collection";
    if (current.kind === "history") {
      const session = this.sessions.find((item) => item.id === current.session);
      return session ? `History · ${sessionLabel(session)}` : "History";
    }
    return this.openNode?.name ?? "";
  });

  private token = 0;
  private alsoToken = 0;
  private down = $state(false);
  private lastCatalogue = -1;
  private analysing = false;
  private readonly undos: Undo[] = [];
  private noticeTimer: ReturnType<typeof setTimeout> | null = null;

  constructor(host: PaneHost) {
    this.host = host;

    $effect(() => keep("dj.pane.columns", this.visibleColumns));
    $effect(() => keep("dj.pane.widths", this.widths));
    $effect(() => keep("dj.pane.sorts", this.sorts));
    $effect(() => keep("dj.pane.expanded", [...this.expanded]));
    $effect(() => keep("dj.pane.history", this.historyOpen));
    $effect(() => keep("dj.pane.source", this.source));
    $effect(() => keep("dj.pane.treeWidth", this.treeWidth));

    // Search and source changes read after a short pause; the counter reads now.
    $effect(() => {
      void sourceKey(this.source);
      void this.query.text;
      void this.query.key;
      void this.query.minBpm;
      void this.query.maxBpm;
      const handle = setTimeout(() => void this.readList(), 120);
      return () => clearTimeout(handle);
    });

    $effect(() => {
      const value = this.host.catalogue();
      if (value === this.lastCatalogue) return;
      const first = this.lastCatalogue < 0;
      this.lastCatalogue = value;
      if (first) return;
      const handle = setTimeout(() => void this.refresh(), 60);
      return () => clearTimeout(handle);
    });

    // Say it once when a run ends with tracks it could not measure.
    $effect(() => {
      const busy = this.analysisLine != null;
      const failed = this.host.analysis()?.failed ?? 0;
      if (this.analysing && !busy && failed) {
        untrack(() => this.say(`${plural(failed, "track")} could not be analysed. Point at the ! in the list for the reason.`));
      }
      this.analysing = busy;
    });

    $effect(() => {
      if (!this.down) return;
      const handle = setInterval(() => void this.refresh(), 1000);
      return () => clearInterval(handle);
    });
  }

  // --- Reading -------------------------------------------------------------

  async refresh() {
    await Promise.all([this.readList(), this.prepared.read()]);
  }

  /** The tree and the open list. */
  private async readList() {
    const mine = ++this.token;
    const asked = $state.snapshot(this.source) as Source;
    try {
      const [tree, found] = await Promise.all([readTree(), readRows(asked, $state.snapshot(this.query))]);
      if (mine !== this.token) return;
      this.nodes = tree.nodes;
      this.sessions = tree.sessions;
      this.rows = found;
      const split = this.split;
      if (!split) this.found = [];
      const top = sortRows(found, this.sort);
      this.keepSelection([...top, ...(split ? this.alsoShown : [])]);
      this.status = found.length ? "" : this.emptyStatus(asked);
      if (split) void this.readAlso(found);
      if (this.down) {
        this.down = false;
        this.host.connection(true);
      }
    } catch (error) {
      if (mine !== this.token) return;
      if (error instanceof CatalogueError && error.status === 404 && asked.kind === "node") {
        this.open({ kind: "collection" });
        return;
      }
      if (error instanceof CatalogueError && error.status >= 400 && error.status < 500) {
        this.status = error.message;
        return;
      }
      this.down = true;
      this.host.connection(false);
      this.status = HOST_DOWN;
    }
  }

  /**
   * The search across the whole collection, after the open list has shown.
   * It is a second request so a slow one never holds up the list.
   */
  private async readAlso(listed: Row[]) {
    const mine = ++this.alsoToken;
    try {
      const found = await readCollection($state.snapshot(this.query), alsoLimit(listed));
      if (mine !== this.alsoToken || !this.split) return;
      this.found = found;
      this.keepSelection(this.listed);
    } catch {
      // The list above still stands. The next search or edit reads again.
    }
  }

  /**
   * Drop what is gone from the selection. With nothing left, take the first
   * row. `found` is in the order the list shows it.
   */
  private keepSelection(found: Row[]) {
    const present = new Set(found.map(rowKey));
    const kept = new Set([...this.selected].filter((key) => present.has(key)));
    if (kept.size !== this.selected.size) this.selected = kept;
    if (this.cursor != null && !present.has(this.cursor)) this.cursor = null;
    if (this.cursor == null && found.length > 0 && this.selected.size === 0) {
      this.cursor = rowKey(found[0]);
      this.selected = new Set([this.cursor]);
    }
  }

  private emptyStatus(asked: Source): string {
    if (this.split) return "Nothing matches in this list.";
    if (this.filtered) return "Nothing matches.";
    if (asked.kind === "node") return "This playlist is empty. Drag tracks here, or right-click to add files.";
    if (asked.kind === "history") return "Nothing played yet. A track counts after it is heard on the main output.";
    return "The collection is empty. Right-click to add files.";
  }

  open(next: Source) {
    if (sameSource(next, this.source)) return;
    this.source = next;
    this.rows = [];
    this.found = [];
    this.selected = new Set();
    this.cursor = null;
    this.status = "";
  }

  async openAndReveal(next: Source, trackId: number) {
    this.open(next);
    await this.refresh();
    const row = this.shown.find((item) => item.id === trackId);
    if (row) {
      this.selected = new Set([rowKey(row)]);
      this.cursor = rowKey(row);
      await tick();
      this.table?.reveal(this.cursor);
    }
  }

  /** The browse knob was pressed `times` times: switch between the tracks and the pinned list. */
  browsePress(times: number) {
    if (times % 2 === 0) return;
    if (this.knobOnPinned) {
      this.knob = "tracks";
      return;
    }
    if (this.pinned.length === 0) {
      this.knob = "tracks";
      this.say("Nothing is pinned. Right-click a playlist and choose Pin.");
      return;
    }
    this.knob = "pinned";
  }

  /** The browse knob turned: step through the tracks or the pinned playlists. */
  browse(clicks: number) {
    if (clicks === 0) return;
    if (!this.knobOnPinned) {
      this.table?.step(clicks, { shiftKey: false });
      return;
    }
    const current = this.source.kind === "node" ? this.source.id : null;
    const next = stepPinned(this.pinned, current, clicks);
    if (next) this.open({ kind: "node", id: next.id });
  }

  /** Open or close a folder in the tree. Without `want` it switches. */
  toggle(id: number, want?: boolean) {
    const next = new Set(this.expanded);
    if (want ?? !next.has(id)) next.add(id);
    else next.delete(id);
    this.expanded = next;
  }

  /** The rows a command acts on: the selection, or `row` when it is outside it. */
  selection(row?: Row | null): Row[] {
    if (row && !this.selected.has(rowKey(row))) return [row];
    return this.chosen.length ? this.chosen : row ? [row] : [];
  }

  /**
   * Put `row` on `deck`. When it is the cursor's row in the open list, the
   * cursor moves on to the next track to play in that list, so the LOAD
   * button can be pressed again for it. `source` is the list the row is in,
   * when that is not the open one.
   */
  load(deck: number, row: Row, source?: Source) {
    if (row.missing) return;
    if (this.host.refuses(deck)) {
      this.say(`Deck ${deck + 1} is playing and keeps its track`);
      return;
    }
    const key = rowKey(row);
    // A track the search found in the rest of the collection is in no playlist here.
    const list = source ?? (this.shown.some((item) => rowKey(item) === key) ? this.source : null);
    this.host.load(deck, row, list?.kind === "node" ? { playlistId: list.id, entryId: row.entryId ?? null } : null);
    const current = this.cursorRow();
    if (!current || rowKey(current) !== key) return;
    const onDecks = this.host.onDecks().map((id, at) => (at === deck ? row.id : id));
    // Only through the open list: a track the search found in the rest of
    // the collection is not part of the set, so LOAD never steps into it.
    const index = nextAfter(this.shown, key, onDecks);
    if (index == null) return;
    const next = rowKey(this.shown[index]);
    this.selected = new Set([next]);
    this.cursor = next;
    this.table?.reveal(next);
  }

  cursorRow(): Row | null {
    return this.listed.find((row) => rowKey(row) === this.cursor) ?? this.chosen[0] ?? null;
  }

  // --- Notices and undo ----------------------------------------------------

  say(text: string, options: { undo?: boolean; error?: boolean } = {}) {
    this.notice = { text, undo: !!options.undo, error: options.error };
    if (this.noticeTimer) clearTimeout(this.noticeTimer);
    this.noticeTimer = setTimeout(() => (this.notice = null), options.error ? 8000 : 5000);
  }

  /** Report an edit, with the way back when there is one. */
  did(label: string, undo: (() => Promise<unknown>) | null) {
    if (undo) {
      this.undos.push({ label, run: undo });
      if (this.undos.length > 50) this.undos.shift();
    }
    this.say(label, { undo: !!undo });
  }

  /** Run an edit, show why it failed, and read the lists again either way. */
  async act(work: () => Promise<unknown>, failure = "That did not work.") {
    try {
      await work();
    } catch (error) {
      const message = error instanceof Error && error.message && !/^\w+ \d+$/.test(error.message) ? error.message : failure;
      this.say(message, { error: true });
    }
    await this.refresh();
  }

  async undoLast() {
    const last = this.undos.pop();
    if (!last) {
      this.say("Nothing to undo.");
      return;
    }
    await this.act(last.run, "That could not be undone.");
    this.say(`Undone: ${last.label}`);
  }
}
