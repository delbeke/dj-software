<script lang="ts" module>
  export type TreeTarget =
    | { kind: "collection" }
    | { kind: "history" }
    | { kind: "session"; id: number }
    | { kind: "node"; node: NodeView }
    | { kind: "empty" };
</script>

<script lang="ts">
  import { tick } from "svelte";
  import PlayMark from "./PlayMark.svelte";
  import { beginDrag, drag, draggedJustNow, type DragHandlers } from "./drag.svelte";
  import {
    clock,
    sameSource,
    sessionLabel,
    visibleTree,
    type NodeView,
    type SessionView,
    type Source,
  } from "./model";

  let {
    nodes,
    pinned,
    knobOnPinned,
    playing,
    sessions,
    source,
    expanded,
    historyOpen,
    search = $bindable(""),
    renaming,
    fileTarget,
    handlers,
    onopen,
    ontoggle,
    ontogglehistory,
    oncontext,
    onrename,
    oncancelrename,
    onkeyaction,
  }: {
    nodes: NodeView[];
    /** The pinned playlists, in their order. */
    pinned: NodeView[];
    /** The controller's browse knob steps through the pinned list. */
    knobOnPinned: boolean;
    /** The decks that play from each playlist. */
    playing: Map<number, number[]>;
    sessions: SessionView[];
    source: Source;
    expanded: Set<number>;
    historyOpen: boolean;
    search?: string;
    renaming: number | null;
    fileTarget: number | "collection" | null;
    handlers: DragHandlers;
    onopen: (source: Source) => void;
    ontoggle: (id: number, open?: boolean) => void;
    ontogglehistory: (open?: boolean) => void;
    oncontext: (event: MouseEvent, target: TreeTarget) => void;
    onrename: (id: number, name: string) => void;
    oncancelrename: () => void;
    onkeyaction: (key: "delete" | "rename" | "focus-list", target: TreeTarget) => void;
  } = $props();

  type Line =
    | { key: string; kind: "collection" }
    | { key: string; kind: "history"; open: boolean }
    | { key: string; kind: "session"; session: SessionView }
    | {
        key: string;
        kind: "node";
        node: NodeView;
        depth: number;
        hasChildren: boolean;
        open: boolean;
        match: [number, number] | null;
      };

  const items = $derived(visibleTree(nodes, expanded, search));
  const searching = $derived(search.trim() !== "");

  const lines = $derived.by((): Line[] => {
    const out: Line[] = [];
    if (!searching) {
      out.push({ key: "collection", kind: "collection" });
      out.push({ key: "history", kind: "history", open: historyOpen });
      if (historyOpen) {
        for (const session of sessions) out.push({ key: `s${session.id}`, kind: "session", session });
      }
    }
    for (const item of items) out.push({ key: `n${item.node.id}`, kind: "node", ...item });
    return out;
  });

  function lineSource(line: Line): Source | null {
    if (line.kind === "collection") return { kind: "collection" };
    if (line.kind === "history") return { kind: "history", session: null };
    if (line.kind === "session") return { kind: "history", session: line.session.id };
    if (line.node.kind === "folder") return null;
    return { kind: "node", id: line.node.id };
  }

  function lineTarget(line: Line): TreeTarget {
    if (line.kind === "collection") return { kind: "collection" };
    if (line.kind === "history") return { kind: "history" };
    if (line.kind === "session") return { kind: "session", id: line.session.id };
    return { kind: "node", node: line.node };
  }

  function isCurrent(line: Line): boolean {
    const own = lineSource(line);
    return own != null && sameSource(own, source);
  }

  let cursor = $state<string | null>(null);
  let list = $state<HTMLDivElement | null>(null);

  const cursorIndex = $derived(
    Math.max(
      0,
      lines.findIndex((line) => (cursor != null ? line.key === cursor : isCurrent(line))),
    ),
  );

  function activate(line: Line) {
    cursor = line.key;
    const own = lineSource(line);
    if (own) onopen(own);
    else if (line.kind === "node") ontoggle(line.node.id);
  }

  async function moveCursor(step: number) {
    if (lines.length === 0) return;
    const index = Math.max(0, Math.min(lines.length - 1, cursorIndex + step));
    const line = lines[index];
    cursor = line.key;
    const own = lineSource(line);
    if (own) onopen(own);
    await tick();
    list?.querySelector<HTMLElement>(`[data-line="${line.key}"]`)?.scrollIntoView({ block: "nearest" });
  }

  function onKey(event: KeyboardEvent) {
    if (renaming != null) return;
    const line = lines[cursorIndex];
    if (event.key === "ArrowDown") moveCursor(1);
    else if (event.key === "ArrowUp") moveCursor(-1);
    else if (event.key === "ArrowRight" && line) {
      if (line.kind === "history") ontogglehistory(true);
      else if (line.kind === "node" && line.hasChildren) ontoggle(line.node.id, true);
      else onkeyaction("focus-list", lineTarget(line));
    } else if (event.key === "ArrowLeft" && line) {
      if (line.kind === "history") ontogglehistory(false);
      else if (line.kind === "node" && line.open) ontoggle(line.node.id, false);
      else if (line.kind === "node" && line.node.parentId != null) {
        cursor = `n${line.node.parentId}`;
      } else if (line.kind === "session") cursor = "history";
    } else if (event.key === "Enter" && line) {
      if (line.kind === "node" && line.node.kind === "folder") ontoggle(line.node.id);
      else onkeyaction("focus-list", lineTarget(line));
    } else if (event.key === "F2" && line) onkeyaction("rename", lineTarget(line));
    else if (event.key === "Delete" && line) onkeyaction("delete", lineTarget(line));
    else return;
    event.preventDefault();
    event.stopPropagation();
  }

  function onRenameKey(event: KeyboardEvent, id: number) {
    event.stopPropagation();
    if (event.key === "Enter") {
      event.preventDefault();
      onrename(id, (event.currentTarget as HTMLInputElement).value);
    } else if (event.key === "Escape") {
      event.preventDefault();
      oncancelrename();
    }
  }

  function dropMark(line: Line): string {
    const target = drag.target;
    if (drag.active && target?.kind === "node" && line.kind === "node" && target.id === line.node.id) {
      return target.place;
    }
    if (drag.active && target?.kind === "collection" && line.kind === "collection") return "into";
    if (line.kind === "node" && fileTarget === line.node.id) return "into";
    if (line.kind === "collection" && fileTarget === "collection") return "into";
    return "";
  }

  function pinnedMark(node: NodeView, index: number): string {
    const target = drag.target;
    if (drag.active && target?.kind === "node" && target.place === "into" && target.id === node.id) return "into";
    if (drag.active && target?.kind === "pin") {
      if (target.index === index) return "before";
      if (target.index === pinned.length && index === pinned.length - 1) return "after";
    }
    return fileTarget === node.id ? "into" : "";
  }

  function focusSelf(element: HTMLInputElement) {
    element.focus();
    element.select();
  }
