<script lang="ts">
  import { strokes } from "./glyphs";
  import type { State } from "./status";

  let {
    label,
    value,
    state: level = "idle",
    note = "",
    minor = null,
    played = null,
    blink = false,
  }: {
    label: string;
    value: string;
    state?: State;
    note?: string;
    /** A second value that matters less, with its own label. */
    minor?: { label: string; value: string } | null;
    /** A gauge behind the text, 0 to 1. Drawn only while the box is idle. */
    played?: number | null;
    blink?: boolean;
  } = $props();

  let box = $state<HTMLElement | null>(null);
  const drawn = $derived(strokes(value));
  const gauge = $derived(played == null ? null : (Math.min(1, Math.max(0, played)) * 100).toFixed(1));

  // Every blink counts from the same zero, so two boxes blink together.
  $effect(() => {
    if (!blink || !box) return;
    for (const animation of box.getAnimations()) animation.startTime = 0;
  });
</script>

<div class="status-box" class:blink data-state={level} bind:this={box}>
  {#if gauge != null && level === "idle"}<i class="gauge" style:width="{gauge}%"></i>{/if}
  <div class="top"><span>{label}</span>{#if note}<span>{note}</span>{/if}</div>
  <div class="values">
    <div class="value">
      {#if drawn}
        <svg viewBox="-0.6 -0.6 {(drawn.width + 1.2).toFixed(2)} 7.2" preserveAspectRatio="xMinYMid meet" role="img" aria-label={value}>
          <path d={drawn.path} />
        </svg>
      {:else}
        {value}
      {/if}
    </div>
    {#if minor}<div class="minor"><span>{minor.label}</span>{minor.value}</div>{/if}
  </div>
</div>
