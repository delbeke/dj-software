// The playlist mounted at the right of the library, to be filled while the
// list beside it shows something else. It has its own rows, selection, and
// cursor. pane.svelte.ts owns one of these and tells it when to read.

import { tick, untrack } from "svelte";
import { CatalogueError } from "../api";
import { keep, stored } from "../prefs";
import { readRows } from "./client";
import { rowKey, totals, type ColumnId, type NodeView, type Row, type Source } from "./model";
import type TrackTable from "./TrackTable.svelte";

/** Always in the playlist's own order, so a track lands where it is dropped. */
export const PREPARED_COLUMNS: ColumnId[] = ["order", "state", "title", "artist", "bpm", "key", "time"];

const WIDTHS: Partial<Record<ColumnId, number>> = { order: 32, state: 44, title: 160, artist: 92, bpm: 50, key: 44, time: 50 };

/** Made while a component starts, because it registers effects. */
export class Prepared {
  id = $state<number | null>(stored("dj.pane.prepared", null));
  width = $state(stored("dj.pane.preparedWidth", 490));
  widths = $state<Partial<Record<ColumnId, number>>>(stored("dj.pane.preparedWidths", WIDTHS));

  rows = $state<Row[]>([]);
  selected = $state(new Set<string>());
  cursor = $state<string | null>(null);
  status = $state("");
  table = $state<ReturnType<typeof TrackTable> | null>(null);

  private readonly nodes: () => NodeView[];
  /** Null while nothing is mounted, and until the tree has been read. */
  readonly node = $derived.by(() => this.nodes().find((node) => node.id === this.id && node.kind === "playlist") ?? null);
  readonly takes = $derived(this.node != null && !this.node.locked);
  readonly source = $derived<Source>({ kind: "node", id: this.id ?? 0 });
  readonly sum = $derived(totals(this.rows));

  private token = 0;

  constructor(nodes: () => NodeView[]) {
    this.nodes = nodes;
    $effect(() => keep("dj.pane.prepared", this.id));
    $effect(() => keep("dj.pane.preparedWidth", this.width));
    $effect(() => keep("dj.pane.preparedWidths", this.widths));
    $effect(() => {
      void this.id;
      untrack(() => void this.read());
    });
  }

  /** Mount a playlist, or nothing. */
  show(id: number | null) {
    if (id === this.id) return;
    this.id = id;
    this.rows = [];
    this.selected = new Set();
    this.cursor = null;
    this.status = "";
  }

  async read() {
    const mine = ++this.token;
    const { id } = this;
    if (id == null) return;
    try {
      const rows = await readRows({ kind: "node", id }, { text: "", key: "", minBpm: "", maxBpm: "" });
      if (mine !== this.token) return;
      const present = new Set(rows.map(rowKey));
      this.rows = rows;
      this.selected = new Set([...this.selected].filter((key) => present.has(key)));
      if (this.cursor != null && !present.has(this.cursor)) this.cursor = null;
      this.status = rows.length ? "" : "This playlist is empty. Drag tracks here.";
    } catch (error) {
      // It was deleted. With the host away the list stands, and is read again later.
      if (mine === this.token && error instanceof CatalogueError && error.status === 404) this.show(null);
    }
  }

  /** The rows a command acts on: the selection, or `row` when it is outside it. */
  selection(row?: Row | null): Row[] {
    if (row && !this.selected.has(rowKey(row))) return [row];
    return this.rows.filter((item) => this.selected.has(rowKey(item)));
  }

  cursorRow(): Row | null {
    return this.rows.find((row) => rowKey(row) === this.cursor) ?? null;
  }

  /** Select entries that were just put here, and scroll to them. */
  async reveal(entries: number[]) {
    if (!entries.length) return;
    const keys = entries.map((id) => `e${id}`);
    this.selected = new Set(keys);
    this.cursor = keys[keys.length - 1];
    await tick();
    this.table?.reveal(this.cursor);
  }
}