</script>

<!-- What kind of node it is, or that a deck plays from it. -->
{#snippet icon(node: NodeView, open: boolean)}
  {#if playing.has(node.id)}
    <span class="icon"><PlayMark decks={playing.get(node.id)} /></span>
  {:else}
    <span class="icon" class:smart={node.kind === "smart"}>
      {node.kind === "folder" ? (open ? "▭" : "▬") : node.kind === "smart" ? "✦" : "≡"}
    </span>
  {/if}
{/snippet}

<div class="tree-pane">
  {#if pinned.length > 0}
    <div class="pinned" role="listbox" aria-label="Pinned playlists">
      <div class="pinned-head">
        <span>Pinned</span>
        {#if knobOnPinned}<span class="knob-note">Browse knob</span>{/if}
      </div>
      {#each pinned as node, index (node.id)}
        {@const current = source.kind === "node" && source.id === node.id}
        {@const mark = pinnedMark(node, index)}
        <!-- The browse knob and a click choose here; the tree below takes the keys. -->
        <!-- svelte-ignore a11y_click_events_have_key_events -->
        <div
          class="line"
          class:current
          class:knob={knobOnPinned && current}
          class:drop-into={mark === "into"}
          class:drop-before={mark === "before"}
          class:drop-after={mark === "after"}
          data-tree-node={node.id}
          data-pin-index={index}
          data-tree-kind={node.kind}
          data-pinned="true"
          role="option"
          aria-selected={current}
          tabindex="-1"
          onclick={() => {
            if (draggedJustNow()) return;
            onopen({ kind: "node", id: node.id });
          }}
          oncontextmenu={(event) => {
            event.preventDefault();
            oncontext(event, { kind: "node", node });
          }}
          onpointerdown={(event) => beginDrag(event, { kind: "pin", node }, handlers)}
        >
          {@render icon(node, false)}
          {#if node.colour}<span class="dot" style:background={node.colour}></span>{/if}
          <span class="name" title={node.notes || node.name}>{node.name}</span>
          {#if node.locked}<span class="lock" title="Locked">🔒︎</span>{/if}
          <span class="count" title="{node.tracks} tracks · {clock(node.seconds)} · {node.played} played">{node.tracks}</span>
        </div>
      {/each}
    </div>
  {/if}
  <input
    class="pane-search"
    type="search"
    placeholder="Find playlist"
    aria-label="Find a playlist"
    spellcheck="false"
    bind:value={search}
    onkeydown={(event) => {
      if (event.key === "ArrowDown") {
        event.preventDefault();
        list?.focus();
        void moveCursor(0);
      } else if (event.key === "Escape" && search) {
        event.preventDefault();
        event.stopPropagation();
        search = "";
      }
    }}
  />
  <div
    class="tree"
    bind:this={list}
    role="tree"
    aria-label="Playlists"
    tabindex="0"
    onkeydown={onKey}
    oncontextmenu={(event) => {
      if (event.target === event.currentTarget) {
        event.preventDefault();
        oncontext(event, { kind: "empty" });
      }
    }}
  >
    {#each lines as line, index (line.key)}
      {@const mark = dropMark(line)}
      <!-- The tree takes the keys: arrows, Enter, F2, Delete. -->
      <!-- svelte-ignore a11y_click_events_have_key_events -->
      <div
        class="line"
        class:current={isCurrent(line)}
        class:cursor={index === cursorIndex}
        class:drop-into={mark === "into"}
        class:drop-before={mark === "before"}
        class:drop-after={mark === "after"}
        data-line={line.key}
        data-tree-node={line.kind === "node" ? line.node.id : undefined}
        data-tree-kind={line.kind === "node" ? line.node.kind : line.kind}
        role="treeitem"
        aria-selected={isCurrent(line)}
        aria-expanded={line.kind === "history" ? line.open : line.kind === "node" && line.hasChildren ? line.open : undefined}
        tabindex="-1"
        style:padding-left="{8 + (line.kind === "node" ? line.depth * 14 : line.kind === "session" ? 14 : 0)}px"
        onclick={() => {
          if (draggedJustNow()) return;
          list?.focus();
          activate(line);
        }}
        ondblclick={() => {
          if (line.kind === "node" && line.node.kind !== "folder") onkeyaction("rename", lineTarget(line));
        }}
        oncontextmenu={(event) => {
          event.preventDefault();
          cursor = line.key;
          oncontext(event, lineTarget(line));
        }}
        onpointerdown={(event) => {
          if (line.kind === "node" && renaming !== line.node.id) {
            beginDrag(event, { kind: "node", node: line.node }, handlers);
          }
        }}
      >
        {#if (line.kind === "node" && line.hasChildren) || line.kind === "history"}
          <button
            type="button"
            class="twisty"
            aria-label={(line.kind === "history" ? line.open : line.kind === "node" && line.open) ? "Close" : "Open"}
            tabindex="-1"
            onclick={(event) => {
              event.stopPropagation();
              if (line.kind === "history") ontogglehistory();
              else if (line.kind === "node") ontoggle(line.node.id);
            }}
          >{(line.kind === "history" ? line.open : line.kind === "node" && line.open) ? "▾" : "▸"}</button>
        {:else}
          <span class="twisty"></span>
        {/if}
        {#if line.kind === "collection"}
          <span class="icon">♫</span><span class="name">Collection</span>
        {:else if line.kind === "history"}
          <span class="icon">◷</span><span class="name">History</span>
        {:else if line.kind === "session"}
          <span class="name">{sessionLabel(line.session)}</span>
          <span class="count">{line.session.plays}</span>
        {:else}
          {@const node = line.node}
          {@render icon(node, line.open)}
          {#if node.colour}<span class="dot" style:background={node.colour}></span>{/if}
          {#if renaming === node.id}
            <input
              class="rename"
              value={node.name}
              aria-label="Name"
              spellcheck="false"
              use:focusSelf
              onkeydown={(event) => onRenameKey(event, node.id)}
              onblur={(event) => onrename(node.id, event.currentTarget.value)}
              onclick={(event) => event.stopPropagation()}
              onpointerdown={(event) => event.stopPropagation()}
            />
          {:else}
            <span class="name" title={node.notes || node.name}>
              {#if line.match}
                {node.name.slice(0, line.match[0])}<mark>{node.name.slice(line.match[0], line.match[1])}</mark>{node.name.slice(line.match[1])}
              {:else}
                {node.name}
              {/if}
            </span>
          {/if}
          {#if node.locked}<span class="lock" title="Locked">🔒︎</span>{/if}
          {#if node.kind !== "folder"}
            <span class="count" title="{node.tracks} tracks · {clock(node.seconds)} · {node.played} played">
              {node.tracks}
            </span>
          {/if}
        {/if}
      </div>
    {/each}
    {#if searching && items.length === 0}
      <p class="status">No playlist matches.</p>
    {/if}
  </div>
</div>
