<script lang="ts">
  import { beginDrag, drag, draggedJustNow, type DragHandlers } from "./drag.svelte";
  import {
    clock,
    COLUMNS,
    dateLabel,
    rowKey,
    type Column,
    type ColumnId,
    type Row,
    type Sort,
    type Source,
  } from "./model";

  let {
    rows,
    columns,
    widths,
    sort,
    selected,
    cursor,
    onDecks,
    nextKey,
    source,
    canMove,
    status,
    handlers,
    onselect,
    onsort,
    onresize,
    onheadermenu,
    oncontext,
    onload,
    onrate,
    onkey,
  }: {
    rows: Row[];
    columns: ColumnId[];
    widths: Partial<Record<ColumnId, number>>;
    sort: Sort;
    selected: Set<string>;
    cursor: string | null;
    onDecks: (number | null)[];
    nextKey: string | null;
    source: Source;
    canMove: boolean;
    status: string;
    handlers: DragHandlers;
    onselect: (keys: Set<string>, cursor: string | null) => void;
    onsort: (column: ColumnId) => void;
    onresize: (column: ColumnId, width: number) => void;
    onheadermenu: (event: MouseEvent) => void;
    oncontext: (event: MouseEvent, row: Row | null) => void;
    onload: (row: Row) => void;
    onrate: (row: Row, rating: number) => void;
    onkey: (event: KeyboardEvent) => void;
  } = $props();

  const rowHeight = 30;
  let scroller = $state<HTMLDivElement | null>(null);
  let scrollTop = $state(0);
  let height = $state(240);
  let anchor: string | null = null;

  const shownColumns = $derived(
    columns
      .map((id) => COLUMNS.find((column) => column.id === id))
      .filter((column): column is Column => {
        if (!column) return false;
        if (column.only === "playlist") return source.kind === "node";
        if (column.only === "history") return source.kind === "history";
        return true;
      }),
  );
  const template = $derived(
    shownColumns.map((column) => `${widths[column.id] ?? column.width}px`).join(" "),
  );
  const totalWidth = $derived(
    shownColumns.reduce((sum, column) => sum + (widths[column.id] ?? column.width), 0) + 16,
  );

  const start = $derived(Math.max(0, Math.floor(scrollTop / rowHeight) - 8));
  const count = $derived(Math.ceil(height / rowHeight) + 16);
  const visible = $derived(rows.slice(start, start + count));
  const keys = $derived(rows.map(rowKey));
  const dropIndex = $derived(drag.active && drag.target?.kind === "list" ? drag.target.index : null);

  function select(row: Row, event: MouseEvent | KeyboardEvent | PointerEvent) {
    const key = rowKey(row);
    if (event.shiftKey && anchor != null) {
      const from = keys.indexOf(anchor);
      const to = keys.indexOf(key);
      if (from >= 0 && to >= 0) {
        const [low, high] = from < to ? [from, to] : [to, from];
        const range = new Set(keys.slice(low, high + 1));
        if (event.ctrlKey || event.metaKey) for (const kept of selected) range.add(kept);
        onselect(range, key);
        return;
      }
    }
    if (event.ctrlKey || event.metaKey) {
      const next = new Set(selected);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      anchor = key;
      onselect(next, key);
      return;
    }
    anchor = key;
    onselect(new Set([key]), key);
  }

  function onPointerDown(event: PointerEvent, row: Row) {
    if (event.button !== 0) return;
    const key = rowKey(row);
    let chosen = selected;
    if (!selected.has(key) && !event.shiftKey && !event.ctrlKey && !event.metaKey) {
      anchor = key;
      chosen = new Set([key]);
      onselect(chosen, key);
    }
    scroller?.focus({ preventScroll: true });
    const dragged = rows.filter((item) => chosen.has(rowKey(item)));
    beginDrag(event, { kind: "rows", source, rows: dragged.length ? dragged : [row], canMove }, handlers);
  }

  function scrollTo(index: number) {
    if (!scroller) return;
    const top = index * rowHeight;
    if (top < scroller.scrollTop) scroller.scrollTop = top;
    else if (top + rowHeight > scroller.scrollTop + scroller.clientHeight) {
      scroller.scrollTop = top + rowHeight - scroller.clientHeight;
    }
  }

  /**
   * Arrow keys move the cursor. They also work while the search box has focus.
   * The controller's browse knob moves it the same way, without shift.
   */
  export function step(delta: number, event: KeyboardEvent | { shiftKey: false }) {
    if (rows.length === 0) return;
    const at = cursor != null ? keys.indexOf(cursor) : -1;
    const index =
      delta === Infinity
        ? rows.length - 1
        : delta === -Infinity
          ? 0
          : Math.max(0, Math.min(rows.length - 1, (at < 0 ? -1 : at) + delta));
    const row = rows[index];
    if (event.shiftKey) {
      if (anchor == null) anchor = cursor ?? rowKey(row);
      select(row, event);
    } else {
      anchor = rowKey(row);
      onselect(new Set([rowKey(row)]), rowKey(row));
    }
    scrollTo(index);
  }

  export function focus() {
    scroller?.focus();
    if (cursor == null && rows.length > 0) onselect(new Set([rowKey(rows[0])]), rowKey(rows[0]));
  }

  export function reveal(key: string) {
    const index = keys.indexOf(key);
    if (index >= 0) scrollTo(index);
  }

  function onKey(event: KeyboardEvent) {
    const page = Math.max(1, Math.floor(height / rowHeight) - 1);
    if (event.key === "ArrowDown") step(1, event);
    else if (event.key === "ArrowUp") step(-1, event);
    else if (event.key === "PageDown") step(page, event);
    else if (event.key === "PageUp") step(-page, event);
    else if (event.key === "Home") step(-Infinity, event);
    else if (event.key === "End") step(Infinity, event);
    else if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "a") {
      onselect(new Set(keys), cursor);
    } else {
      onkey(event);
      return;
    }
    event.preventDefault();
  }

  // Scroll while a drag waits at the top or bottom edge.
  $effect(() => {
    if (!drag.active) return;
    const timer = setInterval(() => {
      if (!scroller) return;
      const box = scroller.getBoundingClientRect();
      if (drag.x < box.left || drag.x > box.right) return;
      if (drag.y < box.top + 24 && drag.y > box.top - 40) scroller.scrollTop -= 12;
      else if (drag.y > box.bottom - 24 && drag.y < box.bottom + 40) scroller.scrollTop += 12;
    }, 30);
    return () => clearInterval(timer);
  });

  function startResize(event: PointerEvent, column: Column) {
    event.preventDefault();
    event.stopPropagation();
    const startX = event.clientX;
    const startWidth = widths[column.id] ?? column.width;
    const move = (next: PointerEvent) => {
      onresize(column.id, Math.max(32, Math.round(startWidth + next.clientX - startX)));
    };
    const up = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  }

  function deckOf(row: Row): number | null {
    const index = onDecks.indexOf(row.id);
    return index >= 0 ? index + 1 : null;
  }
