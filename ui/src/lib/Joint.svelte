<script lang="ts">
  // The line that makes the playheads of both overviews one while the decks run
  // together. The look and the movement are `.joint` in app.css.
  import { onMount } from "svelte";
  import type { Timeline } from "./align";

  let { timeline, on }: { timeline: Timeline; on: boolean } = $props();

  let line: HTMLDivElement;

  // It also follows while it parts, because a deck that stops can jump to its cue.
  onMount(() => {
    let handle = 0;
    let shown = "";
    const tick = () => {
      // The shader keeps its needle this far from the edges.
      const at = `${(Math.min(Math.max(timeline.playhead(), 0.002), 0.998) * 100).toFixed(2)}%`;
      if (at !== shown) line.style.setProperty("--at", (shown = at));
      handle = requestAnimationFrame(tick);
    };
    handle = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(handle);
  });
</script>

<div class="joint" class:on bind:this={line} aria-hidden="true"></div>
