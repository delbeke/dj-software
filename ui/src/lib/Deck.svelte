<script lang="ts">
  import { onMount, untrack } from "svelte";
  import type { CueMark, DeckLive, LoadedTrack } from "./api";
  import { drawnAt, follow, type Glide, type Motion } from "./motion";
  import StatusBox from "./StatusBox.svelte";
  import { bpmStatus, clock, keyStatus, timeStatus } from "./status";
  import { heardBpm, tempoPercent } from "./tempo";
  import { drag } from "./pane/drag.svelte";
  import { attachWaveform, liveLoop, loopKey } from "./waveform";

  type Stamp = DeckLive & { receivedAt: number };

  let {
    index,
    track,
    live,
    against,
  }: {
    index: number;
    track: LoadedTrack | null;
    live: Stamp | null;
    /** What this deck is mixed into. Null on the deck that leads. */
    against: { bpm: number | null; key: string | null } | null;
  } = $props();

  let overviewCanvas = $state<HTMLCanvasElement | null>(null);
  let detailCanvas = $state<HTMLCanvasElement | null>(null);
  let overviewMarks = $state<HTMLCanvasElement | null>(null);
  let detailMarks = $state<HTMLCanvasElement | null>(null);
  let overview = $state<ReturnType<typeof attachWaveform> | null>(null);
  let detail = $state<ReturnType<typeof attachWaveform> | null>(null);

  const view = $derived(track?.view ?? null);
  // The deck's own cues once it holds this track, so a cue set on the
  // controller moves at once. The catalogue's until then.
  const cues = $derived.by((): CueMark[] => {
    if (view && live && live.trackId === view.id && live.cues) return live.cues;
    return view?.cues ?? [];
  });
  const deckLoop = $derived(liveLoop(live, view?.id ?? null));
  const deckLoopKey = $derived(loopKey(deckLoop));
  const tempo = $derived(live?.tempo ?? 1);
  const bpm = $derived(heardBpm(view?.bpm ?? null, tempo));
  const percent = $derived(tempoPercent(tempo));
  const cueKey = $derived(
    cues.map((cue) => `${cue.kind}${cue.slot}:${cue.frame}-${cue.endFrame ?? ""}`).join(","),
  );
  const dropHere = $derived(drag.active && drag.target?.kind === "deck" && drag.target.deck === index);
  let shown = $state(0);
  const rate = $derived(live?.sampleRate || view?.sampleRate || 0);
  const length = $derived(live?.duration || view?.durationFrames || 0);
  const left = $derived(view && rate > 0 && length > 0 ? Math.max(0, length - shown) / rate : null);
  const bpmIs = $derived(bpmStatus(view?.bpm ?? null, bpm, against?.bpm ?? null));
  const keyIs = $derived(keyStatus(view?.musicalKey ?? null, against?.key ?? null));
  const timeIs = $derived(timeStatus(left, live?.playing ?? false, live?.loopEnd != null));
  let head: Glide | null = null;
  let ghostHead: Glide | null = null;

  function sample(state: Stamp, position: number, inLoop: boolean): Motion {
    return {
      position,
      speed: state.speed,
      receivedAt: state.receivedAt,
      loopStart: inLoop ? state.loopStart : null,
      loopEnd: inLoop ? state.loopEnd : null,
      duration: state.duration,
    };
  }

  $effect(() => {
    const state = live;
    const duration = state?.duration || view?.durationFrames || 0;
    if (!state) {
      head = null;
      ghostHead = null;
    } else {
      head = follow(head, sample(state, state.position, true));
      ghostHead =
        state.slipPosition == null
          ? null
          : follow(ghostHead, sample(state, state.slipPosition, false));
    }
    let handle = 0;
    const tick = (now: number) => {
      const frame = head ? drawnAt(head, now) : 0;
      shown = frame;
      const span = duration > 0 ? duration : 0;
      const fraction = track ? (span > 0 ? frame / span : 0) : -1;
      const unheard = ghostHead ? drawnAt(ghostHead, now) : -1;
      const ghostFraction = track && unheard >= 0 && span > 0 ? unheard / span : -1;
      const firingFrame = state?.firingCue;
      const firingFraction =
        track && firingFrame != null && span > 0 ? firingFrame / span : -1;
      overview?.head(fraction, ghostFraction, firingFraction);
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
      bpm: loaded?.view.bpm ?? null,
      originFrame: loaded?.view.originFrame ?? null,
      cues: untrack(() => cues),
      loops: loaded?.view.loops ?? [],
    };
    overview.draw(wave);
    detail.draw(wave);
  });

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
    return () => {
      overview?.drop();
      detail?.drop();
    };
  });
</script>

<section class="deck" class:drop-deck={dropHere} aria-label="Deck {index + 1}" data-deck={index}>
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
        minor={view?.bpm != null ? { label: "Orig", value: view.bpm.toFixed(2) } : null}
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
      <StatusBox label="Pitch %" value={view ? percent : "—"} state={view ? "idle" : "none"} />
    </div>
  </div>
  <div class="waves">
    <div class="wave">
      <canvas bind:this={overviewCanvas}></canvas>
      <canvas class="marks" bind:this={overviewMarks}></canvas>
    </div>
    <div class="wave detail">
      <canvas bind:this={detailCanvas}></canvas>
      <canvas class="marks" bind:this={detailMarks}></canvas>
    </div>
  </div>
</section>
