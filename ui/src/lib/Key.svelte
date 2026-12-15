<script lang="ts">
  import { onDestroy } from "svelte";

  let {
    text,
    small = "",
    on = undefined,
    off = false,
    title = undefined,
    repeats = false,
    press,
  }: {
    text: string;
    small?: string;
    /** A key that stays pressed. Leave it out for one that does a thing once. */
    on?: boolean;
    off?: boolean;
    title?: string;
    /** Held down, it goes on. */
    repeats?: boolean;
    /** `big` is Shift. `again` is a repeat of the same press. */
    press: (big: boolean, again: boolean) => void;
  } = $props();

  const HOLD_MS = 350;
  const REPEAT_MS = 45;
  let timer = 0;

  function stop() {
    clearTimeout(timer);
  }

  // On the way down, so a key answers like one on the controller. The library
  // keeps the keyboard.
  function down(event: PointerEvent) {
    if (event.button !== 0) return;
    event.preventDefault();
    const big = event.shiftKey;
    press(big, false);
    stop();
    if (!repeats) return;
    const again = () => {
      if (off) return;
      press(big, true);
      timer = window.setTimeout(again, REPEAT_MS);
    };
    timer = window.setTimeout(again, HOLD_MS);
  }

  onDestroy(stop);
</script>

<svelte:window onpointerup={stop} onpointercancel={stop} onblur={stop} />

<button
  type="button"
  class="key"
  class:word={/^[A-Za-z]/.test(text)}
  aria-pressed={on}
  disabled={off}
  {title}
  onpointerdown={down}
  onclick={(event) => event.detail === 0 && press(event.shiftKey, false)}
>
  <span>{text}</span>
  {#if small}<small>{small}</small>{/if}
</button>
