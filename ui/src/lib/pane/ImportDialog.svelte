<script lang="ts">
  import { onMount } from "svelte";
  import { importFiles, planImport, type ImportPlan, type ImportResult } from "./client";
  import Modal from "./Modal.svelte";
  import { folderHolds } from "./model";
  import { inWindow, pickAudioFiles, pickFolder } from "./native";

  let {
    paths: given,
    playlist,
    at = null,
    onclose,
    ondone,
  }: {
    /** Files already chosen, by a drop from the file manager. */
    paths: string[] | null;
    /** Where the new tracks go, besides the collection. */
    playlist: { id: number; name: string } | null;
    at?: number | null;
    onclose: () => void;
    ondone: (result: ImportResult) => void;
  } = $props();

  let paths = $state<string[]>([]);
  let pasted = $state("");
  let plan = $state<ImportPlan | null>(null);
  let folders = $state<string[]>([]);
  let busy = $state(false);
  let error = $state("");
  let result = $state<ImportResult | null>(null);

  const native = inWindow();

  onMount(() => {
    if (given && given.length) void choose(given);
    else if (native) void browse();
  });

  async function browse() {
    const chosen = await pickAudioFiles();
    if (chosen == null) return;
    if (chosen.length === 0) {
      if (!plan) onclose();
      return;
    }
    await choose(chosen);
  }

  async function choose(list: string[]) {
    error = "";
    busy = true;
    try {
      paths = list;
      plan = await planImport(list);
      folders = plan.groups.map((group) => group.folder);
    } catch (failure) {
      error = failure instanceof Error ? failure.message : "The host did not answer.";
    } finally {
      busy = false;
    }
  }

  function folderProblem(index: number): string {
    if (!plan) return "";
    const folder = folders[index]?.trim() ?? "";
    if (!folder) return "Choose a folder.";
    const outside = plan.groups[index].files.filter((file) => !folderHolds(folder, file));
    if (outside.length) return `${outside.length} of these files are not inside this folder.`;
    return "";
  }

  const ready = $derived(
    !!plan && plan.known.length + plan.groups.reduce((sum, group) => sum + group.files.length, 0) > 0 &&
      plan.groups.every((_, index) => folderProblem(index) === ""),
  );

  async function run() {
    if (!plan) {
      const list = pasted
        .split(/\r?\n/)
        .map((line) => line.trim().replace(/^"|"$/g, ""))
        .filter(Boolean);
      if (list.length) await choose(list);
      return;
    }
    if (!ready) return;
    busy = true;
    error = "";
    try {
      const files = [...plan.known, ...plan.groups.flatMap((group) => group.files)];
      result = await importFiles(files, folders.map((folder) => folder.trim()), playlist?.id ?? null, at);
      ondone(result);
      if (result.failed.length === 0) onclose();
    } catch (failure) {
      error = failure instanceof Error ? failure.message : "The files were not added.";
    } finally {
      busy = false;
    }
  }

  const count = $derived(plan ? plan.known.length + plan.groups.reduce((sum, group) => sum + group.files.length, 0) : 0);
  const submitLabel = $derived(
    result ? "Done" : !plan ? "Continue" : `Add ${count} ${count === 1 ? "file" : "files"}`,
  );

  function name(path: string): string {
    return path.split(/[\\/]/).pop() ?? path;
  }
</script>

<Modal
  title={playlist ? `Add tracks to ${playlist.name}` : "Add tracks"}
  {onclose}
  onsubmit={result ? onclose : run}
  {submitLabel}
  busy={busy || (!!plan && !ready && !result)}
  wide
>
  {#if result}
    <p>{result.trackIds.length} added{playlist ? ` to ${playlist.name}` : ""}. Analysis runs in the background.</p>
    {#if result.failed.length}
      <p class="error">These were not added:</p>
      <ul class="files">
        {#each result.failed as failed}<li title={failed.path}>{name(failed.path)}: {failed.reason}</li>{/each}
      </ul>
    {/if}
  {:else if !plan}
    {#if native}
      <p>Choose audio files in the window that opened.</p>
    {:else}
      <label class="wide">
        <span>Paste file paths, one per line</span>
        <textarea rows="6" bind:value={pasted} spellcheck="false"></textarea>
      </label>
    {/if}
  {:else}
    {#if plan.known.length}
      <p>{plan.known.length} {plan.known.length === 1 ? "file is" : "files are"} inside your library folders.</p>
    {/if}
    {#each plan.groups as group, index}
      <div class="warning">
        <p>
          <strong>{group.files.length} {group.files.length === 1 ? "file is" : "files are"} outside your library folders.</strong>
          This folder becomes a new library folder. Tracks are stored relative to it, so a later move only needs the folder
          updated. Pick a folder higher up to cover more of your music.
        </p>
        <div class="folder-row">
          <input bind:value={folders[index]} spellcheck="false" aria-label="New library folder" />
          {#if native}
            <button type="button" onclick={async () => {
              const picked = await pickFolder(folders[index]);
              if (picked) folders[index] = picked;
            }}>Browse…</button>
          {/if}
        </div>
        {#if folderProblem(index)}<p class="error">{folderProblem(index)}</p>{/if}
        <ul class="files">
          {#each group.files.slice(0, 6) as file}<li title={file}>{name(file)}</li>{/each}
          {#if group.files.length > 6}<li class="dim">and {group.files.length - 6} more</li>{/if}
        </ul>
      </div>
    {/each}
    {#if plan.refused.length}
      <p class="error">{plan.refused.length} skipped:</p>
      <ul class="files">
        {#each plan.refused as refused}<li title={refused.path}>{name(refused.path)}: {refused.reason}</li>{/each}
      </ul>
    {/if}
  {/if}
  {#if error}<p class="error">{error}</p>{/if}
  {#snippet footer()}
    {#if native && !result}
      <button type="button" onclick={browse}>Choose files…</button>
    {/if}
  {/snippet}
</Modal>
