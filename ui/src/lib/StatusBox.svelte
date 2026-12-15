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
    title = undefined,
    width = null,
    open = false,
    press = undefined,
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
    title?: string;
    /** In the strip a box is lower and has a fixed width, in pixels. */
    width?: number | null;
    /** The strip shows this fact's subject. */
    open?: boolean;
    /** Makes the box a button. */
    press?: () => void;
  } = $props();

  let box = $state<HTMLElement | null>(null);
  // An arrow says which way to move a fader, so it is larger than the note.
  const arrow = $derived(/^[↑↓]/.test(note) ? note[0] : "");
  const drawn = $derived(strokes(value));
  const gauge = $derived(played == null ? null : (Math.min(1, Math.max(0, played)) * 100).toFixed(1));

  // Every blink counts from the same zero, so two boxes blink together.
  $effect(() => {
    if (!blink || !box) return;
    for (const animation of box.getAnimations()) animation.startTime = 0;
  });
</script>

<!-- A press acts on the way down: a playing deck redraws its boxes before a click lands. -->
<svelte:element
  this={press ? "button" : "div"}
  type={press ? "button" : undefined}
  role={press ? "button" : undefined}
  class="status-box"
  class:blink
  class:open
  class:compact={width != null}
  data-state={level}
  style:width={width != null ? `${width}px` : undefined}
  {title}
  bind:this={box}
  onpointerdown={(event: PointerEvent) => {
    if (!press || event.button !== 0) return;
    event.preventDefault();
    press();
  }}
  onclick={(event: MouseEvent) => event.detail === 0 && press?.()}
>
  {#if gauge != null && level === "idle"}<i class="gauge" style:width="{gauge}%"></i>{/if}
  <div class="top"><span>{label}</span>{#if note}<span>{#if arrow}<i class="arrow">{arrow}</i>{/if}{arrow ? note.slice(1) : note}</span>{/if}</div>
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
    {#if minor}<div class="minor">{#if minor.label}<span>{minor.label}</span>{/if}{minor.value}</div>{/if}
  </div>
</svelte:element>
