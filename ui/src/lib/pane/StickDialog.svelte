<script lang="ts">
  import { onMount } from "svelte";
  import { findSticks, importStick, openStick, type Stick, type StickFound } from "./client";
  import Modal from "./Modal.svelte";
  import { Follow, runTitle, why } from "./stickFollow.svelte";
  import StickProgress from "./StickProgress.svelte";
  import { depth, picked, playlistsIn, toggled, type StickNode, type StickRun } from "./sticks";

  let { onclose, ondone }: { onclose: () => void; ondone: (run: StickRun) => void } = $props();

  const follow = new Follow();
  const run = $derived(follow.run);
  let found = $state<StickFound[] | null>(null);
  let path = $state("");
  let stick = $state<Stick | null>(null);
  let chosen = $state(new Set<number>());
  let phrasesOnly = $state(false);
  let busy = $state(false);
  let error = $state("");

  let asked = 0;

  onMount(() => {
    void begin();
    return () => follow.close();
  });

  async function begin() {
    if (await follow.resume()) finished();
    else await look();
  }

  function finished() {
    if (follow.ended) ondone(follow.ended);
  }

  async function look() {
    error = "";
    stick = null;
    busy = true;
    try {
      found = await findSticks();
      path = found[0]?.path ?? "";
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
    stick = null;
    chosen = new Set();
    busy = true;
    try {
      const answer = await openStick(path);
      if (mine === asked) {
        stick = answer;
        const lists = answer.nodes.filter((node) => !node.folder);
        if (lists.length === 1) chosen = new Set([lists[0].id]);
      }
    } catch (failure) {
      if (mine === asked) error = why(failure);
    } finally {
      if (mine === asked) busy = false;
    }
  }

  async function start() {
    if (!stick || !chosen.size) return;
    busy = true;
    await follow.start(() => importStick(path, [...chosen], phrasesOnly));
    busy = false;
    finished();
  }

  function ticked(nodes: StickNode[], node: StickNode): "all" | "some" | "none" {
    const inside = playlistsIn(nodes, node);
    const on = inside.filter((id) => chosen.has(id)).length;
    if (!on) return "none";
    return on === inside.length ? "all" : "some";
  }

  const submitLabel = $derived(phrasesOnly ? "Import phrases" : chosen.size > 1 ? `Import ${chosen.size} playlists` : "Import playlist");
</script>

<Modal
  title={run?.running ? runTitle(run) : run?.export ? "Export to a USB" : "Import from a rekordbox USB"}
  {onclose}
  onsubmit={run ? undefined : start}
  {submitLabel}
  busy={busy || !chosen.size}
  wide
>
  <div class="stick">
  {#if run}
    <StickProgress {run} />
  {:else if found && !found.length}
    <p>No USB with a rekordbox export was found.</p>
    <p class="dim">Export a playlist to it in rekordbox first, then look again.</p>
  {:else}
    {#if found}
      <div class="stick-form">
        <span class="caption">USB</span>
        <div class="folder-row">
          <select bind:value={path} onchange={() => void read()} disabled={busy} aria-label="USB">
            {#each found as one}<option value={one.path}>{one.name} ({one.path})</option>{/each}
          </select>
          <button type="button" disabled={busy} onclick={() => void look()}>Look again</button>
        </div>
        {#if stick}
          {@const nodes = stick.nodes}
          <span class="caption">Playlists</span>
          <div class="stick-pick">
            <ul class="stick-list">
              {#each nodes as node (node.id)}
                {@const now = ticked(nodes, node)}
                <li style:padding-left="{depth(nodes, node) * 20}px">
                  <label>
                    <input
                      type="checkbox"
                      checked={now === "all"}
                      indeterminate={now === "some"}
                      disabled={!playlistsIn(nodes, node).length}
                      onchange={() => (chosen = toggled(nodes, chosen, node))}
                    />
                    <span class="name">{node.name}</span>
                    {#if !node.folder}<span class="note">{node.tracks}</span>{/if}
                  </label>
                </li>
              {:else}
                <li class="note">There are no playlists on it.</li>
              {/each}
            </ul>
            <p class="note">{picked(nodes, chosen)}</p>
          </div>
          <span class="caption">Bring</span>
          <label class="stick-only">
            <input type="checkbox" bind:checked={phrasesOnly} />
            <span>Only phrases, for tracks you already have</span>
          </label>
          {#if stick.folder && !phrasesOnly}
            <span class="caption">Copy to</span>
            <span class="path" title={stick.folder}>{stick.folder}</span>
          {/if}
        {/if}
      </div>
    {/if}
    {#if stick}
      <p class="note">
        {phrasesOnly
          ? "Nothing is copied and no playlist is made. Your cues and grids stay as they are."
          : "Tracks you already have are not copied. Your own cues, and grids you set by hand, are kept."}
      </p>
    {:else if busy}
      <p class="note">Reading the USB…</p>
    {/if}
  {/if}
  {#if error || follow.error}<p class="error">{error || follow.error}</p>{/if}
  </div>
  {#snippet footer()}
    {#if run?.running}
      <button type="button" onclick={() => void follow.stop()}>{run.export ? "Stop exporting" : "Stop importing"}</button>
    {:else if found && !found.length}
      <button type="button" disabled={busy} onclick={() => void look()}>Look again</button>
    {/if}
  {/snippet}
</Modal>
