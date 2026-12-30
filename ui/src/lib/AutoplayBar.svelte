<script lang="ts">
  // The bar above the library while autoplay is on. The words are in
  // autoplay.ts, and the working example is design/autoplay-bar.html.
  import type { AutoplayAsk, AutoplayLive, DeckLive } from "./api";
  import { isPaused, nextBox, overText, placeText, progress } from "./autoplay";
  import { strokes } from "./glyphs";
  import Key from "./Key.svelte";
  import { clock } from "./status";

  let {
    auto,
    live,
    ask,
  }: {
    auto: AutoplayLive;
    /** The deck autoplay is on. */
    live: DeckLive;
    ask: (ask: AutoplayAsk) => void;
  } = $props();

  const PREVIOUS = "M2 2h3v14H2zM16 2v14L6 9z";
  const NEXT = "M13 2h3v14h-3zM2 2l10 7L2 16z";
  const PLAY = "M4 1l12 8-12 8z";
  const PAUSE = "M3 2h4v14H3zM11 2h4v14h-4z";

  const paused = $derived(isPaused(live));
  const next = $derived(nextBox(auto));
  const now = $derived(progress(auto, live));
</script>

{#snippet drawn(text: string, side: "xMinYMid" | "xMaxYMid")}
  {@const shape = strokes(text)}
  {#if shape}
    <svg class="num" viewBox="-0.6 -0.6 {(shape.width + 1.2).toFixed(2)} 7.2" preserveAspectRatio="{side} meet" role="img" aria-label={text}>
      <path d={shape.path} />
    </svg>
  {/if}
{/snippet}

<section class="autoplay" aria-label="Autoplay">
  {#if auto.over}
    <div class="auto over">
      <div class="tag"><b>Autoplay</b><span class="cut">{placeText(auto)}</span></div>
      <p class="cut" role="status">{overText(auto.over)}</p>
      <div class="keys"><Key text="Close" press={() => ask({ to: "close" })} /></div>
    </div>
  {:else}
    <div class="auto">
      <div class="tag"><b>{paused ? "Paused" : "Autoplay"}</b><span class="cut" title={placeText(auto)}>{placeText(auto)}</span></div>
      <div class="keys">
        <Key text="Previous" icon={PREVIOUS} press={() => ask({ to: "previous" })} />
        <div class="main">
          <Key text={paused ? "Play" : "Pause"} icon={paused ? PLAY : PAUSE} press={() => ask({ to: "play", on: paused })} />
        </div>
        <Key text="Next" icon={NEXT} off={!auto.next} press={() => ask({ to: "next" })} />
      </div>
      <div class="now">
        <div class="deckno" title="Plays on deck {auto.deck + 1}">
          <span class="caps">Deck</span>
          {@render drawn(String(auto.deck + 1), "xMinYMid")}
        </div>
        <div class="song cut" title={auto.artist ? `${auto.title} · ${auto.artist}` : auto.title}>{auto.title}<span>{auto.artist}</span></div>
        <div class="left" title="Time left">{@render drawn(clock(now.left), "xMaxYMid")}</div>
        <div class="gone"><i style:width="{(now.gone * 100).toFixed(2)}%"></i></div>
      </div>
      <div class="next" data-state={next.state} title={next.tip}>
        <div class="top caps"><span>{next.label}</span><span>{next.note}</span></div>
        <div class="cut">{next.text}</div>
      </div>
      <div class="keys">
        <Key text="Repeat" small="List" on={auto.repeat} title="Start again at the top after the last track" press={() => ask({ to: "repeat", on: !auto.repeat })} />
        <Key text="Stop" small="After this" on={auto.stopping} title="Let this track play out, and then stop" press={() => ask({ to: "stop", on: !auto.stopping })} />
      </div>
    </div>
  {/if}
</section>
