<script lang="ts">
  import { onMount } from "svelte";
  import { exportStick, openStick, stickTargets } from "./client";
  import Modal from "./Modal.svelte";
  import type { NodeView } from "./model";
  import { Follow, why } from "./stickFollow.svelte";
  import StickProgress from "./StickProgress.svelte";
  import { targetNote, unreadable, type StickNode, type StickTarget } from "./sticks";

  let { node, onclose }: { node: NodeView; onclose: () => void } = $props();

  const follow = new Follow();
  const run = $derived(follow.run);
  let found = $state<StickTarget[] | null>(null);
  let path = $state("");
  /** What is on the drive. Nothing while it is being read or cannot be. */
  let nodes = $state<StickNode[] | null>(null);
  let busy = $state(true);
  let error = $state("");
  let asked = 0;

  const target = $derived(found?.find((one) => one.path === path) ?? null);

  onMount(() => {
    void begin();
    return () => follow.close();
  });

  async function begin() {
    if (!(await follow.resume())) await look();
  }

  async function look() {
    error = "";
    nodes = null;
    busy = true;
    try {
      found = await stickTargets();
      path = (found.find((one) => one.path === path) ?? found.find((one) => one.prepared) ?? found[0])?.path ?? "";
    } catch (failure) {
      error = why(failure);
    } finally {
      busy = false;
    }
    if (path) await read();
  }

  async function read() {
    const mine = ++asked;
    error = "";
    nodes = null;
    if (!target?.prepared) {
      nodes = [];
      return;
    }
    busy = true;
    try {
      const answer = await openStick(path);
      if (mine === asked) nodes = answer.nodes;
    } catch (failure) {
      if (mine === asked) error = why(failure);
    } finally {
      if (mine === asked) busy = false;
    }
  }

  async function start() {
    if (!nodes) return;
    busy = true;
    await follow.start(() => exportStick(path, node.id));
    busy = false;
  }
</script>

<Modal
  title={run && !run.export ? "Import from a rekordbox USB" : `Export “${node.name}” to a USB`}
  {onclose}
  onsubmit={run ? undefined : start}
  submitLabel="Export playlist"
  busy={busy || !nodes}
  wide
>
  {#if run}
    <StickProgress {run} />
  {:else if found && !found.length}
    <p>No USB was found.</p>
    <p class="dim">Put one in, then look again.</p>
  {:else if found}
    <div class="folder-row">
      <select bind:value={path} onchange={() => void read()} disabled={busy} aria-label="USB">
        {#each found as one}<option value={one.path}>{one.name} ({one.path})</option>{/each}
      </select>
    </div>
    {#if target && nodes}
      <p>{targetNote(target, nodes, node.name)}</p>
      {#if unreadable(target)}
        <p>This USB is formatted as NTFS, and players cannot read that. Use one that is formatted as FAT32.</p>
      {/if}
      <p class="dim">
        Tracks that are already on the USB are not copied again, but they get the beat grid and the cues they have here.
      </p>
    {:else if busy}
      <p class="dim">Reading the USB…</p>
    {/if}
  {/if}
  {#if error || follow.error}<p class="error">{error || follow.error}</p>{/if}
  {#snippet footer()}
    {#if run?.running}
      <button type="button" onclick={() => void follow.stop()}>{run.export ? "Stop exporting" : "Stop importing"}</button>
    {:else if !run}
      <button type="button" disabled={busy} onclick={() => void look()}>Look again</button>
    {/if}
  {/snippet}
</Modal>
