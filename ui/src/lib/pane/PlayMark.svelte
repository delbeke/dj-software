<script lang="ts">
  // Marks a playlist that a deck plays from. It is a fact, not a button.
  let { decks = [] }: { decks?: number[] } = $props();

  const text = $derived(decks.length ? `Playing on deck ${decks.map((deck) => deck + 1).join(" and ")}` : "Playing");
</script>

<svg class="play-mark" viewBox="0 0 10 10" role="img" aria-label={text}><title>{text}</title><path d="M1.5 0.5 9 5 1.5 9.5z" /></svg>
