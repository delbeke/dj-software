<script lang="ts">
  // The library pane: the tree on the left, the open list beside it, and at the
  // right the playlist that is being prepared. The state is in pane.svelte.ts.
  import { onMount } from "svelte";
  import type { AnalysisLive, LoadedFrom } from "../api";
  import { dragHandlers, droppedFiles, hoverFiles } from "./drop";
  import { treeKey, windowKey } from "./keys";
  import ListPane from "./ListPane.svelte";
  import type { Playing, Row } from "./model";
  import { onFilesDropped } from "./native";
  import { rename } from "./nodeActions";
  import { Pane } from "./pane.svelte";
  import PaneOverlays from "./PaneOverlays.svelte";
  import PreparedPane from "./PreparedPane.svelte";
  import Tree from "./Tree.svelte";
  import { openTreeMenu } from "./treeMenu";

  let {
    onDecks,
    playing,
    catalogue,
    analysis,
    refuses,
    busy,
    onload,
    onconnection,
  }: {
    /** The track on each deck, from the live feed. */
    onDecks: (number | null)[];
    /** The decks that play a track from a playlist. */
    playing: Playing[];
    /** The live feed's catalogue counter. A change means read again. */
    catalogue: number;
    /** The analyser's current run. */
    analysis: AnalysisLive | null;
    /** The deck plays and the load lock is on. */
    refuses: (deck: number) => boolean;
    /** The DJ plays a deck, so autoplay cannot start. */
    busy: boolean;
    onload: (deck: number, row: Row, from: LoadedFrom | null) => void;
    onconnection: (up: boolean) => void;
  } = $props();

  const pane = new Pane({
    onDecks: () => onDecks,
    playing: () => playing,
    catalogue: () => catalogue,
    analysis: () => analysis,
    refuses: (deck) => refuses(deck),
    busy: () => busy,
    load: (deck, row, from) => onload(deck, row, from),
    connection: (up) => onconnection(up),
  });
  const handlers = dragHandlers(pane);

  /** The controller's browse knob turned: move through the tracks or the pinned playlists. */
  export function browse(clicks: number) {
    pane.browse(clicks);
  }

  /** The controller's browse knob was pressed: switch what it moves through. */
  export function browsePress(times: number) {
    pane.browsePress(times);
  }

  /** A controller LOAD button: the cursor's row goes onto that deck, as Ctrl+1 and Ctrl+2. */
  export function loadCursor(deck: number) {
    const row = pane.cursorRow();
    if (row) pane.load(deck, row);
  }

  onMount(() => {
    const onKey = (event: KeyboardEvent) => windowKey(pane, event);
    window.addEventListener("keydown", onKey);
    let stop: (() => void) | null = null;
    void onFilesDropped(
      (paths, element) => droppedFiles(pane, paths, element),
      (element) => hoverFiles(pane, element),
    ).then((unlisten) => (stop = unlisten));
    pane.listSearch?.focus();
    return () => {
      window.removeEventListener("keydown", onKey);
      stop?.();
    };
  });

  /** Drag a splitter. `set` gets how far it went to the right. */
  function startResize(event: PointerEvent, set: (by: number) => void) {
    event.preventDefault();
    const startX = event.clientX;
    const move = (next: PointerEvent) => set(next.clientX - startX);
    const up = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  }

  function resizeTree(event: PointerEvent) {
    const start = pane.treeWidth;
    startResize(event, (by) => (pane.treeWidth = Math.max(160, Math.min(480, start + by))));
  }

  function resizePrepared(event: PointerEvent) {
    // From what is drawn: in a narrow window that is less than what was chosen.
    const splitter = event.currentTarget as HTMLElement;
    const start = splitter.nextElementSibling?.getBoundingClientRect().width ?? prepared.width;
    startResize(event, (by) => (prepared.width = Math.max(240, Math.min(900, start - by))));
  }

  const { prepared } = pane;
  // The open list keeps enough for its search. The prepared one gives way first.
  const columns = $derived(
    prepared.node
      ? `${pane.treeWidth}px 4px minmax(300px, 1fr) 4px minmax(200px, ${prepared.width}px)`
      : `${pane.treeWidth}px 4px minmax(0, 1fr)`,
  );
</script>

<section class="library" style:grid-template-columns={columns}>
  <Tree
    nodes={pane.nodes}
    pinned={pane.pinned}
    knobOnPinned={pane.knobOnPinned}
    playing={pane.playing}
    sessions={pane.sessions}
    source={pane.source}
    expanded={pane.expanded}
    historyOpen={pane.historyOpen}
    bind:search={pane.treeSearch}
    renaming={pane.renaming}
    fileTarget={pane.fileTarget}
    {handlers}
    onopen={(source) => pane.open(source)}
    ontoggle={(id, want) => pane.toggle(id, want)}
    ontogglehistory={(want) => (pane.historyOpen = want ?? !pane.historyOpen)}
    oncontext={(event, target) => openTreeMenu(pane, event, target)}
    onrename={(id, name) => void rename(pane, id, name)}
    oncancelrename={() => (pane.renaming = null)}
    onkeyaction={(key, target) => treeKey(pane, key, target)}
  />
  <div class="splitter" role="separator" aria-orientation="vertical" onpointerdown={resizeTree}></div>
  <ListPane {pane} {handlers} />
  {#if prepared.node}
    <div class="splitter" role="separator" aria-orientation="vertical" onpointerdown={resizePrepared}></div>
    <PreparedPane {pane} node={prepared.node} {handlers} />
  {/if}
</section>

<PaneOverlays {pane} />
