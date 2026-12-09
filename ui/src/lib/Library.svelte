<script lang="ts">
  import type { TrackRow } from "./api";

  let {
    rows,
    selectedId,
    status,
    onselect,
    onload,
  }: {
    rows: TrackRow[];
    selectedId: number | null;
    status: string;
    onselect: (id: number) => void;
    onload: (row: TrackRow) => void;
  } = $props();

  const rowHeight = 36;
  let scroller = $state<HTMLDivElement | null>(null);
  let scrollTop = $state(0);
  let height = $state(240);

  const start = $derived(Math.max(0, Math.floor(scrollTop / rowHeight) - 8));
  const count = $derived(Math.ceil(height / rowHeight) + 16);
  const visible = $derived(rows.slice(start, start + count));

  function clock(seconds: number | null): string {
    if (seconds == null || !Number.isFinite(seconds)) return "";
    const whole = Math.max(0, Math.floor(seconds));
    return `${Math.floor(whole / 60)}:${String(whole % 60).padStart(2, "0")}`;
  }

  function onScroll() {
    scrollTop = scroller?.scrollTop ?? 0;
  }
</script>

<div
  class="rows"
  bind:this={scroller}
  bind:clientHeight={height}
  onscroll={onScroll}
  role="list"
  aria-label="Library"
>
  {#if rows.length === 0}
    <p class="status" style:padding="16px">{status}</p>
  {:else}
    <div style:height="{rows.length * rowHeight}px" style:position="relative">
      {#each visible as row, index (row.id)}
        <button
          type="button"
          class="row"
          class:selected={row.id === selectedId}
          style:top="{(start + index) * rowHeight}px"
          aria-current={row.id === selectedId ? "true" : undefined}
          onclick={() => onselect(row.id)}
          ondblclick={() => onload(row)}
        >
          <span class="bpm">{row.bpm != null ? row.bpm.toFixed(1) : ""}</span>
          <span>{row.title || "Untitled"}</span>
          <span>{row.artist}</span>
          <span class="key">{row.musicalKey ?? ""}</span>
          <span class="time">{clock(row.durationSeconds)}</span>
        </button>
      {/each}
    </div>
  {/if}
</div>
