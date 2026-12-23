<script lang="ts">
  // The library pane: the tree on the left, the open list on the right. The
  // state is in pane.svelte.ts.
  import { onMount } from "svelte";
  import type { AnalysisLive } from "../api";
  import { dragHandlers, droppedFiles, hoverFiles } from "./drop";
  import { treeKey, windowKey } from "./keys";
  import ListPane from "./ListPane.svelte";
  import type { Row } from "./model";
  import { onFilesDropped } from "./native";
  import { rename } from "./nodeActions";
  import { Pane } from "./pane.svelte";
  import PaneOverlays from "./PaneOverlays.svelte";
  import Tree from "./Tree.svelte";
  import { openTreeMenu } from "./treeMenu";

  let {
    onDecks,
    catalogue,
    analysis,
    refuses,
    onload,
    onconnection,
  }: {
    /** The track on each deck, from the live feed. */
    onDecks: (number | null)[];
    /** The live feed's catalogue counter. A change means read again. */
    catalogue: number;
    /** The analyser's current run. */
    analysis: AnalysisLive | null;
    /** The deck plays and the load lock is on. */
    refuses: (deck: number) => boolean;
    onload: (deck: number, row: Row) => void;
    onconnection: (up: boolean) => void;
  } = $props();

  const pane = new Pane({
    onDecks: () => onDecks,
    catalogue: () => catalogue,
    analysis: () => analysis,
    refuses: (deck) => refuses(deck),
    load: (deck, row) => onload(deck, row),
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

  function startTreeResize(event: PointerEvent) {
    event.preventDefault();
    const startX = event.clientX;
    const start = pane.treeWidth;
    const move = (next: PointerEvent) => {
      pane.treeWidth = Math.max(160, Math.min(480, start + next.clientX - startX));
    };
    const up = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  }
</script>

<section class="library" style:grid-template-columns="{pane.treeWidth}px 4px minmax(0, 1fr)">
  <Tree
    nodes={pane.nodes}
    pinned={pane.pinned}
    knobOnPinned={pane.knobOnPinned}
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
  <div class="splitter" role="separator" aria-orientation="vertical" onpointerdown={startTreeResize}></div>
  <ListPane {pane} {handlers} />
</section>

<PaneOverlays {pane} />
