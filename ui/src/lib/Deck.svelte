<script lang="ts">
  import { onMount, untrack } from "svelte";
  import { laneOf, type Timeline } from "./align";
  import type { CueMark, DeckLive, LoadedTrack } from "./api";
  import { drawnAt, follow, type Glide, type Motion } from "./motion";
  import Key from "./Key.svelte";
  import { attachPhrases, PHRASE_NAME } from "./phrases";
  import StatusBox from "./StatusBox.svelte";
  import { place, type MarkId } from "./strip";
  import type { Strip } from "./strip.svelte";
  import { bpmStatus, clock, gainStatus, keyStatus, pitchStatus, timeStatus } from "./status";
  import { heardBpm, tempoPercent } from "./tempo";
  import type { Stretch } from "./tempos";
  import { drag } from "./pane/drag.svelte";
  import { attachWaveform, liveLoop, loopKey, type Edit } from "./waveform";
  import { zoomStep } from "./zoom";

  type Stamp = DeckLive & { at: number };

  /** One list for every such track, so nothing is drawn again for a new empty one. */
  const ONE_TEMPO: Stretch[] = [];

  let {
    index,
    track,
    live,
    against,
    followed,
    strip,
    timeline,
    zoom,
    onzoom,
    onmenu,
  }: {
    index: number;
    track: LoadedTrack | null;
    live: Stamp | null;
    /** What this deck is mixed into. Null on the deck that leads. */
    against: { bpm: number | null; key: string | null } | null;
    /** Autoplay goes on after this track, so its end is not a warning. */
    followed: boolean;
    strip: Strip;
    /** Places the overviews of both decks on one time. */
    timeline: Timeline;
    /** The beats in the zoomed wave, the same on both decks. */
    zoom: number;
    onzoom: (beats: number) => void;
    /** Open the deck's menu. `at` is the frame under the pointer, if it is over a wave. */
    onmenu: (event: MouseEvent, at: number | null) => void;
  } = $props();

  let overviewCanvas = $state<HTMLCanvasElement | null>(null);
  let detailCanvas = $state<HTMLCanvasElement | null>(null);
  let overviewMarks = $state<HTMLCanvasElement | null>(null);
  let detailMarks = $state<HTMLCanvasElement | null>(null);
  let overview = $state<ReturnType<typeof attachWaveform> | null>(null);
  let detail = $state<ReturnType<typeof attachWaveform> | null>(null);
  let phraseCanvas = $state<HTMLCanvasElement | null>(null);
  /** Where the pointer is on the strip, 0 to 1, and what is there. */
  let pointed = $state<number | null>(null);
  let pointedName = $state("");
  let pointedTheirs = $state("");
  let phraseStrip = $state<ReturnType<typeof attachPhrases> | null>(null);

  const view = $derived(track?.view ?? null);
  // The deck's own cues once it holds this track, so a cue set on the
  // controller moves at once. The catalogue's until then.
  const cues = $derived.by((): CueMark[] => {
    const deck = strip.deck(index);
    if (deck) return deck.cues;
    return view?.cues ?? [];
  });
  const deckLoop = $derived(liveLoop(live, view?.id ?? null));
  const deckLoopKey = $derived(loopKey(deckLoop));
  const tempo = $derived(live?.tempo ?? 1);
  // The deck's grid, or the catalogue's until the deck has the track.
  const grid = $derived.by(() => {
    const deck = strip.deck(index);
    if (deck) return deck.grid;
    return view?.bpm != null ? { bpm: view.bpm, origin: view.originFrame ?? 0 } : null;
  });
  const bpm = $derived(heardBpm(grid?.bpm ?? null, tempo));
  const gainIs = $derived(gainStatus(view ? (live?.gain ?? null) : null, strip.autoGain ?? true));
  const percent = $derived(tempoPercent(tempo));
  const cueKey = $derived(
    cues.map((cue) => `${cue.kind}${cue.slot}:${cue.frame}-${cue.endFrame ?? ""}${cue.auto ? "a" : ""}`).join(","),
  );
  const dropHere = $derived(drag.active && drag.target?.kind === "deck" && drag.target.deck === index && !drag.target.refused);
  let shown = $state(0);
  const rate = $derived(live?.sampleRate || view?.sampleRate || 0);
  const length = $derived(live?.duration || view?.durationFrames || 0);
  const left = $derived(view && rate > 0 && length > 0 ? Math.max(0, length - shown) / rate : null);
  const bpmIs = $derived(bpmStatus(grid?.bpm ?? null, bpm, against?.bpm ?? null, strip.range));
  const keyIs = $derived(keyStatus(view?.musicalKey ?? null, against?.key ?? null));
  const pitchIs = $derived(pitchStatus(view ? tempo : null, live?.playing ?? false, strip.range));
  const timeIs = $derived(timeStatus(left, live?.playing ?? false, live?.loopEnd != null, followed));
  let head: Glide | null = null;
  let ghostHead: Glide | null = null;

  function sample(state: Stamp, position: number, inLoop: boolean): Motion {
    return {
      position,
      speed: state.speed,
      at: state.at,
      loopStart: inLoop ? state.loopStart : null,
      loopEnd: inLoop ? state.loopEnd : null,
      duration: state.duration,
    };
  }

  $effect(() => {
    const state = live;
    const now = performance.now();
    head = state && follow(head, sample(state, state.position, true), now);
    ghostHead =
      state?.slipPosition == null ? null : follow(ghostHead, sample(state, state.slipPosition, false), now);
  });

  // One loop for as long as the deck is on the screen. The frame's own time is
  // even; the moment its callback runs is not.
  onMount(() => {
    let handle = 0;
    const tick = (now: number) => {
      const frame = head ? drawnAt(head, now) : 0;
      shown = frame;
      const span = length > 0 ? length : 0;
      const fraction = track ? (span > 0 ? frame / span : 0) : -1;
      const unheard = ghostHead ? drawnAt(ghostHead, now) : -1;
      const ghostFraction = track && unheard >= 0 && span > 0 ? unheard / span : -1;
      const firingFrame = live?.firingCue;
      const firingFraction =
        track && firingFrame != null && span > 0 ? firingFrame / span : -1;
      detail?.centre(looking(span));
      overview?.show(timeline.place(index, track ? laneOf(frame, span, rate, tempo) : null));
      overview?.head(fraction, ghostFraction, firingFraction);
      if (overview) phraseStrip?.show(overview.view());
      // The strip moves under a pointer that stands still.
      if (pointed != null && phraseCanvas && phraseStrip) {
        const under = phraseStrip.nameAt(pointed * phraseCanvas.clientWidth);
        pointedName = under.name;
        pointedTheirs = under.theirs;
      }
      detail?.head(fraction, ghostFraction, firingFraction);
      handle = requestAnimationFrame(tick);
    };
    handle = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(handle);
  });

  $effect(() => {
    const loaded = track;
    if (!overview || !detail) return;
    const wave = {
      peaks: loaded?.peaks ?? new Uint8Array(),
      durationFrames: loaded?.view.durationFrames ?? null,
      sampleRate: loaded?.view.sampleRate ?? null,
      bpm: untrack(() => drawn?.bpm ?? null),
      originFrame: untrack(() => drawn?.origin ?? null),
      tempos: untrack(() => tempos),
      cues: untrack(() => cues),
      loops: loaded?.view.loops ?? [],
    };
    overview.draw(wave);
    detail.draw(wave);
  });

  const phrases = $derived(view?.phrases ?? []);
  const parts = $derived(view?.parts ?? []);
  const phraseNames = $derived((parts.length ? parts : phrases).map((phrase) => PHRASE_NAME[phrase.kind]).join(", "));
  $effect(() => phraseStrip?.draw(parts, phrases, view?.durationFrames ?? 0));

  // On a track whose tempo changes the zoom keeps to the usual one, so the
  // wave does not breathe with the drummer.
  const tempos = $derived.by((): Stretch[] => {
    const deck = strip.deck(index);
    const parts = deck ? deck.tempos : view?.tempos;
    return parts?.length ? parts : ONE_TEMPO;
  });
  const drawn = $derived(tempos.length && view?.bpm != null ? { bpm: view.bpm, origin: view.originFrame ?? 0 } : grid);
  const gridBpm = $derived(drawn?.bpm ?? null);
  const gridOrigin = $derived(drawn?.origin ?? null);
  $effect(() => {
    overview?.grid(gridBpm, gridOrigin, tempos);
    detail?.grid(gridBpm, gridOrigin, tempos);
  });

  const open = $derived("deck" in strip.subject && strip.subject.deck === index ? strip.subject : null);
  const edit = $derived.by((): Edit => {
    if (open?.kind === "grid") return { kind: "grid" };
    return open?.kind === "mark" ? { kind: "mark", mark: open.mark } : null;
  });
  $effect(() => {
    const next = edit;
    untrack(() => {
      overview?.edit(next);
      detail?.edit(next);
    });
  });

  const closer = $derived(zoomStep(zoom, 1));
  const further = $derived(zoomStep(zoom, -1));
  $effect(() => detail?.zoom(zoom));

  type Grab = { x: number; from: number; frames: number; middle: number; moved: boolean };
  let grab: Grab | null = null;
  let cursor = $state("");
  let overHead = $state(false);
  let overTrack = $state(false);
  /** The overview moves the playhead, but only while the deck cannot be heard. */
  const seekable = $derived(live?.faderDown ?? false);
  const overviewCursor = $derived(!live ? "" : overHead || (seekable && overTrack) ? "pointer" : "not-allowed");

  /** What the zoomed wave is centred on, or null for the playhead. A paused
   * deck looks at the open mark, and holds still while something is dragged. */
  function looking(span: number): number | null {
    if (!(span > 0) || live?.playing) return null;
    if (grab?.moved) return grab.middle;
    const mark = open?.kind === "mark" ? strip.mark(index, open.mark) : null;
    return mark ? mark.frame / span : null;
  }

  function offset(event: PointerEvent): { x: number; y: number; width: number } {
    const box = (event.currentTarget as HTMLElement).getBoundingClientRect();
    return { x: event.clientX - box.left, y: event.clientY - box.top, width: box.width };
  }

  /** The place in the track under `x` on the overview, or null beside the track. */
  function trackAt(x: number, width: number): number | null {
    const seen = overview?.view();
    if (!seen || !(width > 0)) return null;
    const at = seen.origin + (x / width) * seen.span;
    return at >= 0 && at <= 1 ? at : null;
  }

  /** A right-click. The place in the track is taken when the menu opens, so
   * it stays the one that was pointed at while the wave moves on. */
  function menuOn(event: MouseEvent, wave: typeof overview) {
    event.preventDefault();
    event.stopPropagation();
    const box = (event.currentTarget as HTMLElement).getBoundingClientRect();
    const seen = wave?.view();
    const at = seen && box.width > 0 ? seen.origin + ((event.clientX - box.left) / box.width) * seen.span : -1;
    onmenu(event, length > 0 && at >= 0 && at <= 1 ? at * length : null);
  }

  function waveDown(event: PointerEvent, zoomed: boolean) {
    const wave = zoomed ? detail : overview;
    if (event.button !== 0 || !wave || !strip.deck(index)) return;
    const { x, y, width } = offset(event);
    // With the grid open the zoomed wave moves the grid, also on a mark.
    const hit = zoomed && open?.kind === "grid" ? null : wave.markAt(x, zoomed ? null : y);
    if (hit && !(open?.kind === "mark" && open.mark.kind === hit.kind && open.mark.slot === hit.slot)) {
      strip.open({ kind: "mark", deck: index, mark: { kind: hit.kind, slot: hit.slot } });
    }
    if (!zoomed) {
      const to = trackAt(x, width);
      if (!hit && seekable && length > 0 && to != null) strip.seek(index, to * length);
      return;
    }
    const from = target();
    if (from == null) return;
    const seen = wave.view();
    grab = { x: event.clientX, from, frames: (seen.span * length) / width, middle: seen.origin + seen.span / 2, moved: false };
    (event.currentTarget as HTMLElement).setPointerCapture(event.pointerId);
  }

  /** The frame a drag on the zoomed wave moves. */
  function target(): number | null {
    const subject = "deck" in strip.subject && strip.subject.deck === index ? strip.subject : null;
    if (subject?.kind === "grid") return strip.deck(index)?.flexible ? null : (grid?.origin ?? null);
    return subject?.kind === "mark" ? (strip.mark(index, subject.mark)?.frame ?? null) : null;
  }

  const SNAP_PX = 8;

  function waveMove(event: PointerEvent, zoomed: boolean) {
    if (!zoomed) {
      const { x, y, width } = offset(event);
      overHead = overview?.markAt(x, y) != null;
      overTrack = trackAt(x, width) != null;
      return;
    }
    if (!grab) {
      const overMark = open?.kind !== "grid" && detail?.markAt(offset(event).x);
      cursor = overMark ? "pointer" : target() != null ? "ew-resize" : "";
      return;
    }
    const along = event.clientX - grab.x;
    if (!grab.moved && Math.abs(along) < 3) return;
    const again = grab.moved;
    grab.moved = true;
    const to = grab.from + along * grab.frames;
    const subject = strip.subject;
    if (subject.kind === "grid" && grid) strip.setGrid(index, { ...grid, origin: to }, again);
    if (subject.kind === "mark") dragMark(subject.mark, to, grab.frames, event.shiftKey, again);
  }

  function dragMark(id: MarkId, to: number, frames: number, free: boolean, again: boolean) {
    const mark = strip.mark(index, id);
    if (!mark) return;
    const near = strip.gridAt(index, to);
    const off = near && rate > 0 ? place(near, rate, to).off : Infinity;
    const snapped = !free && Math.abs(off) / frames < SNAP_PX ? to - off : to;
    strip.moveMark(index, id, snapped - mark.frame, again);
  }

  function waveUp() {
    grab = null;
  }

  $effect(() => {
    cueKey;
    const marks = untrack(() => cues);
    overview?.marks(marks);
    detail?.marks(marks);
  });

  $effect(() => {
    deckLoopKey;
    const next = untrack(() => deckLoop);
    overview?.loop(next);
    detail?.loop(next);
  });

  onMount(() => {
    if (overviewCanvas) overview = attachWaveform(overviewCanvas, false, overviewMarks);
    if (detailCanvas) detail = attachWaveform(detailCanvas, true, detailMarks);
    if (phraseCanvas) phraseStrip = attachPhrases(phraseCanvas);
    return () => {
      overview?.drop();
      detail?.drop();
      phraseStrip?.drop();
    };
  });