</script>

<div class="table">
  <div class="table-scroll" bind:this={scroller} bind:clientHeight={height} onscroll={() => (scrollTop = scroller?.scrollTop ?? 0)}
    tabindex="0"
    role="grid"
    aria-label="Tracks"
    aria-rowcount={rows.length}
    aria-multiselectable="true"
    data-drop="list"
    onkeydown={onKey}
    oncontextmenu={(event) => {
      if (!(event.target instanceof Element) || !event.target.closest("[data-row-index]")) {
        event.preventDefault();
        oncontext(event, null);
      }
    }}
  >
    <div
      class="table-head"
      role="row"
      tabindex="-1"
      style:grid-template-columns={template}
      style:width="{totalWidth}px"
      oncontextmenu={(event) => {
        event.preventDefault();
        event.stopPropagation();
        onheadermenu(event);
      }}
    >
      {#each shownColumns as column (column.id)}
        <button
          type="button"
          role="columnheader"
          class="head"
          class:numeric={column.numeric}
          class:sorted={sort?.column === column.id || (column.id === "order" && sort == null)}
          aria-sort={sort?.column === column.id ? (sort.descending ? "descending" : "ascending") : undefined}
          tabindex="-1"
          title={column.id === "order" ? "Your order" : `Sort by ${column.label.toLowerCase()}`}
          onclick={() => onsort(column.id)}
        >
          <span>{column.label}</span>
          {#if sort?.column === column.id}<span class="arrow">{sort.descending ? "▼" : "▲"}</span>{/if}
          <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions -->
          <span
            class="grip"
            role="separator"
            aria-orientation="vertical"
            onpointerdown={(event) => startResize(event, column)}
            onclick={(event) => event.stopPropagation()}
          ></span>
        </button>
      {/each}
    </div>
    {#if rows.length === 0}
      <p class="status">{status}</p>
    {:else}
      <div class="table-body" style:height="{rows.length * rowHeight + rowHeight}px" style:width="{totalWidth}px">
        {#each visible as row, offset (rowKey(row))}
          {@const index = start + offset}
          {@const key = rowKey(row)}
          {@const deck = deckOf(row)}
          <!-- The grid takes the keys: arrows, Shift, Ctrl+A, Delete. -->
          <!-- svelte-ignore a11y_click_events_have_key_events -->
          <div
            class="trow"
            class:selected={selected.has(key)}
            class:cursor={cursor === key}
            class:played={row.played}
            class:missing={row.missing}
            class:next={nextKey === key}
            class:coloured={!!row.colour}
            style:--track-colour={row.colour ?? undefined}
            class:drop-before={dropIndex === index}
            class:drop-after={dropIndex === rows.length && index === rows.length - 1}
            role="row"
            tabindex="-1"
            aria-selected={selected.has(key)}
            data-row-index={index}
            style:top="{index * rowHeight}px"
            style:grid-template-columns={template}
            onpointerdown={(event) => onPointerDown(event, row)}
            onclick={(event) => {
              if (draggedJustNow()) return;
              select(row, event);
            }}
            ondblclick={() => onload(row)}
            oncontextmenu={(event) => {
              event.preventDefault();
              if (!selected.has(key)) {
                anchor = key;
                onselect(new Set([key]), key);
              }
              oncontext(event, row);
            }}
          >
            {#each shownColumns as column (column.id)}
              {#if column.id === "order"}
                <span class="numeric dim">{(row.position ?? index) + 1}</span>
              {:else if column.id === "state"}
                <span class="state">
                  {#if nextKey === key}<span class="badge next" title="Next in the set">▶</span>{/if}
                  {#if deck}<span class="badge on-deck" title="On deck {deck}">{deck}</span>{/if}
                  {#if row.missing}
                    <span class="badge missing" title="The file is missing">!</span>
                  {:else if row.analysis === "running"}
                    <span class="badge busy" title="Analysing">◌</span>
                  {:else if row.analysis !== "done"}
                    <span class="badge waiting" title={row.analysis === "queued" ? "Waiting for analysis" : "Not analysed"}>·</span>
                  {/if}
                  {#if row.played}<span class="badge played" title="Played">✓</span>{/if}
                </span>
              {:else if column.id === "title"}
                <span class="title">{row.title || "Untitled"}</span>
              {:else if column.id === "artist"}
                <span>{row.artist}</span>
              {:else if column.id === "album"}
                <span>{row.album}</span>
              {:else if column.id === "genre"}
                <span>{row.genre}</span>
              {:else if column.id === "bpm"}
                <span class="numeric">{row.bpm != null ? row.bpm.toFixed(1) : ""}</span>
              {:else if column.id === "key"}
                <span class="key">{row.musicalKey ?? ""}</span>
              {:else if column.id === "time"}
                <span class="numeric">{clock(row.durationSeconds)}</span>
              {:else if column.id === "year"}
                <span class="numeric">{row.year ?? ""}</span>
              {:else if column.id === "label"}
                <span>{row.label}</span>
              {:else if column.id === "rating"}
                <span class="stars" role="group" aria-label="Rating {row.rating}">
                  {#each [1, 2, 3, 4, 5] as star}
                    <button
                      type="button"
                      tabindex="-1"
                      class:on={star <= row.rating}
                      aria-label="{star} stars"
                      onpointerdown={(event) => event.stopPropagation()}
                      onclick={(event) => {
                        event.stopPropagation();
                        onrate(row, row.rating === star ? 0 : star);
                      }}
                    >★</button>
                  {/each}
                </span>
              {:else if column.id === "colour"}
                <span>{#if row.colour}<span class="swatch" style:background={row.colour}></span>{/if}</span>
              {:else if column.id === "comment"}
                <span class="dim" title={row.comment}>{row.comment}</span>
              {:else if column.id === "plays"}
                <span class="numeric">{row.playCount || ""}</span>
              {:else if column.id === "lastPlayed"}
                <span class="dim">{dateLabel(row.lastPlayedMs)}</span>
              {:else if column.id === "added"}
                <span class="dim">{dateLabel(row.addedMs)}</span>
              {:else if column.id === "playedAt"}
                <span class="dim">{dateLabel(row.playedMs, true)}</span>
              {:else if column.id === "deck"}
                <span class="numeric">{row.deck != null ? row.deck + 1 : ""}</span>
              {/if}
            {/each}
          </div>
        {/each}
      </div>
    {/if}
  </div>
</div>
