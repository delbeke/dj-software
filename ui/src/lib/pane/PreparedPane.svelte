<script lang="ts">
  // The playlist mounted at the right, to be filled from the list beside it.
  // Tracks dropped here are copied. Inside it, a drag changes the order.
  import { drag, type DragHandlers } from "./drag.svelte";
  import { preparedKey } from "./keys";
  import { clock, type NodeView } from "./model";
  import { plural, type Pane } from "./pane.svelte";
  import { PREPARED_COLUMNS } from "./prepared.svelte";
  import { rate } from "./trackActions";
  import { openPreparedMenu } from "./trackMenu";
  import TrackTable from "./TrackTable.svelte";

  let { pane, node, handlers }: { pane: Pane; node: NodeView; handlers: DragHandlers } = $props();

  const prepared = $derived(pane.prepared);
  const target = $derived((drag.active && drag.target?.kind === "prepared") || pane.fileTarget === node.id);
</script>

<div class="list-pane prepared" class:target data-drop="prepared" role="region" aria-label="Prepare {node.name}">
  <header>
    <h2 class="list-title" title={node.notes || node.name}>
      {#if node.colour}<span class="dot" style:background={node.colour}></span>{/if}
      {node.name}
      {#if node.locked}<span class="lock" title="Locked">🔒︎</span>{/if}
    </h2>
    <button type="button" class="close" title="Stop preparing" aria-label="Stop preparing" onclick={() => prepared.show(null)}>✕</button>
  </header>
  <TrackTable
    bind:this={prepared.table}
    rows={prepared.rows}
    columns={PREPARED_COLUMNS}
    widths={prepared.widths}
    sort={null}
    selected={prepared.selected}
    cursor={prepared.cursor}
    onDecks={pane.host.onDecks()}
    source={prepared.source}
    canMove={false}
    mounted
    status={prepared.status}
    {handlers}
    onselect={(keys, at) => {
      prepared.selected = keys;
      prepared.cursor = at;
    }}
    onresize={(column, width) => (prepared.widths = { ...prepared.widths, [column]: width })}
    oncontext={(event, row) => void openPreparedMenu(pane, event, row)}
    onload={(row) => pane.load(0, row, prepared.source)}
    onrate={(row, rating) => void rate(pane, [row], rating)}
    onkey={(event) => preparedKey(pane, event)}
  />
  <footer>
    <span class="totals">
      {plural(prepared.sum.count, "track")} · {clock(prepared.sum.seconds)}
      {#if prepared.sum.left !== prepared.sum.count} · {prepared.sum.left} left · {clock(prepared.sum.leftSeconds)}{/if}
    </span>
  </footer>
</div>
