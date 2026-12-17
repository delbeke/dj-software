<script lang="ts">
  import { onMount, tick } from "svelte";
  import { CatalogueError, type CatalogueQuery } from "../api";
  import {
    analyseNode,
    analyseTracks,
    createNode,
    deleteNode,
    deleteSession,
    duplicateNode,
    editNode,
    editTracks,
    exportNode,
    insertEntries,
    moveEntries,
    moveNode,
    orderEntries,
    readDetails,
    readRows,
    readTree,
    removeEntries,
    removePlays,
    resetNodePlayed,
    revealTrack,
    setPlayed,
    type ImportResult,
    type NodeChange,
    type TrackChange,
  } from "./client";
  import ContextMenu, { type MenuItem } from "./ContextMenu.svelte";
  import { drag, type DragHandlers, type DragPayload, type DropTarget } from "./drag.svelte";
  import ImportDialog from "./ImportDialog.svelte";
  import Modal from "./Modal.svelte";
  import {
    clock,
    COLOURS,
    COLUMNS,
    DEFAULT_VISIBLE,
    descendantsOf,
    nextSort,
    nextUp,
    playlistTargets,
    rowKey,
    sameSource,
    sessionLabel,
    sortRows,
    sourceKey,
    totals,
    type ColumnId,
    type NodeKind,
    type NodeView,
    type Row,
    type SessionView,
    type Sort,
    type Source,
  } from "./model";
  import { onFilesDropped, pickSavePath } from "./native";
  import NodeDialog from "./NodeDialog.svelte";
  import TrackDialog from "./TrackDialog.svelte";
  import TrackTable from "./TrackTable.svelte";
  import Tree, { type TreeTarget } from "./Tree.svelte";

  let {
    onDecks,
    catalogue,
    onload,
    onconnection,
  }: {
    /** The track on each deck, from the live feed. */
    onDecks: (number | null)[];
    /** The live feed's catalogue counter. A change means read again. */
    catalogue: number;
    onload: (deck: number, row: Row) => void;
    onconnection: (up: boolean) => void;
  } = $props();

  // --- Stored view preferences -------------------------------------------

  function stored<T>(key: string, fallback: T): T {
    try {
      const text = localStorage.getItem(key);
      return text ? (JSON.parse(text) as T) : fallback;
    } catch {
      return fallback;
    }
  }

  function keep(key: string, value: unknown) {
    try {
      localStorage.setItem(key, JSON.stringify(value));
    } catch {
      // A full or blocked store only loses the preference.
    }
  }

  let visibleColumns = $state<ColumnId[]>(stored("dj.pane.columns", DEFAULT_VISIBLE));
  let widths = $state<Partial<Record<ColumnId, number>>>(stored("dj.pane.widths", {}));
  let sorts = $state<Record<string, Sort>>(stored("dj.pane.sorts", {}));
  let expanded = $state(new Set<number>(stored<number[]>("dj.pane.expanded", [])));
  let historyOpen = $state(stored("dj.pane.history", false));
  let treeWidth = $state(stored("dj.pane.treeWidth", 240));

  // --- Catalogue state ----------------------------------------------------

  let nodes = $state<NodeView[]>([]);
  let sessions = $state<SessionView[]>([]);
  let source = $state<Source>(stored("dj.pane.source", { kind: "collection" }));
  let rows = $state<Row[]>([]);
  let status = $state("Opening the catalogue…");
  let selected = $state(new Set<string>());
  let cursor = $state<string | null>(null);
  let text = $state("");
  let musicalKey = $state("");
  let minTempo = $state("");
  let maxTempo = $state("");
  let treeSearch = $state("");
  let renaming = $state<number | null>(null);
  let fileTarget = $state<number | "collection" | null>(null);

  let menu = $state<{ items: MenuItem[]; x: number; y: number } | null>(null);
  let trackDialog = $state<Row[] | null>(null);
  let nodeDialog = $state<NodeView | null>(null);
  let importDialog = $state<{ paths: string[] | null; playlist: { id: number; name: string } | null; at: number | null } | null>(
    null,
  );
  let confirm = $state<{ title: string; text: string; label: string; run: () => Promise<void> } | null>(null);
  let notice = $state<{ text: string; undo: boolean; error?: boolean } | null>(null);

  let table = $state<ReturnType<typeof TrackTable> | null>(null);
  let listSearch = $state<HTMLInputElement | null>(null);

  const query = $derived<CatalogueQuery>({ text, key: musicalKey, minBpm: minTempo, maxBpm: maxTempo });
  const filtered = $derived(
    text.trim() !== "" || musicalKey.trim() !== "" || minTempo.trim() !== "" || maxTempo.trim() !== "",
  );
  const sort = $derived(sorts[sourceKey(source)] ?? null);
  const shown = $derived(sortRows(rows, sort));
  const openNode = $derived.by(() => {
    const current = source;
    return current.kind === "node" ? (nodes.find((node) => node.id === current.id) ?? null) : null;
  });
  const openPlaylist = $derived(openNode?.kind === "playlist" ? openNode : null);
  const canMove = $derived(!!openPlaylist && !openPlaylist.locked);
  const canReorder = $derived(canMove && sort == null);
  const nextIndex = $derived(source.kind === "node" && sort == null ? nextUp(shown, onDecks) : null);
  const nextKey = $derived(nextIndex != null ? rowKey(shown[nextIndex]) : null);
  const sum = $derived(totals(shown));
  const chosen = $derived(shown.filter((row) => selected.has(rowKey(row))));
  const chosenSum = $derived(totals(chosen));
  const genres = $derived([...new Set(rows.map((row) => row.genre).filter(Boolean))].sort());
  const targets = $derived(playlistTargets(nodes));

  const title = $derived.by(() => {
    if (source.kind === "collection") return "Collection";
    if (source.kind === "history") {
      const session = sessions.find((item) => item.id === (source as { session: number | null }).session);
      return session ? `History · ${sessionLabel(session)}` : "History";
    }
    return openNode?.name ?? "";
  });

  $effect(() => keep("dj.pane.columns", visibleColumns));
  $effect(() => keep("dj.pane.widths", widths));
  $effect(() => keep("dj.pane.sorts", sorts));
  $effect(() => keep("dj.pane.expanded", [...expanded]));
  $effect(() => keep("dj.pane.history", historyOpen));
  $effect(() => keep("dj.pane.source", source));
  $effect(() => keep("dj.pane.treeWidth", treeWidth));

  // --- Reading --------------------------------------------------------------

  let token = 0;
  let down = false;

  async function refresh() {
    const mine = ++token;
    const asked = $state.snapshot(source) as Source;
    try {
      const [tree, found] = await Promise.all([readTree(), readRows(asked, $state.snapshot(query))]);
      if (mine !== token) return;
      nodes = tree.nodes;
      sessions = tree.sessions;
      rows = found;
      const present = new Set(found.map(rowKey));
      const kept = new Set([...selected].filter((key) => present.has(key)));
      if (kept.size !== selected.size) selected = kept;
      if (cursor != null && !present.has(cursor)) cursor = null;
      if (cursor == null && found.length > 0 && selected.size === 0) {
        cursor = rowKey(sortRows(found, sort)[0]);
        selected = new Set([cursor]);
      }
      status = found.length
        ? ""
        : filtered
          ? "Nothing matches."
          : asked.kind === "node"
            ? "This playlist is empty. Drag tracks here, or right-click to add files."
            : asked.kind === "history"
              ? "Nothing played yet. A track counts after it is heard on the main output."
              : "The collection is empty. Right-click to add files.";
      if (down) {
        down = false;
        onconnection(true);
      }
    } catch (error) {
      if (mine !== token) return;
      if (error instanceof CatalogueError && error.status === 404 && asked.kind === "node") {
        open({ kind: "collection" });
        return;
      }
      if (error instanceof CatalogueError && error.status >= 400 && error.status < 500) {
        status = error.message;
        return;
      }
      down = true;
      onconnection(false);
      status = "The host is not running. Start it with dj-host screen.";
    }
  }

  // Search and source changes read after a short pause; the counter reads now.
  $effect(() => {
    void sourceKey(source);
    void query.text;
    void query.key;
    void query.minBpm;
    void query.maxBpm;
    const handle = setTimeout(() => void refresh(), 120);
    return () => clearTimeout(handle);
  });

  let lastCatalogue = -1;
  $effect(() => {
    const value = catalogue;
    if (value === lastCatalogue) return;
    const first = lastCatalogue < 0;
    lastCatalogue = value;
    if (first) return;
    const handle = setTimeout(() => void refresh(), 60);
    return () => clearTimeout(handle);
  });

  $effect(() => {
    if (!down) return;
    const handle = setInterval(() => void refresh(), 1000);
    return () => clearInterval(handle);
  });

  function open(next: Source) {
    if (sameSource(next, source)) return;
    source = next;
    rows = [];
    selected = new Set();
    cursor = null;
    status = "";
  }

  // --- Notices and undo -----------------------------------------------------

  type Undo = { label: string; run: () => Promise<unknown> };
  const undos: Undo[] = [];
  let noticeTimer: ReturnType<typeof setTimeout> | null = null;

  function say(text: string, options: { undo?: boolean; error?: boolean } = {}) {
    notice = { text, undo: !!options.undo, error: options.error };
    if (noticeTimer) clearTimeout(noticeTimer);
    noticeTimer = setTimeout(() => (notice = null), options.error ? 8000 : 5000);
  }

  function did(label: string, undo: (() => Promise<unknown>) | null) {
    if (undo) {
      undos.push({ label, run: undo });
      if (undos.length > 50) undos.shift();
    }
    say(label, { undo: !!undo });
  }

  async function act(work: () => Promise<unknown>, failure = "That did not work.") {
    try {
      await work();
    } catch (error) {
      const message = error instanceof Error && error.message && !/^\w+ \d+$/.test(error.message) ? error.message : failure;
      say(message, { error: true });
    }
    await refresh();
  }

  async function undoLast() {
    const last = undos.pop();
    if (!last) {
      say("Nothing to undo.");
      return;
    }
    await act(last.run, "That could not be undone.");
    say(`Undone: ${last.label}`);
  }

  // --- Tracks ---------------------------------------------------------------

  function selection(row?: Row | null): Row[] {
    if (row && !selected.has(rowKey(row))) return [row];
    return chosen.length ? chosen : row ? [row] : [];
  }

  function uniqueTracks(list: Row[]): number[] {
    return [...new Set(list.map((row) => row.id))];
  }

  function plural(count: number, word: string): string {
    return `${count} ${word}${count === 1 ? "" : "s"}`;
  }

  async function removeFromPlaylist(list: Row[]) {
    const playlist = openPlaylist;
    if (!playlist || playlist.locked) return;
    const entries = list
      .filter((row) => row.entryId != null)
      .map((row) => ({ entry: row.entryId as number, track: row.id, position: row.position ?? 0 }))
      .sort((a, b) => a.position - b.position);
    if (!entries.length) return;
    await act(async () => {
      await removeEntries(
        playlist.id,
        entries.map((item) => item.entry),
      );
      did(`Removed ${plural(entries.length, "track")} from ${playlist.name}`, async () => {
        for (const item of entries) await insertEntries(playlist.id, [item.track], item.position);
      });
    });
  }

  function removeFromHistory(list: Row[]) {
    const plays = list.map((row) => row.playId).filter((id): id is number => id != null);
    if (!plays.length) return;
    confirm = {
      title: "Remove from history",
      text: `Forget ${plural(plays.length, "play")}? The played mark on the tracks stays.`,
      label: "Remove",
      run: () =>
        act(async () => {
          await removePlays(plays);
          say(`Removed ${plural(plays.length, "play")} from the history`);
        }),
    };
  }

  async function markPlayed(list: Row[], played: boolean) {
    const ids = uniqueTracks(list);
    const before = new Map(list.map((row) => [row.id, row.played]));
    await act(async () => {
      await setPlayed(ids, played);
      did(`Marked ${plural(ids.length, "track")} ${played ? "played" : "not played"}`, async () => {
        const was = ids.filter((id) => before.get(id));
        const wasNot = ids.filter((id) => !before.get(id));
        if (was.length) await setPlayed(was, true);
        if (wasNot.length) await setPlayed(wasNot, false);
      });
    });
  }

  async function editField<K extends "rating" | "colour">(list: Row[], field: K, value: Row[K], label: string) {
    const ids = uniqueTracks(list);
    const before = list.map((row) => ({ id: row.id, value: row[field] }));
    await act(async () => {
      await editTracks(ids, { [field]: value } as TrackChange);
      did(label, async () => {
        for (const item of before) await editTracks([item.id], { [field]: item.value } as TrackChange);
      });
    });
  }

  async function saveTracks(list: Row[], change: TrackChange) {
    const ids = uniqueTracks(list);
    const fields = Object.keys(change) as (keyof TrackChange)[];
    const before = list.map((row) => {
      const old: TrackChange = {};
      for (const field of fields) {
        if (field === "key") old.key = row.musicalKey;
        else (old as Record<string, unknown>)[field] = row[field as keyof Row];
      }
      return { id: row.id, old };
    });
    await editTracks(ids, change);
    did(`Edited ${plural(ids.length, "track")}`, async () => {
      for (const item of before) await editTracks([item.id], item.old);
    });
    await refresh();
  }

  async function addTo(playlist: NodeView, list: Row[]) {
    const tracks = list.map((row) => row.id);
    await act(async () => {
      const added = await insertEntries(playlist.id, tracks);
      did(`Added ${plural(tracks.length, "track")} to ${playlist.name}`, () =>
        removeEntries(playlist.id, added.entryIds),
      );
    });
  }

  async function newPlaylistFrom(list: Row[]) {
    const parent = openNode && openNode.kind !== "folder" ? openNode.parentId : null;
    await act(async () => {
      const created = await createNode(parent, "playlist", freeName(parent, "New playlist"));
      await insertEntries(created.id, list.map((row) => row.id));
      if (parent != null) expanded = new Set([...expanded, parent]);
      did(`Made a playlist of ${plural(list.length, "track")}`, () => deleteNode(created.id));
      await refresh();
      renaming = created.id;
    });
  }

  async function analyse(list: Row[], force: boolean) {
    const ids = uniqueTracks(list);
    await act(async () => {
      await analyseTracks(ids, force);
      say(force ? `Measuring ${plural(ids.length, "track")} again` : `Analysing ${plural(ids.length, "track")}`);
    });
  }

  async function adoptSort() {
    const playlist = openPlaylist;
    if (!playlist || playlist.locked || sort == null) return;
    if (filtered) {
      say("Clear the search first, so every track gets a place.");
      return;
    }
    const before = rows.map((row) => row.entryId as number);
    const after = shown.map((row) => row.entryId as number);
    await act(async () => {
      await orderEntries(playlist.id, after);
      sorts = { ...sorts, [sourceKey(source)]: null };
      did(`${playlist.name} now plays in this order`, () => orderEntries(playlist.id, before));
    });
  }

  function onSort(column: ColumnId) {
    sorts = { ...sorts, [sourceKey(source)]: nextSort(sort, column) };
  }

  function toggleColumn(id: ColumnId) {
    if (visibleColumns.includes(id)) {
      visibleColumns = visibleColumns.filter((column) => column !== id);
    } else {
      const order = COLUMNS.map((column) => column.id);
      visibleColumns = [...visibleColumns, id].sort((a, b) => order.indexOf(a) - order.indexOf(b));
    }
  }

  function headerMenu(event: MouseEvent) {
    const items: MenuItem[] = COLUMNS.filter((column) => !column.fixed && column.id !== "state").map((column) => ({
      label: column.label === "#" ? "# (your order)" : column.label,
      checked: visibleColumns.includes(column.id),
      action: () => toggleColumn(column.id),
    }));
    items.push({ separator: true });
    if (openPlaylist && sort) {
      items.push({ label: "Use this sort as the order", disabled: openPlaylist.locked, action: () => void adoptSort() });
    }
    items.push({ label: "Reset column widths", action: () => (widths = {}) });
    menu = { items, x: event.clientX, y: event.clientY };
  }

  async function trackMenu(event: MouseEvent, row: Row | null) {
    const list = selection(row);
    if (!row || list.length === 0) {
      menu = { items: listMenu(), x: event.clientX, y: event.clientY };
      return;
    }
    const single = list.length === 1 ? list[0] : null;
    const allPlayed = list.every((item) => item.played);
    const ratingNow = list.every((item) => item.rating === list[0].rating) ? list[0].rating : -1;
    const colourNow = list.every((item) => item.colour === list[0].colour) ? list[0].colour : undefined;
    const addItems: MenuItem[] = targets.length
      ? targets.map(({ node, path }) => ({
          label: path,
          disabled: node.locked,
          hint: node.locked ? "locked" : undefined,
          action: () => void addTo(node, list),
        }))
      : [{ label: "No playlists yet", disabled: true }];
    addItems.push({ separator: true }, { label: "New playlist from selection", action: () => void newPlaylistFrom(list) });
    const items: MenuItem[] = [];
    if (single) {
      items.push(
        { label: "Load on deck 1", hint: "Ctrl+1", disabled: single.missing, action: () => onload(0, single) },
        { label: "Load on deck 2", hint: "Ctrl+2", disabled: single.missing, action: () => onload(1, single) },
        { separator: true },
      );
    }
    items.push({ label: "Add to playlist", items: addItems });
    if (source.kind === "node" && openPlaylist) {
      items.push({
        label: "Remove from playlist",
        hint: "Del",
        disabled: openPlaylist.locked,
        danger: true,
        action: () => void removeFromPlaylist(list),
      });
    }
    if (source.kind === "history") {
      items.push({ label: "Remove from history", hint: "Del", danger: true, action: () => removeFromHistory(list) });
    }
    items.push(
      { separator: true },
      allPlayed
        ? { label: "Mark as not played", action: () => void markPlayed(list, false) }
        : { label: "Mark as played", action: () => void markPlayed(list, true) },
      {
        label: "Rating",
        items: [0, 1, 2, 3, 4, 5].map((stars) => ({
          label: stars === 0 ? "No rating" : "★".repeat(stars),
          checked: ratingNow === stars,
          action: () => void editField(list, "rating", stars, stars ? `Rated ${"★".repeat(stars)}` : "Cleared the rating"),
        })),
      },
      {
        label: "Colour",
        items: [
          { label: "None", swatch: null, checked: colourNow === null, action: () => void editField(list, "colour", null, "Cleared the colour") },
          ...COLOURS.map((choice) => ({
            label: choice.name,
            swatch: choice.value,
            action: () => void editField(list, "colour", choice.value, `Coloured ${choice.name.toLowerCase()}`),
          })),
        ],
      },
      { separator: true },
      { label: "Analyse", action: () => void analyse(list, false) },
      { label: "Analyse again from scratch", action: () => void analyse(list, true) },
      { separator: true },
      { label: single ? "Edit track…" : `Edit ${list.length} tracks…`, hint: "Ctrl+E", action: () => (trackDialog = list) },
    );
    if (single) {
      items.push({
        label: "Show in Explorer",
        disabled: single.missing,
        action: () => void act(() => revealTrack(single.id), "The file could not be shown."),
      });
      let holders: MenuItem[] = [{ label: "Looking…", disabled: true }];
      try {
        const details = await readDetails(single.id);
        holders = details.playlists.length
          ? details.playlists.map((id) => {
              const node = nodes.find((item) => item.id === id);
              return { label: node?.name ?? `#${id}`, action: () => openAndReveal({ kind: "node", id }, single.id) };
            })
          : [{ label: "In no playlist", disabled: true }];
      } catch {
        holders = [{ label: "Could not look", disabled: true }];
      }
      items.push({ label: "Show in playlists", items: holders });
    }
    if (openPlaylist && sort) {
      items.push({ separator: true }, { label: "Use this sort as the order", disabled: openPlaylist.locked, action: () => void adoptSort() });
    }
    menu = { items, x: event.clientX, y: event.clientY };
  }

  async function openAndReveal(next: Source, trackId: number) {
    open(next);
    await refresh();
    const row = shown.find((item) => item.id === trackId);
    if (row) {
      selected = new Set([rowKey(row)]);
      cursor = rowKey(row);
      await tick();
      table?.reveal(cursor);
    }
  }

  function listMenu(): MenuItem[] {
    const items: MenuItem[] = [];
    if (source.kind === "collection" || openPlaylist) {
      items.push({
        label: openPlaylist ? `Add files to ${openPlaylist.name}…` : "Add files…",
        disabled: openPlaylist?.locked,
        action: () => startImport(null),
      });
    }
    if (openPlaylist && sort) {
      items.push({ label: "Use this sort as the order", disabled: openPlaylist.locked, action: () => void adoptSort() });
    }
    if (shown.length) {
      items.push({ label: "Select all", hint: "Ctrl+A", action: () => (selected = new Set(shown.map(rowKey))) });
    }
    return items.length ? items : [{ label: "Nothing to do here", disabled: true }];
  }

  function startImport(paths: string[] | null, into: NodeView | null = openPlaylist, at: number | null = null) {
    const playlist = into && into.kind === "playlist" && !into.locked ? { id: into.id, name: into.name } : null;
    importDialog = { paths, playlist, at };
  }

  function imported(result: ImportResult) {
    const playlist = importDialog?.playlist;
    if (result.trackIds.length) {
      did(
        `Added ${plural(result.trackIds.length, "track")}${playlist ? ` to ${playlist.name}` : ""}`,
        playlist && result.entryIds.length ? () => removeEntries(playlist.id, result.entryIds) : null,
      );
    }
    void refresh();
  }

  // --- Tree -------------------------------------------------------------------

  function freeName(parent: number | null, wanted: string): string {
    const taken = new Set(
      nodes.filter((node) => node.parentId === parent).map((node) => node.name.toLowerCase()),
    );
    if (!taken.has(wanted.toLowerCase())) return wanted;
    for (let n = 2; ; n += 1) {
      const name = `${wanted} ${n}`;
      if (!taken.has(name.toLowerCase())) return name;
    }
  }

  async function create(parent: number | null, kind: NodeKind) {
    const base = kind === "folder" ? "New folder" : kind === "smart" ? "New smart playlist" : "New playlist";
    await act(async () => {
      const created = await createNode(parent, kind, freeName(parent, base));
      if (parent != null) expanded = new Set([...expanded, parent]);
      did(`Made ${base.toLowerCase().replace("new ", "a ")}`, () => deleteNode(created.id));
      await refresh();
      if (kind !== "folder") open({ kind: "node", id: created.id });
      const node = nodes.find((item) => item.id === created.id);
      if (kind === "smart" && node) nodeDialog = node;
      else renaming = created.id;
    });
  }

  async function rename(id: number, name: string) {
    if (renaming !== id) return;
    renaming = null;
    const node = nodes.find((item) => item.id === id);
    const trimmed = name.trim();
    if (!node || !trimmed || trimmed === node.name) return;
    const old = node.name;
    await act(async () => {
      await editNode(id, { name: trimmed });
      did(`Renamed ${old} to ${trimmed}`, () => editNode(id, { name: old }));
    });
  }

  async function saveNode(node: NodeView, change: NodeChange) {
    const before: NodeChange = {
      name: node.name,
      notes: node.notes,
      colour: node.colour,
      locked: node.locked,
      ...(node.query ? { query: node.query } : {}),
    };
    await editNode(node.id, change);
    did(`Saved ${change.name ?? node.name}`, async () => {
      // Unlock first so the rest of the old fields can go back.
      await editNode(node.id, { locked: false });
      await editNode(node.id, before);
    });
    await refresh();
  }

  function remove(node: NodeView) {
    const inside = node.kind === "folder" ? descendantsOf(nodes, node.id).size - 1 : 0;
    confirm = {
      title: `Delete ${node.kind === "folder" ? "folder" : "playlist"}`,
      text:
        node.kind === "folder"
          ? `Delete ${node.name}${inside ? ` and the ${plural(inside, "playlist")} and folders inside it` : ""}? The tracks stay in your collection.`
          : `Delete ${node.name}? The tracks stay in your collection.`,
      label: "Delete",
      run: () =>
        act(async () => {
          await deleteNode(node.id);
          if (source.kind === "node" && descendantsOf(nodes, node.id).has(source.id)) open({ kind: "collection" });
          say(`Deleted ${node.name}`);
        }),
    };
  }

  async function resetPlayed(target: TreeTarget) {
    if (target.kind === "node" && target.node.kind === "folder") {
      const node = target.node;
      confirm = {
        title: "Reset played state",
        text: `Clear the played mark on every track in ${node.name}? The history stays.`,
        label: "Reset",
        run: () =>
          act(async () => {
            const done = await resetNodePlayed(node.id);
            say(`Cleared the played mark on ${plural(done.tracks, "track")}`);
          }),
      };
      return;
    }
    const asked: Source =
      target.kind === "node"
        ? { kind: "node", id: target.node.id }
        : target.kind === "session"
          ? { kind: "history", session: target.id }
          : target.kind === "history"
            ? { kind: "history", session: null }
            : { kind: "collection" };
    await act(async () => {
      const list = await readRows(asked, { text: "", key: "", minBpm: "", maxBpm: "" });
      const was = [...new Set(list.filter((row) => row.played).map((row) => row.id))];
      if (!was.length) {
        say("Nothing in there is marked played.");
        return;
      }
      await setPlayed(was, false);
      did(`Cleared the played mark on ${plural(was.length, "track")}`, () => setPlayed(was, true));
    });
  }

  async function exportPlaylist(node: NodeView) {
    const path = await pickSavePath(node.name);
    if (!path) return;
    await act(async () => {
      const written = await exportNode(node.id, path);
      say(`Wrote ${plural(written.written, "track")}${written.skipped ? `, ${written.skipped} missing left out` : ""}`);
    });
  }

  function treeMenu(event: MouseEvent, target: TreeTarget) {
    const items: MenuItem[] = [];
    const creating = (parent: number | null): MenuItem[] => [
      { label: "New playlist", action: () => void create(parent, "playlist") },
      { label: "New folder", action: () => void create(parent, "folder") },
      { label: "New smart playlist", action: () => void create(parent, "smart") },
    ];
    if (target.kind === "empty") {
      items.push(...creating(null));
    } else if (target.kind === "collection") {
      items.push(
        { label: "Add files…", action: () => startImport(null, null) },
        { label: "Analyse what is missing", action: () => void act(async () => {
          const list = await readRows({ kind: "collection" }, { text: "", key: "", minBpm: "", maxBpm: "" });
          const waiting = list.filter((row) => row.analysis !== "done" && !row.missing).map((row) => row.id);
          await analyseTracks(waiting, false);
          say(`Analysing ${plural(waiting.length, "track")}`);
        }) },
        { separator: true },
        { label: "Reset played state", action: () => {
          confirm = {
            title: "Reset played state",
            text: "Clear the played mark on every track in the collection? The history stays.",
            label: "Reset",
            run: () => resetPlayed({ kind: "collection" }),
          };
        } },
        { separator: true },
        ...creating(null),
      );
    } else if (target.kind === "history") {
      items.push(
        { label: "Reset played state of these tracks", action: () => void resetPlayed(target) },
        { separator: true },
        {
          label: "Clear the whole history…",
          danger: true,
          disabled: sessions.length === 0,
          action: () => {
            confirm = {
              title: "Clear history",
              text: `Forget ${plural(sessions.length, "session")} and every play in them? Played marks stay.`,
              label: "Clear",
              run: () =>
                act(async () => {
                  for (const session of sessions) await deleteSession(session.id);
                  if (source.kind === "history") open({ kind: "history", session: null });
                  say("History cleared");
                }),
            };
          },
        },
      );
    } else if (target.kind === "session") {
      const session = sessions.find((item) => item.id === target.id);
      items.push(
        { label: "Reset played state of these tracks", action: () => void resetPlayed(target) },
        { separator: true },
        {
          label: "Delete this session…",
          danger: true,
          action: () => {
            confirm = {
              title: "Delete session",
              text: `Forget ${session ? sessionLabel(session) : "this session"} and its ${plural(session?.plays ?? 0, "play")}? Played marks stay.`,
              label: "Delete",
              run: () =>
                act(async () => {
                  await deleteSession(target.id);
                  if (source.kind === "history" && source.session === target.id) open({ kind: "history", session: null });
                  say("Session deleted");
                }),
            };
          },
        },
      );
    } else {
      const node = target.node;
      if (node.kind === "folder") {
        items.push(...creating(node.id), { separator: true });
      }
      if (node.kind === "playlist") {
        items.push({ label: "Add files…", disabled: node.locked, action: () => startImport(null, node) }, { separator: true });
      }
      items.push(
        { label: "Rename", hint: "F2", disabled: node.locked, action: () => (renaming = node.id) },
        { label: node.kind === "smart" ? "Edit search and info…" : "Edit info…", action: () => (nodeDialog = node) },
        { label: "Duplicate", action: () => void act(async () => {
          const copy = await duplicateNode(node.id);
          did(`Duplicated ${node.name}`, () => deleteNode(copy.id));
        }) },
      );
      if (node.kind === "playlist") {
        items.push({
          label: node.locked ? "Unlock" : "Lock",
          action: () => void act(async () => {
            await editNode(node.id, { locked: !node.locked });
            did(`${node.locked ? "Unlocked" : "Locked"} ${node.name}`, () => editNode(node.id, { locked: node.locked }));
          }),
        });
      }
      items.push(
        { separator: true },
        { label: "Reset played state", action: () => void resetPlayed(target) },
        { label: "Analyse all", action: () => void act(async () => {
          const done = await analyseNode(node.id, false);
          say(`Analysing ${plural(done.tracks, "track")}`);
        }) },
        { label: "Analyse all again from scratch", action: () => void act(async () => {
          const done = await analyseNode(node.id, true);
          say(`Measuring ${plural(done.tracks, "track")} again`);
        }) },
      );
      if (node.kind !== "folder") {
        items.push({ label: "Export as M3U…", action: () => void exportPlaylist(node) });
      }
      items.push({ separator: true }, { label: "Delete…", hint: "Del", danger: true, disabled: node.locked, action: () => remove(node) });
    }
    menu = { items, x: event.clientX, y: event.clientY };
  }

  function treeKey(key: "delete" | "rename" | "focus-list", target: TreeTarget) {
    if (key === "focus-list") {
      table?.focus();
      return;
    }
    if (target.kind !== "node" || target.node.locked) return;
    if (key === "rename") renaming = target.node.id;
    else remove(target.node);
  }

  // --- Drag and drop ----------------------------------------------------------

  function nodeFrom(element: Element | null): { line: HTMLElement; node: NodeView } | null {
    const line = element?.closest<HTMLElement>("[data-tree-node]");
    if (!line) return null;
    const node = nodes.find((item) => item.id === Number(line.dataset.treeNode));
    return node ? { line, node } : null;
  }

  const handlers: DragHandlers = {
    resolve(payload, element, _x, y, copy) {
      const deck = element?.closest<HTMLElement>("[data-deck]");
      if (deck && payload.kind === "rows" && payload.rows.length === 1 && !payload.rows[0].missing) {
        return { kind: "deck", deck: Number(deck.dataset.deck) };
      }
      const over = nodeFrom(element);
      if (payload.kind === "rows") {
        if (over) {
          const node = over.node;
          if (node.kind !== "playlist" || node.locked) return null;
          if (payload.source.kind === "node" && payload.source.id === node.id && !copy) return null;
          return { kind: "node", id: node.id, place: "into" };
        }
        if (element?.closest("[data-drop='list']") && canReorder && payload.source.kind === "node" && sameSource(payload.source, source)) {
          const line = element.closest<HTMLElement>("[data-row-index]");
          if (!line) return { kind: "list", index: shown.length };
          const box = line.getBoundingClientRect();
          const index = Number(line.dataset.rowIndex);
          return { kind: "list", index: y > box.top + box.height / 2 ? index + 1 : index };
        }
        return null;
      }
      // A node moves before, after, or into another, but not into itself.
      if (over) {
        if (descendantsOf(nodes, payload.node.id).has(over.node.id)) return null;
        const box = over.line.getBoundingClientRect();
        const part = (y - box.top) / box.height;
        if (over.node.kind === "folder" && part > 0.25 && part < 0.75) return { kind: "node", id: over.node.id, place: "into" };
        return { kind: "node", id: over.node.id, place: part < 0.5 ? "before" : "after" };
      }
      if (element?.closest(".tree")) return { kind: "node", id: 0, place: "into" };
      return null;
    },
    drop(payload, target, copy) {
      void dropped(payload, target, copy);
    },
  };

  async function dropped(payload: DragPayload, target: DropTarget, copy: boolean) {
    if (payload.kind === "rows") {
      if (target.kind === "deck") {
        onload(target.deck, payload.rows[0]);
        return;
      }
      if (target.kind === "node") {
        const to = nodes.find((node) => node.id === target.id);
        if (!to) return;
        const from = payload.source;
        if (from.kind === "node" && payload.canMove) {
          const entries = payload.rows
            .filter((row) => row.entryId != null)
            .map((row) => ({ entry: row.entryId as number, track: row.id, position: row.position ?? 0 }))
            .sort((a, b) => a.position - b.position);
          await act(async () => {
            const moved = await moveEntries(from.id, entries.map((item) => item.entry), to.id, null, copy);
            if (copy) {
              did(`Copied ${plural(entries.length, "track")} to ${to.name}`, () => removeEntries(to.id, moved.entryIds));
            } else {
              did(`Moved ${plural(entries.length, "track")} to ${to.name}`, async () => {
                await removeEntries(to.id, moved.entryIds);
                for (const item of entries) await insertEntries(from.id, [item.track], item.position);
              });
            }
          });
        } else {
          await addTo(to, payload.rows);
        }
        return;
      }
      if (target.kind === "list" && openPlaylist) {
        const playlist = openPlaylist;
        const entries = payload.rows.map((row) => row.entryId).filter((id): id is number => id != null);
        const at = target.index < shown.length ? (shown[target.index].position ?? target.index) : (shown.at(-1)?.position ?? -1) + 1;
        await act(async () => {
          const full = await readRows({ kind: "node", id: playlist.id }, { text: "", key: "", minBpm: "", maxBpm: "" });
          const before = full.map((row) => row.entryId as number);
          const moved = await moveEntries(playlist.id, entries, playlist.id, at, copy);
          if (copy) did(`Copied ${plural(entries.length, "track")}`, () => removeEntries(playlist.id, moved.entryIds));
          else did(`Moved ${plural(entries.length, "track")}`, () => orderEntries(playlist.id, before));
          if (copy) selected = new Set(moved.entryIds.map((id) => `e${id}`));
        });
      }
      return;
    }
    if (target.kind !== "node") return;
    const node = payload.node;
    let parent: number | null;
    let index: number;
    if (target.id === 0) {
      parent = null;
      index = nodes.filter((item) => item.parentId == null && item.id !== node.id).length;
    } else {
      const over = nodes.find((item) => item.id === target.id);
      if (!over) return;
      if (target.place === "into") {
        parent = over.id;
        index = nodes.filter((item) => item.parentId === over.id && item.id !== node.id).length;
        expanded = new Set([...expanded, over.id]);
      } else {
        parent = over.parentId;
        const siblings = nodes.filter((item) => item.parentId === parent && item.id !== node.id);
        index = siblings.findIndex((item) => item.id === over.id) + (target.place === "after" ? 1 : 0);
      }
    }
    const oldParent = node.parentId;
    const oldIndex = nodes.filter((item) => item.parentId === oldParent).findIndex((item) => item.id === node.id);
    await act(async () => {
      if (copy) {
        const made = await duplicateNode(node.id);
        await moveNode(made.id, parent, index);
        did(`Copied ${node.name}`, () => deleteNode(made.id));
      } else {
        await moveNode(node.id, parent, index);
        did(`Moved ${node.name}`, () => moveNode(node.id, oldParent, oldIndex));
      }
    }, "A folder already holds something with that name.");
  }

  function droppedFiles(paths: string[], element: Element | null) {
    const over = nodeFrom(element);
    if (over && over.node.kind === "playlist" && !over.node.locked) {
      startImport(paths, over.node);
      return;
    }
    if (element?.closest("[data-drop='list']") && openPlaylist && !openPlaylist.locked) {
      startImport(paths, openPlaylist);
      return;
    }
    startImport(paths, null);
  }

  function hoverFiles(element: Element | null) {
    const over = nodeFrom(element);
    if (over && over.node.kind === "playlist" && !over.node.locked) fileTarget = over.node.id;
    else if (element?.closest("[data-tree-kind='collection']")) fileTarget = "collection";
    else fileTarget = null;
  }

  // --- Keys -------------------------------------------------------------------

  function cursorRow(): Row | null {
    return shown.find((row) => rowKey(row) === cursor) ?? chosen[0] ?? null;
  }

  /** The controller's browse knob turned: move the cursor this many rows. */
  export function browse(clicks: number) {
    if (clicks !== 0) table?.step(clicks, { shiftKey: false });
  }

  /** A controller LOAD button: the cursor's row goes onto that deck, as Ctrl+1 and Ctrl+2. */
  export function loadCursor(deck: number) {
    const row = cursorRow();
    if (row && !row.missing) onload(deck, row);
  }

  function tableKey(event: KeyboardEvent) {
    const list = selection(null);
    const ctrl = event.ctrlKey || event.metaKey;
    if (event.key === "Delete" || event.key === "Backspace") {
      if (source.kind === "history") removeFromHistory(list);
      else void removeFromPlaylist(list);
    } else if ((ctrl && event.key.toLowerCase() === "e") || event.key === "F2") {
      if (list.length) trackDialog = list;
    } else if (event.key === "ArrowLeft" && !ctrl) {
      document.querySelector<HTMLElement>(".tree")?.focus();
    } else if (event.key === "ContextMenu" || (event.shiftKey && event.key === "F10")) {
      const row = cursorRow();
      const line = document.querySelector(`.trow.cursor`) ?? document.querySelector(".table-scroll");
      const box = line?.getBoundingClientRect();
      if (box) void trackMenu(new MouseEvent("contextmenu", { clientX: box.left + 40, clientY: box.bottom }), row);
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

  function onWindowKey(event: KeyboardEvent) {
    if (trackDialog || nodeDialog || importDialog || confirm || menu || drag.active) return;
    const ctrl = event.ctrlKey || event.metaKey;
    const inSearch = event.target === listSearch;
    if (ctrl && !event.shiftKey && event.key.toLowerCase() === "z" && !typing(event.target)) {
      event.preventDefault();
      void undoLast();
      return;
    }
    if (ctrl && event.key.toLowerCase() === "f") {
      event.preventDefault();
      if (event.shiftKey) document.querySelector<HTMLInputElement>(".tree-pane .pane-search")?.focus();
      else listSearch?.focus();
      return;
    }
    if (inSearch && ["ArrowDown", "ArrowUp", "PageDown", "PageUp"].includes(event.key)) {
      event.preventDefault();
      const step = event.key === "ArrowDown" ? 1 : event.key === "ArrowUp" ? -1 : event.key === "PageDown" ? 10 : -10;
      table?.step(step, event);
      return;
    }
    if (inSearch && event.key === "Enter") {
      event.preventDefault();
      table?.focus();
      return;
    }
    const deck = event.key === "1" ? 0 : event.key === "2" ? 1 : null;
    if (deck != null && (ctrl || !typing(event.target))) {
      const row = cursorRow();
      if (row && !row.missing) {
        event.preventDefault();
        onload(deck, row);
      }
    }
  }

  onMount(() => {
    window.addEventListener("keydown", onWindowKey);
    let stop: (() => void) | null = null;
    void onFilesDropped(droppedFiles, hoverFiles).then((unlisten) => (stop = unlisten));
    listSearch?.focus();
    return () => {
      window.removeEventListener("keydown", onWindowKey);
      stop?.();
    };
  });

  function startTreeResize(event: PointerEvent) {
    event.preventDefault();
    const startX = event.clientX;
    const start = treeWidth;
    const move = (next: PointerEvent) => {
      treeWidth = Math.max(160, Math.min(480, start + next.clientX - startX));
    };
    const up = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  }

  const dragLabel = $derived.by(() => {
    const payload = drag.payload;
    if (!payload) return "";
    if (payload.kind === "node") return payload.node.name;
    return payload.rows.length === 1 ? payload.rows[0].title || "Untitled" : `${payload.rows.length} tracks`;
  });

  const dragVerb = $derived.by(() => {
    const target = drag.target;
    const payload = drag.payload;
    if (!payload) return "";
    if (!target) return "";
    if (target.kind === "deck") return `Load on deck ${target.deck + 1}`;
    if (payload.kind === "rows" && payload.source.kind !== "node") return "Add";
    if (payload.kind === "rows" && !payload.canMove) return "Add";
    return drag.copy ? "Copy" : "Move";
  });
</script>

<section class="library" style:grid-template-columns="{treeWidth}px 4px minmax(0, 1fr)">
  <Tree
    {nodes}
    {sessions}
    {source}
    {expanded}
    {historyOpen}
    bind:search={treeSearch}
    {renaming}
    {fileTarget}
    {handlers}
    onopen={open}
    ontoggle={(id, want) => {
      const next = new Set(expanded);
      const opening = want ?? !next.has(id);
      if (opening) next.add(id);
      else next.delete(id);
      expanded = next;
    }}
    ontogglehistory={(want) => (historyOpen = want ?? !historyOpen)}
    oncontext={treeMenu}
    onrename={(id, name) => void rename(id, name)}
    oncancelrename={() => (renaming = null)}
    onkeyaction={treeKey}
  />
  <div class="splitter" role="separator" aria-orientation="vertical" onpointerdown={startTreeResize}></div>
  <div class="list-pane">
    <header>
      <h2 class="list-title" title={openNode?.notes || title}>
        {#if openNode?.colour}<span class="dot" style:background={openNode.colour}></span>{/if}
        {title}
        {#if openNode?.locked}<span class="lock" title="Locked">🔒︎</span>{/if}
      </h2>
      <input
        class="pane-search"
        bind:this={listSearch}
        bind:value={text}
        type="search"
        placeholder="Find tracks"
        aria-label="Find tracks"
        spellcheck="false"
        onkeydown={(event) => {
          if (event.key === "Escape" && text) {
            event.preventDefault();
            text = "";
          }
        }}
      />
      <input class="key" bind:value={musicalKey} type="text" placeholder="Key" aria-label="Key" spellcheck="false" />
      <input class="tempo" bind:value={minTempo} type="text" inputmode="decimal" placeholder="Min BPM" aria-label="Minimum tempo" spellcheck="false" />
      <input class="tempo" bind:value={maxTempo} type="text" inputmode="decimal" placeholder="Max BPM" aria-label="Maximum tempo" spellcheck="false" />
    </header>
    <TrackTable
      bind:this={table}
      rows={shown}
      columns={visibleColumns}
      {widths}
      {sort}
      {selected}
      {cursor}
      {onDecks}
      {nextKey}
      {source}
      {canMove}
      {status}
      {handlers}
      onselect={(keys, at) => {
        selected = keys;
        cursor = at;
      }}
      onsort={onSort}
      onresize={(column, width) => (widths = { ...widths, [column]: width })}
      onheadermenu={headerMenu}
      oncontext={(event, row) => void trackMenu(event, row)}
      onload={(row) => !row.missing && onload(0, row)}
      onrate={(row, rating) => void editField([row], "rating", rating, rating ? `Rated ${"★".repeat(rating)}` : "Cleared the rating")}
      onkey={tableKey}
    />
    <footer>
      {#if notice}
        <span class="notice" class:error={notice.error}>
          {notice.text}
          {#if notice.undo}<button type="button" onclick={() => void undoLast()}>Undo</button>{/if}
        </span>
      {:else if canMove && sort != null && shown.length > 1}
        <span class="hint">Sorted by a column. Click # to drag tracks into your own order.</span>
      {:else}
        <span class="hint">Ctrl+1 deck 1 · Ctrl+2 deck 2 · Ctrl+drag copies</span>
      {/if}
      <span class="totals">
        {#if chosen.length > 1}{chosen.length} selected · {clock(chosenSum.seconds)} ·{/if}
        {plural(sum.count, "track")} · {clock(sum.seconds)}
        {#if sum.left !== sum.count} · {sum.left} left · {clock(sum.leftSeconds)}{/if}
      </span>
    </footer>
  </div>
</section>

{#if drag.active && drag.payload}
  <div class="drag-ghost" style:left="{drag.x + 14}px" style:top="{drag.y + 10}px" class:refused={!drag.target}>
    <span>{dragLabel}</span>
    {#if dragVerb}<span class="verb">{dragVerb}</span>{/if}
  </div>
{/if}

{#if menu}
  <ContextMenu items={menu.items} x={menu.x} y={menu.y} onclose={() => (menu = null)} />
{/if}

{#if trackDialog}
  {@const list = trackDialog}
  <TrackDialog rows={list} {genres} onclose={() => (trackDialog = null)} onsave={(change) => saveTracks(list, change)} />
{/if}

{#if nodeDialog}
  {@const node = nodeDialog}
  <NodeDialog {node} onclose={() => (nodeDialog = null)} onsave={(change) => saveNode(node, change)} />
{/if}

{#if importDialog}
  <ImportDialog
    paths={importDialog.paths}
    playlist={importDialog.playlist}
    at={importDialog.at}
    onclose={() => (importDialog = null)}
    ondone={imported}
  />
{/if}

{#if confirm}
  {@const asking = confirm}
  <Modal
    title={asking.title}
    onclose={() => (confirm = null)}
    submitLabel={asking.label}
    danger
    onsubmit={async () => {
      // `asking` follows `confirm`, so take the action before closing.
      const { run } = asking;
      confirm = null;
      await run();
    }}
  >
    <p>{asking.text}</p>
  </Modal>
{/if}
