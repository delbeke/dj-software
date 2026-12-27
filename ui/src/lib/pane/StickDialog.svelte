<script lang="ts">
  import { onMount } from "svelte";
  import { cancelStick, findSticks, importStick, openStick, stickRun, type Stick, type StickFound } from "./client";
  import Modal from "./Modal.svelte";
  import { depth, playlistsIn, summary, toggled, type StickNode, type StickRun } from "./sticks";

  let { onclose, ondone }: { onclose: () => void; ondone: (run: StickRun) => void } = $props();

  let found = $state<StickFound[] | null>(null);
  let path = $state("");
  let stick = $state<Stick | null>(null);
  let chosen = $state(new Set<number>());
  let run = $state<StickRun | null>(null);
  let busy = $state(false);
  let error = $state("");

  let open = true;
  let asked = 0;

  onMount(() => {
    void begin();
    return () => {
      open = false;
    };
  });

  function why(failure: unknown): string {
    return failure instanceof Error ? failure.message : "The host did not answer.";
  }

  /** Go on with a run that was left alone, or look for a stick. */
  async function begin() {
    try {
      const current = await stickRun();
      if (current.running) {
        run = current;
        await follow();
        return;
      }
    } catch {
      // Looking for sticks says what is wrong.
    }
    await look();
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
    error = "";
    try {
      await importStick(path, [...chosen]);
      run = await stickRun();
    } catch (failure) {
      error = why(failure);
    } finally {
      busy = false;
    }
    if (run) await follow();
  }

  /** Closing the dialog does not stop the run. Opening it again shows it. */
  async function follow() {
    while (open && run?.running) {
      await new Promise((wait) => setTimeout(wait, 400));
      try {
        run = await stickRun();
        error = "";
      } catch (failure) {
        error = why(failure);
      }
    }
    if (open && run) ondone(run);
  }

  async function stop() {
    try {
      await cancelStick();
    } catch (failure) {
      error = why(failure);
    }
  }

  function ticked(nodes: StickNode[], node: StickNode): "all" | "some" | "none" {
    const inside = playlistsIn(nodes, node);
    const on = inside.filter((id) => chosen.has(id)).length;
    if (!on) return "none";
    return on === inside.length ? "all" : "some";
  }

  const submitLabel = $derived(chosen.size > 1 ? `Import ${chosen.size} playlists` : "Import playlist");
</script>

<Modal
  title="Import from a rekordbox USB"
  {onclose}
  onsubmit={run ? undefined : start}
  {submitLabel}
  busy={busy || !chosen.size}
  wide
>
  {#if run?.running}
    <p>Track {Math.min(run.done + 1, run.total)} of {run.total}</p>
    <p class="dim">{run.title || "Reading the stick…"}</p>
    <p class="dim">Keep the USB in until this is done. You can close this and go on working.</p>
  {:else if run}
    <p>{summary(run)}</p>
    {#if run.error}<p class="error">{run.error}</p>{/if}
    {#if run.notes.length}
      <p>Look at these:</p>
      <ul class="files">
        {#each run.notes as note}<li title={`${note.title}: ${note.reason}`}>{note.title}: {note.reason}</li>{/each}
      </ul>
    {/if}
  {:else if found && !found.length}
    <p>No USB with a rekordbox export was found.</p>
    <p class="dim">Export a playlist to it in rekordbox first, then look again.</p>
  {:else}
    {#if found && found.length > 1}
      <div class="folder-row">
        <select bind:value={path} onchange={() => void read()} aria-label="USB">
          {#each found as one}<option value={one.path}>{one.name} ({one.path})</option>{/each}
        </select>
      </div>
    {/if}
    {#if stick}
      {@const nodes = stick.nodes}
      <p class="dim">{stick.name}</p>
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
              {#if !node.folder}<span class="dim">{node.tracks}</span>{/if}
            </label>
          </li>
        {:else}
          <li class="dim">There are no playlists on it.</li>
        {/each}
      </ul>
      {#if stick.folder}
        <p class="dim">
          New tracks are copied to {stick.folder}. Tracks you already have are not copied. Your own cues, and grids you set
          by hand, are kept.
        </p>
      {/if}
    {:else if busy}
      <p class="dim">Reading the USB…</p>
    {/if}
  {/if}
  {#if error}<p class="error">{error}</p>{/if}
  {#snippet footer()}
    {#if run?.running}
      <button type="button" onclick={() => void stop()}>Stop importing</button>
    {:else if !run}
      <button type="button" disabled={busy} onclick={() => void look()}>Look again</button>
    {/if}
  {/snippet}
</Modal>
