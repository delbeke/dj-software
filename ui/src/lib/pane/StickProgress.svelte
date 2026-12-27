<script lang="ts">
  import Bar from "../Bar.svelte";
  import { outcome, progress, type StickRun } from "./sticks";

  let { run }: { run: StickRun } = $props();

  const now = $derived(progress(run));
  const end = $derived(outcome(run));
</script>

{#if run.running}
  <div class="stick-run">
    <Bar part={run.part} label={run.export ? "Export" : "Import"} />
    <p class="counts"><span>{now.count}</span><span>{now.left}</span></p>
    <p class="now">{now.now}</p>
  </div>
  <p class="note">Keep the USB in until this is done. You can close this window and go on working.</p>
{:else}
  <div class="stick-end">
    <p class="line">{end.line}</p>
    {#if run.error}<p class="error">{run.error}</p>{/if}
    {#if end.counts}<p>{end.counts}</p>{/if}
    {#if end.next}<p>{end.next}</p>{/if}
  </div>
  {#if run.notes.length}
    <div class="stick-notes">
      <p class="caption">Look at these</p>
      <ul>
        {#each run.notes as note}<li><span>{note.title}</span><span class="note">{note.reason}</span></li>{/each}
      </ul>
    </div>
  {/if}
{/if}
