<script lang="ts">
  import { onMount } from "svelte";
  import {
    loadDeck,
    loadTrack,
    searchTracks,
    watchDecks,
    type DeckLive,
    type LoadedTrack,
    type TrackRow,
  } from "./lib/api";
  import Deck from "./lib/Deck.svelte";
  import Library from "./lib/Library.svelte";

  const hostDownMessage = "The host is not running. Start it with dj-host screen.";

  let query = $state("");
  let rows = $state<TrackRow[]>([]);
  let status = $state("Opening the catalogue…");
  let hostDown = $state(false);
  let acceptEmpty = false;
  let selectedId = $state<number | null>(null);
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

  async function refresh(text: string) {
    const token = ++refreshToken;
    try {
      const found = await searchTracks(text);
      if (token !== refreshToken) return;
      const returning = hostDown;
      rows = found;
      if (!found.some((row) => row.id === selectedId)) {
        selectedId = found[0]?.id ?? null;
      }
      hostDown = false;
      if (returning) acceptEmpty = true;
      status = found.length === 0 ? "Nothing matches." : "";
    } catch {
      if (token !== refreshToken) return;
      hostDown = true;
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
      status = "That track could not be loaded.";
      if (shown[deck] === row.id) shown[deck] = decks[deck]?.view.id ?? null;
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
    const text = query;
    const handle = setTimeout(() => {
      void refresh(text);
    }, 120);
    return () => clearTimeout(handle);
  });

  $effect(() => {
    if (!hostDown) return;
    const handle = setInterval(() => {
      void refresh(query);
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
        void refresh(query);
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
      <span class="hint" class:down={hostDown && rows.length > 0}>
        {hostDown && rows.length > 0 ? hostDownMessage : "Ctrl+1 deck 1 · Ctrl+2 deck 2"}
      </span>
    </header>
    <Library
      {rows}
      {selectedId}
      status={hostDown && rows.length === 0 ? hostDownMessage : status}
      onselect={(id) => (selectedId = id)}
      onload={(row) => void assign(0, row)}
    />
  </section>
</div>
