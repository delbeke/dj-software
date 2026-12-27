<script lang="ts">
  // How much of a job is done. docs/style.md, "The bar".
  let { part, label }: { part: number; label: string } = $props();

  const percent = $derived(Math.round(Math.min(1, Math.max(0, part || 0)) * 1000) / 10);
</script>

<div class="bar" role="progressbar" aria-label={label} aria-valuemin="0" aria-valuemax="100" aria-valuenow={Math.floor(percent)}>
  <div style:width="{percent}%"></div>
</div>
