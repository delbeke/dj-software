<script lang="ts">
  import { summary, type StickRun } from "./sticks";

  let { run }: { run: StickRun } = $props();
</script>

{#if run.running}
  <p>Track {Math.min(run.done + 1, run.total)} of {run.total}</p>
  <p class="dim">{run.title || (run.export ? "Writing the USB…" : "Reading the USB…")}</p>
  <p class="dim">Keep the USB in until this is done. You can close this and go on working.</p>
{:else}
  <p>{summary(run)}</p>
  {#if run.error}<p class="error">{run.error}</p>{/if}
  {#if run.notes.length}
    <p>Look at these:</p>
    <ul class="files">
      {#each run.notes as note}<li title={`${note.title}: ${note.reason}`}>{note.title}: {note.reason}</li>{/each}
    </ul>
  {/if}
{/if}
