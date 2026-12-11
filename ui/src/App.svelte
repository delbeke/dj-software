<script lang="ts">
  import { onMount } from "svelte";
  import {
    addToPlaylist,
    CatalogueError,
    createPlaylist,
    deletePlaylist,
    listPlaylists,
    loadDeck,
    loadTrack,
    playlistTracks,
    removeFromPlaylist,
    searchTracks,
    watchDecks,
    type CatalogueQuery,
    type DeckLive,
    type LoadedTrack,
    type PlaylistSummary,
    type TrackRow,
  } from "./lib/api";
  import Deck from "./lib/Deck.svelte";
  import Library from "./lib/Library.svelte";

  const hostDownMessage = "The host is not running. Start it with dj-host screen.";

  let query = $state("");
  let musicalKey = $state("");
  let minTempo = $state("");
  let maxTempo = $state("");
  let rows = $state<TrackRow[]>([]);
  let status = $state("Opening the catalogue…");
  let notice = $state("");
  let hostDown = $state(false);
  let acceptEmpty = false;
  let selectedId = $state<number | null>(null);
  let playlists = $state<PlaylistSummary[]>([]);
  let openPlaylist = $state<number | null>(null);
  let addTo = $state<number | null>(null);
  let naming = $state(false);
  let playlistName = $state("");
  let nameField = $state<HTMLInputElement | null>(null);
  let savingPlaylist = false;
  let decks = $state<(LoadedTrack | null)[]>([null, null]);
  let revision = 0;
  const shown: (number | null)[] = [null, null];
  let live = $state<(DeckLive & { receivedAt: number })[]>([blank(), blank()]);
  let search: HTMLInputElement | null = null;

  function blank(): DeckLive & { receivedAt: number } {
    return {
      trackId: null,
      position: 0,
      speed: 0,
      playing: false,
      sampleRate: 0,
      duration: 0,
      loopStart: null,
      loopEnd: null,
      slipPosition: null,
      firingCue: null,
      receivedAt: 0,
    };
  }

  const selectedIndex = $derived(rows.findIndex((row) => row.id === selectedId));

  let refreshToken = 0;

  function catalogueQuery(): CatalogueQuery {
    return { text: query, key: musicalKey, minBpm: minTempo, maxBpm: maxTempo };
  }

  function asked(filter: CatalogueQuery): boolean {
    return (
      filter.text.trim() !== "" ||
      filter.key.trim() !== "" ||
      filter.minBpm.trim() !== "" ||
      filter.maxBpm.trim() !== ""
    );
  }

  async function refresh(filter: CatalogueQuery, playlistId: number | null) {
    const token = ++refreshToken;
    try {
      const [found, lists] = await Promise.all([
        playlistId == null ? searchTracks(filter) : playlistTracks(playlistId, filter),
        listPlaylists(),
      ]);
      if (token !== refreshToken) return;
      const returning = hostDown;
      rows = found;
      playlists = lists;
      if (addTo == null || !lists.some((playlist) => playlist.id === addTo)) {
        addTo = lists[0]?.id ?? null;
      }
      if (!found.some((row) => row.id === selectedId)) {
        selectedId = found[0]?.id ?? null;
      }
      hostDown = false;
      notice = "";
      if (returning) acceptEmpty = true;
      if (found.length === 0) {
        status =
          playlistId != null && !asked(filter) ? "This playlist is empty." : "Nothing matches.";
      } else {
        status = "";
      }
    } catch (error) {
      if (token !== refreshToken) return;
      if (playlistId != null && error instanceof CatalogueError && error.status === 404) {
        openPlaylist = null;
        return;
      }
      hostDown = true;
    }
  }

  function onNameKey(event: KeyboardEvent) {
    if (event.key === "Enter") {
      event.preventDefault();
      void commitPlaylist();
    } else if (event.key === "Escape") {
      event.preventDefault();
      naming = false;
      playlistName = "";
    }
  }

  async function commitPlaylist() {
    const name = playlistName.trim();
    if (!name || savingPlaylist) return;
    savingPlaylist = true;
    try {
      const created = await createPlaylist(name);
      naming = false;
      playlistName = "";
      openPlaylist = created.id;
      notice = "";
      await refresh(catalogueQuery(), created.id);
    } catch (error) {
      notice =
        error instanceof CatalogueError && error.status === 409
          ? "A playlist already has that name."
          : "That playlist could not be saved.";
    } finally {
      savingPlaylist = false;
    }
  }

  async function addSelected() {
    if (selectedId == null || addTo == null) return;
    try {
      await addToPlaylist(addTo, selectedId);
      notice = "";
    } catch {
      notice = "That track could not be added.";
    }
  }

  async function removeSelected() {
    if (selectedId == null || openPlaylist == null) return;
    const playlistId = openPlaylist;
    try {
      await removeFromPlaylist(playlistId, selectedId);
      notice = "";
      await refresh(catalogueQuery(), playlistId);
    } catch {
      notice = "That track could not be removed.";
    }
  }

  async function deleteOpen() {
    if (openPlaylist == null) return;
    try {
      await deletePlaylist(openPlaylist);
      openPlaylist = null;
      notice = "";
      await refresh(catalogueQuery(), null);
    } catch {
      notice = "That playlist could not be deleted.";
    }
  }

  function move(step: number) {
    if (rows.length === 0) return;
    const next = selectedIndex < 0 ? 0 : (selectedIndex + step + rows.length) % rows.length;
    selectedId = rows[next].id;
    const scroller = document.querySelector<HTMLElement>(".rows");
    const top = next * 36;
    if (scroller && (top < scroller.scrollTop || top > scroller.scrollTop + scroller.clientHeight - 36)) {
      scroller.scrollTop = Math.max(0, top - scroller.clientHeight / 2);
    }
  }

  async function assign(deck: number, row = rows.find((item) => item.id === selectedId)) {
    if (!row) return;
    shown[deck] = row.id;
    try {
      const result = await loadDeck(deck, row.id);
      revision = Math.max(revision, result.revision);
      const loaded = await loadTrack(row.id);
      if (shown[deck] !== row.id) return;
      decks = decks.map((current, index) => (index === deck ? loaded : current));
    } catch {
      if (shown[deck] !== row.id) return;
      status = "That track could not be loaded.";
      shown[deck] = decks[deck]?.view.id ?? null;
    }
  }

  function follow(ids: (number | null)[]) {
    const dropping = acceptEmpty;
    acceptEmpty = false;
    for (let index = 0; index < ids.length; index += 1) {
      const id = ids[index];
      if (id == null) {
        if (dropping && shown[index] != null) {
          shown[index] = null;
          decks = decks.map((current, place) => (place === index ? null : current));
        }
        continue;
      }
      if (id === shown[index]) continue;
      shown[index] = id;
      void loadTrack(id)
        .then((loaded) => {
          if (shown[index] !== id) return;
          decks = decks.map((current, place) => (place === index ? loaded : current));
        })
        .catch(() => {
          status = "That track could not be read.";
        });
    }
  }

  function onKey(event: KeyboardEvent) {
    if (event.target instanceof HTMLInputElement && event.target.dataset.playlistName != null) {
      return;
    }
    const typing = event.target instanceof HTMLInputElement;
    if (event.key === "ArrowDown") {
      event.preventDefault();
      move(1);
      return;
    }
    if (event.key === "ArrowUp") {
      event.preventDefault();
      move(-1);
      return;
    }
    const deckKey = event.key === "1" ? 0 : event.key === "2" ? 1 : null;
    if (deckKey == null) return;
    if (event.ctrlKey || event.metaKey || !typing) {
      event.preventDefault();
      void assign(deckKey);
    }
  }

  $effect(() => {
    if (naming) nameField?.focus();
  });

  $effect(() => {
    const filter = catalogueQuery();
    const playlistId = openPlaylist;
    const handle = setTimeout(() => {
      void refresh(filter, playlistId);
    }, 120);
    return () => clearTimeout(handle);
  });

  $effect(() => {
    if (!hostDown) return;
    const handle = setInterval(() => {
      void refresh(catalogueQuery(), openPlaylist);
    }, 1000);
    return () => clearInterval(handle);
  });

  $effect(() => {
    follow(live.map((item) => item.trackId));
  });

  onMount(() => {
    window.addEventListener("keydown", onKey);
    search?.focus();
    const stop = watchDecks(
      (message) => {
        if (message.revision < revision) return;
        revision = message.revision;
        const now = performance.now();
        const decks = message.decks.slice(0, 2).map((deck) => ({ ...deck, receivedAt: now }));
        while (decks.length < 2) decks.push(blank());
        live = decks as [(typeof live)[0], (typeof live)[0]];
      },
      (open) => {
        if (!open) {
          hostDown = true;
          return;
        }
        revision = 0;
        if (hostDown) acceptEmpty = true;
        void refresh(catalogueQuery(), openPlaylist);
      },
    );
    return () => {
      stop();
      window.removeEventListener("keydown", onKey);
    };
  });
