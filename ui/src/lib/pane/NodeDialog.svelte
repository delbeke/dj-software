<script lang="ts">
  import type { NodeChange } from "./client";
  import Modal from "./Modal.svelte";
  import { clock, COLOURS, type NodeView, type SmartQuery } from "./model";

  let {
    node,
    onclose,
    onsave,
  }: {
    node: NodeView;
    onclose: () => void;
    onsave: (change: NodeChange) => Promise<void>;
  } = $props();

  // A copy of the node as the dialog opened. A refresh underneath does not reset the form.
  // svelte-ignore state_referenced_locally
  const start = $state.snapshot(node);
  let name = $state(start.name);
  let notes = $state(start.notes);
  let colour = $state<string | null>(start.colour);
  let locked = $state(start.locked);
  const query = $state<SmartQuery>(
    start.query ?? { text: "", key: "", minBpm: null, maxBpm: null, genre: "", played: null },
  );
  let minBpm = $state(query.minBpm != null ? String(query.minBpm) : "");
  let maxBpm = $state(query.maxBpm != null ? String(query.maxBpm) : "");
  let busy = $state(false);
  let error = $state("");

  const kindName = $derived(
    start.kind === "folder" ? "folder" : start.kind === "smart" ? "smart playlist" : "playlist",
  );

  function tempo(text: string): number | null | "bad" {
    const trimmed = text.trim();
    if (!trimmed) return null;
    const value = Number(trimmed);
    return Number.isFinite(value) && value > 0 ? value : "bad";
  }

  async function save() {
    if (!name.trim()) {
      error = "A name is needed.";
      return;
    }
    const change: NodeChange = {};
    if (start.locked && !locked) change.locked = false;
    if (name.trim() !== start.name) change.name = name.trim();
    if (notes !== start.notes) change.notes = notes;
    if (colour !== start.colour) change.colour = colour;
    if (start.kind === "smart") {
      const min = tempo(minBpm);
      const max = tempo(maxBpm);
      if (min === "bad" || max === "bad") {
        error = "A tempo is a number.";
        return;
      }
      change.query = { ...query, minBpm: min, maxBpm: max };
    }
    if (!start.locked && locked) change.locked = true;
    busy = true;
    error = "";
    try {
      await onsave(change);
      onclose();
    } catch (failure) {
      error = failure instanceof Error ? failure.message : "The change was not saved.";
      busy = false;
    }
  }
</script>

<Modal title="Edit {kindName}" {onclose} onsubmit={save} {busy} wide={start.kind === "smart"}>
  <div class="fields">
    <label class="wide">
      <span>Name</span>
      <input bind:value={name} spellcheck="false" disabled={start.locked && locked} />
    </label>
    <label class="wide">
      <span>Notes</span>
      <textarea rows="3" bind:value={notes} placeholder="Venue, date, what the set is for…" disabled={start.locked && locked}></textarea>
    </label>
    {#if start.kind === "smart"}
      <p class="caption wide">Tracks that match all of these. A blank field matches everything.</p>
      <label class="wide"><span>Words</span><input bind:value={query.text} spellcheck="false" placeholder="Title, artist, album, genre, label, comment, or file" /></label>
      <label class="half"><span>Genre</span><input bind:value={query.genre} spellcheck="false" /></label>
      <label class="half"><span>Key</span><input bind:value={query.key} spellcheck="false" /></label>
      <label class="half"><span>Min BPM</span><input bind:value={minBpm} inputmode="decimal" /></label>
      <label class="half"><span>Max BPM</span><input bind:value={maxBpm} inputmode="decimal" /></label>
      <label class="half">
        <span>Played</span>
        <select
          value={query.played == null ? "any" : query.played ? "played" : "unplayed"}
          onchange={(event) => {
            const value = event.currentTarget.value;
            query.played = value === "any" ? null : value === "played";
          }}
        >
          <option value="any">Any</option>
          <option value="unplayed">Not played</option>
          <option value="played">Played</option>
        </select>
      </label>
    {/if}
    <div class="half">
      <span class="caption">Colour</span>
      <span class="swatches" role="group" aria-label="Colour">
        <button type="button" class="swatch none" class:on={colour === null} aria-label="No colour" onclick={() => (colour = null)}></button>
        {#each COLOURS as choice}
          <button
            type="button"
            class="swatch"
            class:on={colour === choice.value}
            style:background={choice.value}
            aria-label={choice.name}
            title={choice.name}
            onclick={() => (colour = choice.value)}
          ></button>
        {/each}
      </span>
    </div>
    {#if start.kind === "playlist"}
      <label class="check half">
        <input type="checkbox" bind:checked={locked} />
        <span>Locked: the name and the tracks cannot change</span>
      </label>
    {/if}
  </div>
  {#if start.kind !== "folder"}
    <p class="note">{start.tracks} tracks · {clock(start.seconds)} · {start.played} played</p>
  {/if}
  {#if error}<p class="error">{error}</p>{/if}
</Modal>
