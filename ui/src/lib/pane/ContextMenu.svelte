<script lang="ts" module>
  export type MenuItem =
    | { separator: true }
    | {
        separator?: false;
        label: string;
        hint?: string;
        disabled?: boolean;
        danger?: boolean;
        checked?: boolean;
        swatch?: string | null;
        indent?: number;
        /** A playlist that plays. */
        plays?: boolean;
        action?: () => void;
        items?: MenuItem[];
      };
</script>

<script lang="ts">
  import { onMount, tick } from "svelte";
  import Self from "./ContextMenu.svelte";
  import PlayMark from "./PlayMark.svelte";

  let {
    items,
    x,
    y,
    onclose,
    onback = () => {},
    nested = false,
    keyboard = false,
    flipX = 0,
  }: {
    items: MenuItem[];
    x: number;
    y: number;
    onclose: () => void;
    onback?: () => void;
    nested?: boolean;
    keyboard?: boolean;
    /** For a submenu: the left edge of its item, so it can open to the left instead. */
    flipX?: number;
  } = $props();

  let menu = $state<HTMLDivElement | null>(null);
  let left = $state(0);
  let top = $state(0);
  let active = $state(-1);
  let openSub = $state<{ index: number; x: number; y: number; flipX: number; keyboard: boolean } | null>(null);

  async function place() {
    left = x;
    top = y;
    await tick();
    if (!menu) return;
    const box = menu.getBoundingClientRect();
    if (left + box.width > window.innerWidth - 4) {
      left = nested ? Math.max(4, flipX - box.width) : window.innerWidth - box.width - 4;
    }
    if (top + box.height > window.innerHeight - 4) top = Math.max(4, window.innerHeight - box.height - 4);
  }

  $effect(() => {
    void x;
    void y;
    void items;
    void place();
  });

  function enabled(index: number): boolean {
    const item = items[index];
    return !!item && !item.separator && !item.disabled;
  }

  function step(direction: number) {
    for (let n = 1; n <= items.length; n += 1) {
      const index = (active + direction * n + items.length * 2) % items.length;
      if (enabled(index)) {
        active = index;
        return;
      }
    }
  }

  function openAt(index: number, byKey = false) {
    const item = items[index];
    if (!item || item.separator || item.disabled || !item.items) {
      openSub = null;
      return;
    }
    // By data-index: separators are in `items` but are not buttons.
    const element = menu?.querySelector<HTMLElement>(`:scope > .item[data-index="${index}"]`);
    const box = element?.getBoundingClientRect();
    if (!box) return;
    openSub = { index, x: box.right - 2, y: box.top - 4, flipX: box.left + 2, keyboard: byKey };
  }

  function choose(index: number) {
    const item = items[index];
    if (!item || item.separator || item.disabled) return;
    if (item.items) {
      openAt(index);
      return;
    }
    onclose();
    item.action?.();
  }

  function onKey(event: KeyboardEvent) {
    if (openSub) return;
    if (event.key === "ArrowDown") step(1);
    else if (event.key === "ArrowUp") step(-1);
    else if (event.key === "ArrowRight" && active >= 0) openAt(active, true);
    else if (nested && (event.key === "ArrowLeft" || event.key === "Escape")) onback();
    else if (event.key === "Escape") onclose();
    else if (event.key === "Enter" && active >= 0) choose(active);
    else return;
    event.preventDefault();
    event.stopPropagation();
  }

  onMount(() => {
    if (keyboard) step(1);
    if (nested) {
      window.addEventListener("keydown", onKey, true);
      return () => window.removeEventListener("keydown", onKey, true);
    }
    const away = (event: PointerEvent) => {
      if (!(event.target instanceof Element) || !event.target.closest(".context-menu")) onclose();
    };
    const blur = () => onclose();
    window.addEventListener("pointerdown", away, true);
    window.addEventListener("keydown", onKey, true);
    window.addEventListener("blur", blur);
    window.addEventListener("resize", blur);
    return () => {
      window.removeEventListener("pointerdown", away, true);
      window.removeEventListener("keydown", onKey, true);
      window.removeEventListener("blur", blur);
      window.removeEventListener("resize", blur);
    };
  });
</script>

<div
  class="context-menu"
  bind:this={menu}
  role="menu"
  tabindex="-1"
  style:left="{left}px"
  style:top="{top}px"
  oncontextmenu={(event) => event.preventDefault()}
>
  {#each items as item, index}
    {#if item.separator}
      <div class="separator" role="separator"></div>
    {:else}
      <button
        type="button"
        class="item"
        class:danger={item.danger}
        class:active={index === active || openSub?.index === index}
        role="menuitem"
        data-index={index}
        disabled={item.disabled}
        style:padding-left={item.indent ? `${12 + item.indent * 14}px` : undefined}
        onpointerenter={() => {
          active = index;
          openAt(index);
        }}
        onclick={() => choose(index)}
      >
        <span class="mark">
          {#if item.swatch !== undefined}
            <span class="swatch" style:background={item.swatch ?? "transparent"} class:none={item.swatch == null}></span>
          {:else if item.plays}<PlayMark />{:else if item.checked}✓{/if}
        </span>
        <span class="label" title={item.label.length > 40 ? item.label : undefined}>{item.label}</span>
        {#if item.items}
          <span class="hint">›</span>
        {:else if item.hint}
          <span class="hint">{item.hint}</span>
        {/if}
      </button>
    {/if}
  {/each}
</div>

{#if openSub}
  {@const parent = items[openSub.index]}
  {#if parent && !parent.separator && parent.items}
    <Self
      items={parent.items}
      x={openSub.x}
      y={openSub.y}
      flipX={openSub.flipX}
      nested
      keyboard={openSub.keyboard}
      onback={() => (openSub = null)}
      onclose={() => {
        openSub = null;
        onclose();
      }}
    />
  {/if}
{/if}