</script>

<div class="app">
  <Deck index={0} track={decks[0]} live={live[0]?.trackId === decks[0]?.view.id ? live[0] : null} />
  <Deck index={1} track={decks[1]} live={live[1]?.trackId === decks[1]?.view.id ? live[1] : null} />
  <section class="library">
    <header>
      <input
        bind:this={search}
        bind:value={query}
        type="search"
        placeholder="Search"
        aria-label="Search"
        spellcheck="false"
      />
      <input
        class="key"
        bind:value={musicalKey}
        type="text"
        placeholder="Key"
        aria-label="Key"
        spellcheck="false"
      />
      <input
        class="tempo"
        bind:value={minTempo}
        type="text"
        inputmode="decimal"
        placeholder="Min BPM"
        aria-label="Minimum tempo"
        spellcheck="false"
      />
      <input
        class="tempo"
        bind:value={maxTempo}
        type="text"
        inputmode="decimal"
        placeholder="Max BPM"
        aria-label="Maximum tempo"
        spellcheck="false"
      />
      <span class="hint" class:down={(hostDown && rows.length > 0) || notice !== ""}>
        {hostDown && rows.length > 0
          ? hostDownMessage
          : notice || "Ctrl+1 deck 1 · Ctrl+2 deck 2"}
      </span>
    </header>
    <div class="playlists" role="group" aria-label="Playlists">
      <button
        type="button"
        aria-pressed={openPlaylist == null}
        aria-label="All tracks"
        onclick={() => (openPlaylist = null)}
      >All</button>
      {#each playlists as playlist (playlist.id)}
        <button
          type="button"
          aria-pressed={openPlaylist === playlist.id}
          onclick={() => (openPlaylist = playlist.id)}
        >{playlist.name}</button>
      {/each}
      {#if naming}
        <input
          name="playlist"
          data-playlist-name=""
          bind:this={nameField}
          bind:value={playlistName}
          placeholder="Name"
          aria-label="Playlist name"
          spellcheck="false"
          onkeydown={onNameKey}
        />
      {:else}
        <button type="button" onclick={() => (naming = true)}>New</button>
      {/if}
      <div class="actions">
        {#if openPlaylist == null && playlists.length > 0}
          <select
            aria-label="Playlist to add to"
            value={addTo == null ? "" : String(addTo)}
            onchange={(event) => {
              const value = event.currentTarget.value;
              addTo = value === "" ? null : Number(value);
            }}
          >
            {#each playlists as playlist (playlist.id)}
              <option value={String(playlist.id)}>{playlist.name}</option>
            {/each}
          </select>
          <button type="button" onclick={() => void addSelected()} disabled={selectedId == null || addTo == null}>
            Add
          </button>
        {:else if openPlaylist != null}
          <button
            type="button"
            aria-label="Remove from playlist"
            onclick={() => void removeSelected()}
            disabled={selectedId == null}
          >Remove</button>
          <button type="button" aria-label="Delete playlist" onclick={() => void deleteOpen()}>
            Delete
          </button>
        {/if}
      </div>
    </div>
    {#key openPlaylist ?? "all"}
      <Library
        {rows}
        {selectedId}
        status={hostDown && rows.length === 0 ? hostDownMessage : status}
        onselect={(id) => (selectedId = id)}
        onload={(row) => void assign(0, row)}
      />
    {/key}
  </section>
</div>
