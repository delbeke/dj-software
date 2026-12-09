<script lang="ts">
  import { onMount } from "svelte";
  import type { DeckLive, LoadedTrack } from "./api";
  import { attachWaveform } from "./waveform";

  type Stamp = DeckLive & { receivedAt: number };

  let { index, track, live }: { index: number; track: LoadedTrack | null; live: Stamp | null } =
    $props();

  let canvas = $state<HTMLCanvasElement | null>(null);
  let surface = $state<ReturnType<typeof attachWaveform> | null>(null);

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

  $effect(() => {
    const state = live;
    const duration = state?.duration || view?.durationFrames || 0;
    let handle = 0;
    const tick = (now: number) => {
      const frame = state ? place(state, now) : 0;
      shown = frame;
      const span = duration > 0 ? duration : 0;
      surface?.head(track ? (span > 0 ? frame / span : 0) : -1);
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
    if (!surface) return;
    surface.draw({
      peaks: loaded?.peaks ?? new Uint8Array(),
      durationFrames: loaded?.view.durationFrames ?? null,
      sampleRate: loaded?.view.sampleRate ?? null,
      bpm: loaded?.view.bpm ?? null,
      originFrame: loaded?.view.originFrame ?? null,
      cues: loaded?.view.cues ?? [],
      loops: loaded?.view.loops ?? [],
    });
  });

  onMount(() => {
    if (!canvas) return;
    surface = attachWaveform(canvas);
    return () => surface?.drop();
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
  <div class="wave">
    <canvas bind:this={canvas}></canvas>
  </div>
</section>
