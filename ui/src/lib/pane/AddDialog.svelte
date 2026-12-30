<script lang="ts">
  // Finds one playlist among many, for the tracks that go into it.
  import { tick } from "svelte";
  import Modal from "./Modal.svelte";
  import { findPlaylists, type AddPlace, type NodeView } from "./model";
  import PlayMark from "./PlayMark.svelte";

  let {
    nodes,
    playing,
    count,
    onclose,
    onadd,
  }: {
    nodes: NodeView[];
    /** The decks that play from each playlist. */
    playing: Map<number, number[]>;
    /** How many tracks are added. */
    count: number;
    onclose: () => void;
    onadd: (node: NodeView, place: AddPlace) => void;
  } = $props();

  const PLACES: [AddPlace, string][] = [
    ["start", "Start"],
    ["playing", "After playing track"],
    ["end", "End"],
  ];

  let text = $state("");
  let picked = $state<number | null>(null);
  let wanted = $state<AddPlace>("end");
  let list = $state<HTMLDivElement | null>(null);

  const found = $derived(findPlaylists(nodes, text));
  /** The picked one while the search still finds it, else the first that takes tracks. */
  const chosen = $derived((found.find(({ node }) => node.id === picked) ?? found.find(({ node }) => !node.locked))?.node ?? null);
  const plays = $derived(chosen != null && playing.has(chosen.id));
  const place = $derived(wanted === "playing" && !plays ? "end" : wanted);

  function add() {
    if (!chosen || chosen.locked) return;
    // Before closing: that clears the tracks.
    onadd(chosen, place);
    onclose();
  }

  async function step(by: number) {
    const open = found.filter(({ node }) => !node.locked);
    if (!open.length) return;
    const at = open.findIndex(({ node }) => node.id === chosen?.id);
    picked = open[Math.max(0, Math.min(open.length - 1, at + by))].node.id;
    await tick();
    list?.querySelector("[aria-selected='true']")?.scrollIntoView({ block: "nearest" });
  }

  function onKey(event: KeyboardEvent) {
    const by = { ArrowDown: 1, ArrowUp: -1, PageDown: 8, PageUp: -8 }[event.key];
    if (by == null) return;
    event.preventDefault();
    void step(by);
  }
</script>

<Modal
  title={count === 1 ? "Add to playlist" : `Add ${count} tracks to playlist`}
  {onclose}
  onsubmit={add}
  submitLabel="Add"
  busy={!chosen || chosen.locked}
>
  <div class="fields">
    <label class="wide">
      <span>Playlist</span>
      <input
        type="search"
        placeholder="Name or folder"
        spellcheck="false"
        role="combobox"
        aria-expanded="true"
        aria-controls="add-found"
        aria-activedescendant={chosen ? `add-${chosen.id}` : undefined}
        bind:value={text}
        oninput={() => {
          picked = null;
          list?.scrollTo({ top: 0 });
        }}
        onkeydown={onKey}
      />
    </label>
  </div>
  <div class="found" id="add-found" role="listbox" aria-label="Playlists" bind:this={list}>
    {#each found as { node, folders } (node.id)}
      <!-- The search field takes the keys. -->
      <!-- svelte-ignore a11y_click_events_have_key_events -->
      <div
        class="choice"
        id="add-{node.id}"
        role="option"
        aria-selected={node.id === chosen?.id}
        aria-disabled={node.locked}
        tabindex="-1"
        onpointerdown={(event) => event.preventDefault()}
        onclick={() => {
          if (!node.locked) picked = node.id;
        }}
        ondblclick={() => {
          if (!node.locked) add();
        }}
      >
        <span class="mark">{#if playing.has(node.id)}<PlayMark decks={playing.get(node.id)} />{/if}</span>
        <span class="name">{node.name}</span>
        {#if node.locked}<span class="lock" title="Locked">🔒︎</span>{/if}
        <span class="folders">{folders}</span>
      </div>
    {:else}
      <p class="status">No playlist matches.</p>
    {/each}
  </div>
  <div class="places">
    <span class="caption" id="add-place">Place in the playlist</span>
    <div class="row" role="radiogroup" aria-labelledby="add-place">
      {#each PLACES as [id, label] (id)}
        {@const off = id === "playing" && !plays}
        <label class:on={place === id} class:off title={off ? "Nothing plays from this playlist" : undefined}>
          <input type="radio" name="place" checked={place === id} disabled={off} onchange={() => (wanted = id)} />
          {label}
        </label>
      {/each}
    </div>
  </div>
</Modal>
