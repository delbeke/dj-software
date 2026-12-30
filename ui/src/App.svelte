<script lang="ts">
  import { onMount } from "svelte";
  import { type AnalysisLive, type AutoplayLive, DeckPlaying, HOST_DOWN, loadDeck, loadTrack, readTrackView, watchDecks, type Control, type DeckLive, type DeskState, type LiveMessage, type LoadedFrom, type LoadedTrack } from "./lib/api";
  import { Timeline } from "./lib/align";
  import { follows, leaves, waitsForAutoplay } from "./lib/autoplay";
  import AutoplayBar from "./lib/AutoplayBar.svelte";
  import Deck from "./lib/Deck.svelte";
  import EffectList from "./lib/EffectList.svelte";
  import Joint from "./lib/Joint.svelte";
  import { deckItems } from "./lib/deckMenu";
  import ContextMenu, { type MenuItem } from "./lib/pane/ContextMenu.svelte";
  import type { Playing, Row } from "./lib/pane/model";
  import LibraryPane from "./lib/pane/LibraryPane.svelte";
  import { HostClock } from "./lib/motion";
  import { askBeforeClosing, inWindow } from "./lib/pane/native";
  import { keep, stored } from "./lib/prefs";
  import { keepReading } from "./lib/retry";
  import SettingsStrip from "./lib/SettingsStrip.svelte";
  import { Strip } from "./lib/strip.svelte";
  import { leadingDeck, runTogether, type Running } from "./lib/status";
  import { heardBpm } from "./lib/tempo";
  import { knownZoom } from "./lib/zoom";

  let hostDown = $state(false);
  let notice = $state("");
  let acceptEmpty = false;
  let decks = $state<(LoadedTrack | null)[]>([null, null]);
  let revision = 0;
  let catalogue = $state(0);
  let analysis = $state.raw<AnalysisLive | null>(null);
  let autoplay = $state.raw<AutoplayLive | null>(null);
  const shown: (number | null)[] = [null, null];
  /** `at` is when the deck was at its position, on this page's clock. */
  let live = $state.raw<(DeckLive & { at: number })[]>([blank(), blank()]);
  /** The playlist each deck's track was loaded from. */
  let from = $state.raw<(LoadedFrom | null)[]>([]);
  const clock = new HostClock();
  let pane = $state<ReturnType<typeof LibraryPane> | null>(null);
  // The controller's browse, press, and load counts as last seen. They are
  // totals, so the screen acts on the change; a new connection starts from
  // what it reads.
  let seenBrowse: number | null = null;
  let seenPresses: number | null = null;
  let seenLoads: number[] | null = null;
  // The host tells every open screen about the controller, and each has its own
  // cursor. A copy in a browser tab would load its own row over the window's.
  const hasController = inWindow();

  function followController(message: LiveMessage) {
    const { browse, browsePresses: presses, loads } = message;
    // A press first, so a turn in the same message steps the side it chose.
    if (presses != null) {
      if (seenPresses != null && presses > seenPresses) pane?.browsePress(presses - seenPresses);
      seenPresses = presses;
    }
    if (browse != null) {
      if (seenBrowse != null) pane?.browse(browse - seenBrowse);
      seenBrowse = browse;
    }
    if (loads) {
      const before = seenLoads;
      if (before) loads.forEach((count, deck) => count > (before[deck] ?? 0) && pane?.loadCursor(deck));
      seenLoads = [...loads];
    }
  }

  function blank(): DeckLive & { at: number } {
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
      at: 0,
    };
  }

  let desk = $state.raw<DeskState>({});
  let send: (message: Control) => void = () => {};
  const timeline = new Timeline();
  // One zoom for both decks, so a beat is as wide on the one as on the other.
  let zoom = $state(knownZoom(stored<unknown>("dj.wave.zoom", null)));

  function setZoom(beats: number) {
    zoom = beats;
    keep("dj.wave.zoom", beats);
  }

  const strip = new Strip(
    () => decks,
    () => live,
    () => desk,
    (message) => send(message),
  );

  let menu = $state.raw<{ items: MenuItem[]; x: number; y: number } | null>(null);

  function openDeckMenu(index: number, event: MouseEvent, at: number | null) {
    const deck = strip.deck(index);
    const items = deck
      ? deckItems({ index, live: live[index], cues: deck.cues, hasGrid: deck.grid != null, at }, (message) => send(message))
      : [];
    menu = items.length ? { items, x: event.clientX, y: event.clientY } : null;
  }

  /** Esc goes back to the general settings, unless something on top wants it. */
  function onKey(event: KeyboardEvent) {
    if (event.key !== "Escape" || event.defaultPrevented || strip.subject.kind === "general") return;
    if (document.querySelector('[role="dialog"], [role="menu"]')) return;
    if (event.target instanceof HTMLInputElement && event.target.value !== "") return;
    strip.close();
  }

  const onDecks = $derived(live.map((item) => item.trackId));
  // Through text, so the library only hears of a change and not of every message.
  const playingText = $derived(
    JSON.stringify(
      live.flatMap((item, deck): Playing[] => {
        const source = from[deck];
        return item.playing && item.trackId != null && source ? [{ deck, trackId: item.trackId, ...source }] : [];
      }),
    ),
  );
  const playing = $derived(JSON.parse(playingText) as Playing[]);

  function running(index: number): Running | null {
    const view = decks[index]?.view;
    if (!view) return null;
    const state = live[index].trackId === view.id ? live[index] : null;
    const rate = state?.sampleRate || view.sampleRate || 0;
    const length = state?.duration || view.durationFrames || 0;
    return {
      playing: state?.playing ?? false,
      left: rate > 0 ? Math.max(0, length - (state?.position ?? 0)) / rate : 0,
    };
  }

  /** The BPM the deck sounds at, or null without a track or a grid. */
  function heard(index: number): number | null {
    const view = decks[index]?.view;
    if (!view) return null;
    const tempo = live[index].trackId === view.id ? (live[index].tempo ?? 1) : 1;
    return heardBpm(strip.deck(index)?.grid?.bpm ?? view.bpm, tempo);
  }

  const leader = $derived(leadingDeck(running(0), running(1)));
  // Only the incoming deck is compared, so one clash lights one box.
  const lead = $derived.by(() => {
    const view = decks[leader]?.view;
    return view ? { bpm: heard(leader), key: view.musicalKey } : null;
  });
  /** What a deck is compared with. The next track of autoplay is not mixed in, so it clashes with nothing. */
  function against(index: number) {
    return leader === index || waitsForAutoplay(autoplay, index) ? null : lead;
  }
  const together = $derived(runTogether([0, 1].map((index) => ({ playing: running(index)?.playing ?? false, bpm: heard(index) }))));

  const UNREAD = "That track could not be read.";

  /** Puts a track the host holds on the screen. A read that fails is tried again for as long as the deck has that track. */
  async function show(deck: number, id: number) {
    shown[deck] = id;
    const loaded = await keepReading(
      () => loadTrack(id),
      () => shown[deck] === id,
      // One lost request is back before anyone could read about it.
      (tries) => {
        if (tries > 1) notice = UNREAD;
      },
    );
    if (!loaded) return;
    decks = decks.map((current, index) => (index === deck ? loaded : current));
    if (notice === UNREAD) notice = "";
  }

  async function assign(deck: number, row: Row, source: LoadedFrom | null) {
    shown[deck] = row.id;
    try {
      const result = await loadDeck(deck, row.id, source);
      revision = Math.max(revision, result.revision);
      if (shown[deck] !== row.id) return;
      notice = "";
      void show(deck, row.id);
    } catch (error) {
      if (shown[deck] !== row.id) return;
      notice = error instanceof DeckPlaying ? `Deck ${deck + 1} is playing and keeps its track.` : "That track could not be loaded.";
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
      void show(index, id);
    }
  }

  $effect(() => {
    follow(live.map((item) => item.trackId));
  });

  // An edit in the library (title, colour) or of the grid reaches a track that
  // is already loaded. A host that just started counts from 0.
  let seenCatalogue = 0;
  $effect(() => {
    const value = catalogue;
    if (value === seenCatalogue) return;
    seenCatalogue = value;
    for (let index = 0; index < decks.length; index += 1) {
      const id = decks[index]?.view.id;
      if (id == null) continue;
      void readTrackView(id)
        .then((view) => {
          const current = decks[index];
          if (!current || current.view.id !== id) return;
          decks = decks.map((item, place) => (place === index ? { ...current, view } : item));
        })
        .catch(() => {});
    }
  });

  onMount(() => {
    const feed = watchDecks(
      (message) => {
        if (message.catalogue != null) catalogue = message.catalogue;
        analysis = message.analysis ?? null;
        autoplay = message.autoplay ?? null;
        if (hasController) followController(message);
        if (message.revision < revision) return;
        revision = message.revision;
        const now = performance.now();
        const at = message.at != null && message.sent != null ? clock.local(message.at, message.sent, now) : now;
        const next = message.decks.slice(0, 2).map((deck) => ({ ...deck, at }));
        while (next.length < 2) next.push(blank());
        live = next;
        from = message.from ?? [];
        desk = { tempoRange: message.tempoRange, quantize: message.quantize, master: message.master, sync: message.sync, colorFx: message.colorFx, fx: message.fx, crossfader: message.crossfader, loadLock: message.loadLock, autoGain: message.autoGain, limitDb: message.limitDb, late: message.late, load: message.load };
        strip.settle(now);
      },
      (open) => {
        if (!open) {
          hostDown = true;
          return;
        }
        revision = 0;
        seenBrowse = null;
        seenPresses = null;
        seenLoads = null;
        if (hostDown) acceptEmpty = true;
        hostDown = false;
      },
    );
    send = feed.send;
    // The app stops its host when the window closes. In development the host
    // is a window of its own and plays on.
    let unlisten: (() => void) | null = null;
    if (import.meta.env.PROD) void askBeforeClosing(() => !hostDown && live.some((deck) => deck.playing)).then((off) => (unlisten = off));
    return () => {
      unlisten?.();
      feed.stop();
    };
  });
