<script lang="ts">
  import { onMount } from "svelte";
  import type { DeckLive, LoadedTrack } from "./api";
  import { attachWaveform } from "./waveform";

  type Stamp = DeckLive & { receivedAt: number };

  let { index, track, live }: { index: number; track: LoadedTrack | null; live: Stamp | null } =
    $props();

  let overviewCanvas = $state<HTMLCanvasElement | null>(null);
  let detailCanvas = $state<HTMLCanvasElement | null>(null);
  let overview = $state<ReturnType<typeof attachWaveform> | null>(null);
  let detail = $state<ReturnType<typeof attachWaveform> | null>(null);

  const view = $derived(track?.view ?? null);
  let shown = $state(0);

  function place(state: Stamp, now: number): number {
    const dt = Math.min(0.1, Math.max(0, (now - state.receivedAt) / 1000));
    let frame = state.position + state.speed * dt;
    const start = state.loopStart;
    const end = state.loopEnd;
    if (start != null && end != null && end > start) {
      const span = end - start;
      let into = (frame - start) % span;
      if (into < 0) into += span;
      frame = start + into;
    }
    if (state.duration > 0) {
      frame = Math.min(Math.max(frame, 0), state.duration);
    } else {
      frame = Math.max(frame, 0);
    }
    return frame;
  }

  function ghost(state: Stamp, now: number): number {
    if (state.slipPosition == null) return -1;
    const dt = Math.min(0.1, Math.max(0, (now - state.receivedAt) / 1000));
    let frame = state.slipPosition + state.speed * dt;
    if (state.duration > 0) {
      frame = Math.min(Math.max(frame, 0), state.duration);
    } else {
      frame = Math.max(frame, 0);
    }
    return frame;
  }

  $effect(() => {
    const state = live;
    const duration = state?.duration || view?.durationFrames || 0;
    let handle = 0;
    const tick = (now: number) => {
      const frame = state ? place(state, now) : 0;
      shown = frame;
      const span = duration > 0 ? duration : 0;
      const fraction = track ? (span > 0 ? frame / span : 0) : -1;
      const unheard = state ? ghost(state, now) : -1;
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

  function clock(seconds: number | null): string {
    if (seconds == null || !Number.isFinite(seconds)) return "—";
    const whole = Math.max(0, Math.floor(seconds));
    return `${Math.floor(whole / 60)}:${String(whole % 60).padStart(2, "0")}`;
  }

  $effect(() => {
    const loaded = track;
    if (!overview || !detail) return;
    const wave = {
      peaks: loaded?.peaks ?? new Uint8Array(),
      durationFrames: loaded?.view.durationFrames ?? null,
      sampleRate: loaded?.view.sampleRate ?? null,
      bpm: loaded?.view.bpm ?? null,
      originFrame: loaded?.view.originFrame ?? null,
      cues: loaded?.view.cues ?? [],
      loops: loaded?.view.loops ?? [],
    };
    overview.draw(wave);
    detail.draw(wave);
  });

  onMount(() => {
    if (overviewCanvas) overview = attachWaveform(overviewCanvas);
    if (detailCanvas) detail = attachWaveform(detailCanvas, true);
    return () => {
      overview?.drop();
      detail?.drop();
    };
  });
</script>

<section class="deck" aria-label="Deck {index + 1}">
  <div class="facts">
    {#if view}
      <div class="title">{view.title || "Untitled"}</div>
      <div class="artist">{view.artist}</div>
      <div class="meta">
        <span class="bpm">{view.bpm != null ? view.bpm.toFixed(1) : "—"}</span>
        <span>{view.musicalKey ?? "—"}</span>
        <span>{clock((live?.sampleRate || view.sampleRate) ? shown / (live?.sampleRate || view.sampleRate || 1) : 0)} / {clock(view.durationFrames != null && view.sampleRate ? view.durationFrames / view.sampleRate : null)}</span>
      </div>
    {:else}
      <div class="idle">Deck {index + 1}</div>
    {/if}
  </div>
  <div class="waves">
    <div class="wave">
      <canvas bind:this={overviewCanvas}></canvas>
    </div>
    <div class="wave detail">
      <canvas bind:this={detailCanvas}></canvas>
    </div>
  </div>
</section>
