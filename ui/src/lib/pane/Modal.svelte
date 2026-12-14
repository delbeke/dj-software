<script lang="ts">
  import { onMount, type Snippet } from "svelte";

  let {
    title,
    onclose,
    onsubmit,
    submitLabel = "Save",
    busy = false,
    danger = false,
    wide = false,
    children,
    footer,
  }: {
    title: string;
    onclose: () => void;
    onsubmit?: () => void;
    submitLabel?: string;
    busy?: boolean;
    danger?: boolean;
    wide?: boolean;
    children: Snippet;
    footer?: Snippet;
  } = $props();

  let box = $state<HTMLFormElement | null>(null);

  onMount(() => {
    const first = box?.querySelector<HTMLElement>("[autofocus], input, textarea, select, button.primary");
    first?.focus();
    if (first instanceof HTMLInputElement) first.select();
  });

  function onKey(event: KeyboardEvent) {
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      onclose();
    }
  }
</script>

<div class="modal-backdrop" role="presentation" onpointerdown={(event) => event.target === event.currentTarget && onclose()}>
  <div class="modal" class:wide role="dialog" aria-modal="true" aria-label={title} tabindex="-1" onkeydown={onKey}>
  <form
    bind:this={box}
    onsubmit={(event) => {
      event.preventDefault();
      if (!busy) onsubmit?.();
    }}
  >
    <h2>{title}</h2>
    <div class="modal-body">
      {@render children()}
    </div>
    <div class="modal-actions">
      {#if footer}{@render footer()}{/if}
      <span class="spacer"></span>
      <button type="button" onclick={onclose}>{onsubmit ? "Cancel" : "Close"}</button>
      {#if onsubmit}
        <button type="submit" class="primary" class:danger disabled={busy}>{submitLabel}</button>
      {/if}
    </div>
  </form>
  </div>
</div>
