<script lang="ts">
  // What lies on top of the pane: the drag ghost, the menu, and the dialogs.
  import AddDialog from "./AddDialog.svelte";
  import ContextMenu from "./ContextMenu.svelte";
  import { drag } from "./drag.svelte";
  import { dropVerb } from "./drop";
  import ImportDialog from "./ImportDialog.svelte";
  import Modal from "./Modal.svelte";
  import { saveNode } from "./nodeActions";
  import NodeDialog from "./NodeDialog.svelte";
  import type { Pane } from "./pane.svelte";
  import StickDialog from "./StickDialog.svelte";
  import StickExport from "./StickExport.svelte";
  import { addTo, imported, importedStick, saveTracks } from "./trackActions";
  import TrackDialog from "./TrackDialog.svelte";

  let { pane }: { pane: Pane } = $props();

  const dragLabel = $derived.by(() => {
    const payload = drag.payload;
    if (!payload) return "";
    if (payload.kind === "node" || payload.kind === "pin") return payload.node.name;
    return payload.rows.length === 1 ? payload.rows[0].title || "Untitled" : `${payload.rows.length} tracks`;
  });

  const dragVerb = $derived.by(() => {
    const { target, payload } = drag;
    return payload && target ? dropVerb(pane, payload, target, drag.copy) : "";
  });

  async function confirmed() {
    // Take the action before closing: closing clears it.
    const run = pane.confirm?.run;
    pane.confirm = null;
    await run?.();
  }
</script>

{#if drag.active && drag.payload}
  <div class="drag-ghost" style:left="{drag.x + 14}px" style:top="{drag.y + 10}px" class:refused={!drag.target || (drag.target.kind === "deck" && drag.target.refused)}>
    <span>{dragLabel}</span>
    {#if dragVerb}<span class="verb">{dragVerb}</span>{/if}
  </div>
{/if}

{#if pane.menu}
  <ContextMenu items={pane.menu.items} x={pane.menu.x} y={pane.menu.y} onclose={() => (pane.menu = null)} />
{/if}

{#if pane.trackDialog}
  {@const list = pane.trackDialog}
  <TrackDialog
    rows={list}
    genres={pane.genres}
    onclose={() => (pane.trackDialog = null)}
    onsave={(change) => saveTracks(pane, list, change)}
  />
{/if}

{#if pane.addDialog}
  {@const list = pane.addDialog}
  <AddDialog
    nodes={pane.nodes}
    playing={pane.playing}
    count={list.length}
    onclose={() => (pane.addDialog = null)}
    onadd={(node, place) => void addTo(pane, node, list, place)}
  />
{/if}

{#if pane.nodeDialog}
  {@const node = pane.nodeDialog}
  <NodeDialog {node} onclose={() => (pane.nodeDialog = null)} onsave={(change) => saveNode(pane, node, change)} />
{/if}

{#if pane.importDialog}
  <ImportDialog
    paths={pane.importDialog.paths}
    playlist={pane.importDialog.playlist}
    at={pane.importDialog.at}
    onclose={() => (pane.importDialog = null)}
    ondone={(result) => imported(pane, result)}
  />
{/if}

{#if pane.stickDialog}
  <StickDialog onclose={() => (pane.stickDialog = false)} ondone={(run) => void importedStick(pane, run)} />
{/if}

{#if pane.stickExport}
  <StickExport node={pane.stickExport} onclose={() => (pane.stickExport = null)} />
{/if}

{#if pane.confirm}
  <Modal
    title={pane.confirm.title}
    onclose={() => (pane.confirm = null)}
    submitLabel={pane.confirm.label}
    danger
    onsubmit={() => void confirmed()}
  >
    <p>{pane.confirm.text}</p>
  </Modal>
{/if}
