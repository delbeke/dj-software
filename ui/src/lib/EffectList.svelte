<script lang="ts">
  import { fade } from "svelte/transition";
  import { COLOR_EFFECTS, type ColorEffect } from "./api";

  // The effects of the CFX knobs, while the controller chooses one. The host
  // opens and closes it, and a click goes through it.
  let { knobs }: { knobs: ColorEffect | undefined } = $props();
</script>

{#if knobs?.list}
  <div class="effect-list" role="status" aria-label="CFX" out:fade={{ duration: 150 }}>
    <div class="head"><span>CFX</span><span>{knobs.on ? "On" : "Off"}</span></div>
    {#each COLOR_EFFECTS as [id, name] (id)}
      <div class="effect" aria-current={id === knobs.effect}>{name}</div>
    {/each}
  </div>
{/if}