</script>

<section class="deck" class:drop-deck={dropHere} aria-label="Deck {index + 1}" data-deck={index} oncontextmenu={(event) => menuOn(event, null)}>
  <div class="facts" class:coloured={!!view?.colour} style:--track-colour={view?.colour ?? undefined}>
    <div>
      <div class="title">{view ? view.title || "Untitled" : `Deck ${index + 1}`}</div>
      <div class="artist">{view ? view.artist : "Empty"}</div>
    </div>
    <div class="boxes">
      <StatusBox
        label="BPM"
        value={bpm != null ? bpm.toFixed(2) : "—"}
        state={bpmIs.state}
        note={bpmIs.note}
        minor={grid ? { label: "Orig", value: grid.bpm.toFixed(2) } : null}
        title="Open the beat grid"
        open={open?.kind === "grid"}
        press={live ? () => strip.open({ kind: "grid", deck: index }) : undefined}
      />
      <StatusBox label={keyIs.note || "Key"} value={view?.musicalKey?.trim() || "—"} state={keyIs.state} />
      <StatusBox
        label="Left"
        value={clock(left, timeIs.state === "warn" || timeIs.state === "alarm")}
        state={timeIs.state}
        note={left != null ? `of ${clock(length / rate)}` : ""}
        played={left != null ? shown / length : null}
        blink={timeIs.blink}
      />
      <StatusBox
        label={pitchIs.label}
        value={view ? percent : "—"}
        state={pitchIs.state}
        blink={pitchIs.blink}
        title="Open the tempo"
        open={open?.kind === "tempo"}
        press={live ? () => strip.open({ kind: "tempo", deck: index }) : undefined}
      />
    </div>
  </div>
  <div class="waves">
    <div class="overview">
      <div class="gain">
        {#if view}
          <span title="Added to the track before the channel fader">Gain <b>{gainIs.value}</b> dB</span>
          <span title={gainIs.guess ? "This track is not analysed yet, so auto gain takes it for a club track" : "What auto gain adds"}
            >Auto <b>{gainIs.auto}</b>{#if gainIs.guess}{" guess"}{/if}</span
          >
          <span title="What the TRIM knob adds">Trim <b>{gainIs.trim}</b></span>
        {/if}
      </div>
      <!-- A shortcut. The boxes and the keys of the strip do the same without a mouse. -->
      <!-- svelte-ignore a11y_no_static_element_interactions -->
      <div
        class="wave"
        style:cursor={overviewCursor}
        onpointerdown={(event) => waveDown(event, false)}
        onpointermove={(event) => waveMove(event, false)}
        oncontextmenu={(event) => menuOn(event, overview)}
      >
        <canvas bind:this={overviewCanvas}></canvas>
        <canvas class="marks" bind:this={overviewMarks}></canvas>
      </div>
      <canvas
        class="phrases"
        aria-label={phraseNames ? `Parts: ${phraseNames}` : "No parts"}
        bind:this={phraseCanvas}
        onpointermove={(event) => (pointed = event.offsetX / event.currentTarget.clientWidth)}
        onpointerleave={() => (pointed = null)}
      ></canvas>
      {#if pointed != null && pointedName}
        <div class="part-name" style:--at={pointed}>
          {pointedName}
          {#if pointedTheirs}<span>rekordbox: {pointedTheirs}</span>{/if}
        </div>
      {/if}
    </div>
    <div class="detail">
      <!-- svelte-ignore a11y_no_static_element_interactions -->
      <div
        class="wave"
        style:cursor
        onpointerdown={(event) => waveDown(event, true)}
        onpointermove={(event) => waveMove(event, true)}
        oncontextmenu={(event) => menuOn(event, detail)}
        onpointerup={waveUp}
        onpointercancel={waveUp}
      >
        <canvas bind:this={detailCanvas}></canvas>
        <canvas class="marks" bind:this={detailMarks}></canvas>
      </div>
      <!-- An open grid or mark has its own zoom. -->
      {#if view && !edit}
        <div class="zoom">
          <Key text="+" title="Zoom in, on both decks" off={closer == null} press={() => closer != null && onzoom(closer)} />
          <Key text="−" title="Zoom out, on both decks" off={further == null} press={() => further != null && onzoom(further)} />
        </div>
      {/if}
    </div>
  </div>
</section>
