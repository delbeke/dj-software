<script lang="ts">
  // The open list: its name and search, the tracks, and the line below them.
  import type { DragHandlers } from "./drag.svelte";
  import { tableKey } from "./keys";
  import { clock, nextSort, sourceKey } from "./model";
  import { plural, type Pane } from "./pane.svelte";
  import { rate, stopAnalysis } from "./trackActions";
  import { openHeaderMenu, openTrackMenu } from "./trackMenu";
  import TrackTable from "./TrackTable.svelte";

  let { pane, handlers }: { pane: Pane; handlers: DragHandlers } = $props();
</script>

<div class="list-pane">
  <header>
    <h2 class="list-title" title={pane.openNode?.notes || pane.title}>
      {#if pane.openNode?.colour}<span class="dot" style:background={pane.openNode.colour}></span>{/if}
      {pane.title}
      {#if pane.openNode?.locked}<span class="lock" title="Locked">🔒︎</span>{/if}
    </h2>
    <input
      class="pane-search"
      bind:this={pane.listSearch}
      bind:value={pane.text}
      type="search"
      placeholder="Find tracks"
      aria-label="Find tracks"
      spellcheck="false"
      onkeydown={(event) => {
        if (event.key === "Escape" && pane.text) {
          event.preventDefault();
          pane.text = "";
        }
      }}
    />
    <input class="key" bind:value={pane.musicalKey} type="text" placeholder="Key" aria-label="Key" spellcheck="false" />
    <input class="tempo" bind:value={pane.minTempo} type="text" inputmode="decimal" placeholder="Min BPM" aria-label="Minimum tempo" spellcheck="false" />
    <input class="tempo" bind:value={pane.maxTempo} type="text" inputmode="decimal" placeholder="Max BPM" aria-label="Maximum tempo" spellcheck="false" />
  </header>
  <TrackTable
    bind:this={pane.table}
    rows={pane.shown}
    also={pane.alsoShown}
    alsoMore={pane.also.more}
    split={pane.split}
    columns={pane.visibleColumns}
    widths={pane.widths}
    sort={pane.sort}
    selected={pane.selected}
    cursor={pane.cursor}
    onDecks={pane.host.onDecks()}
    source={pane.source}
    canMove={pane.canMove}
    status={pane.status}
    {handlers}
    onselect={(keys, at) => {
      pane.selected = keys;
      pane.cursor = at;
    }}
    onsort={(column) => (pane.sorts = { ...pane.sorts, [sourceKey(pane.source)]: nextSort(pane.sort, column) })}
    onresize={(column, width) => (pane.widths = { ...pane.widths, [column]: width })}
    onheadermenu={(event) => openHeaderMenu(pane, event)}
    oncontext={(event, row) => void openTrackMenu(pane, event, row)}
    onload={(row) => pane.load(0, row)}
    onrate={(row, rating) => void rate(pane, [row], rating)}
    onkey={(event) => tableKey(pane, event)}
  />
  <footer>
    {#if pane.notice}
      <span class="notice" class:error={pane.notice.error}>
        {pane.notice.text}
        {#if pane.notice.undo}<button type="button" onclick={() => void pane.undoLast()}>Undo</button>{/if}
      </span>
    {:else if pane.analysisLine}
      <span class="analysing">
        <span>{pane.analysisLine.count}</span>
        {#if pane.analysisLine.title}<span class="now">· {pane.analysisLine.title}</span>{/if}
        {#if pane.analysisLine.rest}<span>· {pane.analysisLine.rest}</span>{/if}
        <button
          type="button"
          title="Finishes this track and drops the rest. What is missing is queued again when the host starts"
          onclick={() => void stopAnalysis(pane)}>Cancel</button
        >
      </span>
    {:else if pane.canMove && pane.sort != null && pane.shown.length > 1}
      <span class="hint">Sorted by a column. Click # to drag tracks into your own order.</span>
    {:else}
      <span class="hint">Ctrl+1 deck 1 · Ctrl+2 deck 2 · Ctrl+drag copies</span>
    {/if}
    <span class="totals">
      {#if pane.chosen.length > 1}{pane.chosen.length} selected · {clock(pane.chosenSum.seconds)} ·{/if}
      {plural(pane.sum.count, "track")} · {clock(pane.sum.seconds)}
      {#if pane.sum.left !== pane.sum.count} · {pane.sum.left} left · {clock(pane.sum.leftSeconds)}{/if}
    </span>
  </footer>
</div>