</script>

<svelte:window onkeydown={onKey} />

<div class="app" class:autoplays={autoplay != null}>
  <Deck index={0} track={decks[0]} live={live[0]?.trackId === decks[0]?.view.id ? live[0] : null} against={against(0)} followed={follows(autoplay, 0)} {strip} {timeline} {zoom} onzoom={setZoom} onmenu={(event, at) => openDeckMenu(0, event, at)} />
  <Deck index={1} track={decks[1]} live={live[1]?.trackId === decks[1]?.view.id ? live[1] : null} against={against(1)} followed={follows(autoplay, 1)} {strip} {timeline} {zoom} onzoom={setZoom} onmenu={(event, at) => openDeckMenu(1, event, at)} />
  <Joint {timeline} on={together} />
  <SettingsStrip {strip} />
  {#if autoplay}
    <AutoplayBar auto={autoplay} live={live[autoplay.deck]} ask={(ask) => send({ do: "autoplay", ask })} />
  {/if}
  <LibraryPane
    bind:this={pane}
    {onDecks}
    {playing}
    {catalogue}
    {analysis}
    refuses={(deck) => (desk.loadLock ?? false) && live[deck].playing}
    busy={!leaves(autoplay, live.map((deck) => deck.playing))}
    onload={(deck, row, source) => void assign(deck, row, source)}
    onconnection={(up) => (hostDown = !up)}
  />
  <EffectList knobs={desk.colorFx} />
  {#if menu}
    <ContextMenu items={menu.items} x={menu.x} y={menu.y} onclose={() => (menu = null)} />
  {/if}
  {#if hostDown || notice}
    <div class="banner" role="status">
      {hostDown ? HOST_DOWN : notice}
    </div>
  {/if}
</div>
