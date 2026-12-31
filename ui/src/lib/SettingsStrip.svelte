<script lang="ts">
  import Key from "./Key.svelte";
  import { css, MARK } from "./marks";
  import StatusBox from "./StatusBox.svelte";
  import {
    beatFrames, beatsName, DIVISIONS, faderGap, GLIDE_BARS, LONGEST_LOOP, moment, nextRange, place, SHORTEST_LOOP, signed, typedBpm,
  } from "./strip";
  import type { Strip, StripDeck } from "./strip.svelte";
  import type { Snap } from "./api";

  let { strip }: { strip: Strip } = $props();

  const KINDS = { main: "Main cue", hot: "Hot cue", memory: "Memory cue" };
  const SNAPS: [keyof Snap, string][] = [
    ["cueSet", "Cue set"],
    ["cueJump", "Cue jump"],
    ["loops", "Loop"],
    ["playStart", "Play"],
    ["beatJump", "Beat jump"],
  ];

  let typing = $state(false);
  const subject = $derived(strip.subject);
  const index = $derived("deck" in subject ? subject.deck : 0);
  const deck = $derived("deck" in subject ? strip.deck(subject.deck) : null);
  const id = $derived(subject.kind === "mark" ? subject.mark : null);
  const mark = $derived(id && deck ? (deck.cues.find((cue) => cue.kind === id.kind && cue.slot === id.slot) ?? null) : null);
  const snap = $derived(strip.quantize);
  const step = $derived(snap ? DIVISIONS.findIndex((width) => Math.abs(width - snap.division) < 1e-9) : 0);
  /** Boxes at the right end of General. Keys make room for them in a narrow window. */
  const warnings = $derived(Number(strip.outOfLine[0]) + Number(strip.outOfLine[1]) + Number(strip.limiter != null) + Number(strip.sound != null));
  const ms = $derived(deck ? deck.rate / 1000 : 0);
  /** The grid of the open mark, or the one at the playhead. */
  const line = $derived(mark ? strip.gridAt(index, mark.frame) : (deck?.grid ?? null));
  const beat = $derived(line && deck ? beatFrames(line, deck.rate) : 0);

  const title = $derived.by(() => {
    if (subject.kind === "general") return "General";
    if (subject.kind === "quantize") return "Quantize";
    if (subject.kind === "grid") return "Beat grid";
    if (subject.kind === "tempo") return "Tempo";
    return mark?.endFrame != null ? "Hot loop" : KINDS[subject.mark.kind];
  });

  $effect(() => {
    subject;
    typing = false;
  });

  const divisionText = (width: number) => (width === 0 ? "Off" : width === 4 ? "Bar" : beatsName(width));

  function pointing(of: StripDeck) {
    const gap = of.fader == null ? 0 : faderGap(of.tempo, of.fader, strip.range);
    return { gap, percent: of.fader == null ? null : of.fader * strip.range * 100 };
  }

  function typed(input: HTMLInputElement, keep: boolean) {
    if (!typing) return;
    typing = false;
    const bpm = keep ? typedBpm(input.value) : null;
    if (bpm != null && bpm !== deck?.grid?.bpm) strip.setBpm(index, bpm);
  }

  function focused(input: HTMLInputElement) {
    input.focus();
    input.select();
  }
</script>

{#snippet fader(of: StripDeck, number: number, label: string, open: (() => void) | undefined)}
  {@const at = pointing(of)}
  {@const out = strip.outOfLine[number]}
  <StatusBox
    {label}
    value={at.percent == null ? "—" : `${out ? (at.gap > 0 ? "↓" : "↑") : ""}${Math.abs(at.gap).toFixed(2)}`}
    state={at.percent == null ? "none" : out ? "warn" : "idle"}
    note={at.percent == null ? "Move it" : signed(at.percent, 2)}
    title={at.percent == null
      ? "The controller tells where its fader is once it moves"
      : out
        ? `Move the fader ${at.gap > 0 ? "down" : "up"} by ${Math.abs(at.gap).toFixed(2)}`
        : "The fader on the controller is in line with the deck"}
    width={96}
    press={open}
  />
{/snippet}

{#snippet ending(undo: boolean)}
  <div class="set end">
    {#if undo}<Key text="Undo" off={!strip.canUndo} press={() => strip.undo()} />{/if}
    <Key text="Close" small="Esc" press={() => strip.close()} />
  </div>
{/snippet}

<section class="strip" aria-label="Settings">
  <div class="subject" class:coloured={!!deck?.colour} style:--track-colour={deck?.colour ?? undefined}>
    <div class="title">
      {#if id && id.kind !== "main"}<span class="flag" style:background={css(MARK[id.kind])}>{(id.slot ?? 0) + 1}</span>{/if}
      {title}
    </div>
    <div class="artist">
      {#if !deck}Both decks{:else if id && !mark}Cleared{:else}Deck {index + 1} · {deck.title}{/if}
    </div>
    {#if subject.kind === "general" && strip.fx}
      {@const fx = strip.fx}
      <div class="fx">
        <StatusBox
          label="Echo"
          value={beatsName(fx.beats)}
          note={fx.on ? "On" : "Off"}
          minor={{ label: fx.deck == null ? "" : "Deck", value: fx.deck == null ? "Master" : String(fx.deck + 1) }}
          played={fx.on ? fx.depth : null}
          title="Low Cut Echo: its length in beats, and the channel it is on. While it is on, the fill is the depth"
          width={88}
        />
      </div>
    {/if}
  </div>
  <div class="controls" data-boxes={subject.kind === "general" ? warnings : 0}>
    {#if subject.kind === "general"}
      <div class="set">
        <Key text="−" off={!snap || step <= 0} press={() => strip.setQuantize({ division: DIVISIONS[step - 1] })} />
        <StatusBox
          label="Quantize"
          value={snap ? divisionText(snap.division).toUpperCase() : "—"}
          note={snap?.division === 1 ? "Beat" : snap?.division === 2 ? "Beats" : ""}
          title="Choose what snaps"
          width={100}
          press={() => strip.open({ kind: "quantize" })}
        />
        <Key text="+" off={!snap || step >= DIVISIONS.length - 1} press={() => strip.setQuantize({ division: DIVISIONS[step + 1] })} />
      </div>
      <div class="set">
        <Key text="−" off={nextRange(strip.range, -1) == null} press={() => strip.setRange(nextRange(strip.range, -1))} />
        <StatusBox label="Range %" value={`±${Math.round(strip.range * 100)}`} width={76} />
        <Key text="+" off={nextRange(strip.range, 1) == null} press={() => strip.setRange(nextRange(strip.range, 1))} />
      </div>
      <div class="set keylock">
        {#each [0, 1] as number (number)}
          {@const on = strip.deck(number)?.keyLock ?? false}
          <Key text="Deck {number + 1}" small="Key lock" {on} off={!strip.deck(number)} press={() => strip.setKeyLock(number, !on)} />
        {/each}
      </div>
      <div class="set master">
        {#each [0, 1] as number (number)}
          <Key text="Deck {number + 1}" small="Master" on={strip.master === number} off={!strip.deck(number)} press={() => strip.setMaster(number)} />
        {/each}
      </div>
      <div class="set xfader">
        <Key
          text="X-fader"
          small={strip.crossfader === false ? "Off" : "On"}
          title="Off leaves both decks at the level of a centred crossfader"
          on={strip.crossfader ?? false}
          off={strip.crossfader == null}
          press={() => strip.setCrossfader(!strip.crossfader)}
        />
        <div class="lock">
          <Key
            text="Load lock"
            small={strip.loadLock === false ? "Off" : "On"}
            title="On keeps the track of a deck that plays"
            on={strip.loadLock ?? false}
            off={strip.loadLock == null}
            press={() => strip.setLoadLock(!strip.loadLock)}
          />
          <Key
            text="Auto gain"
            small={strip.autoGain === false ? "Off" : "On"}
            title="On makes every track as loud as the next. A deck that plays follows once it stops"
            on={strip.autoGain ?? false}
            off={strip.autoGain == null}
            press={() => strip.setAutoGain(!strip.autoGain)}
          />
        </div>
      </div>
      <div class="set end">
        {#if strip.sound}
          {@const late = strip.sound === "alarm"}
          <StatusBox
            label="Sound"
            value={String(late ? strip.late : strip.load)}
            state={strip.sound}
            note={late ? "Late" : "% load"}
            title={late
              ? "The computer was too busy and the sound had a gap. Close other programs. The number is how often since the start"
              : "The sound needs most of the time there is for it. Close other programs before it gets gaps"}
            width={96}
          />
        {/if}
        {#if strip.limiter}
          {@const db = strip.limitDb.toFixed(1)}
          {@const warn = strip.limiter === "warn"}
          <div class="limiter" class:leaving={strip.limiter === "leaving"}>
            <StatusBox
              label="Limiter"
              value={db === "0.0" ? db : `↓${db}`}
              state={warn ? "warn" : "good"}
              note={warn ? "dB" : "OK"}
              title={warn
                ? "The mix is too loud and is held back. Turn a TRIM knob or a channel fader down"
                : "The mix was too loud a moment ago"}
              width={96}
            />
          </div>
        {/if}
        {#each [0, 1] as number (number)}
          {@const of = strip.deck(number)}
          {#if of && strip.outOfLine[number]}
            {@render fader(of, number, `Fader ${number + 1}`, () => strip.open({ kind: "tempo", deck: number }))}
          {/if}
        {/each}
      </div>
    {:else if subject.kind === "quantize"}
      <div class="set">
        {#each DIVISIONS as width, place (width)}
          <Key text={divisionText(width)} on={step === place} off={!snap} press={() => strip.setQuantize({ division: width })} />
        {/each}
      </div>
      <div class="set">
        {#each SNAPS as [name, label] (name)}
          {@const on = !!snap?.[name]}
          <Key text={label} small={on ? "Snaps" : "Free"} {on} off={!snap?.division} press={() => strip.setQuantize({ [name]: !on })} />
        {/each}
      </div>
      <div class="set">
        <Key
          text={snap?.masterPhase ? "Master" : "Own"}
          small="Phase"
          title="While sync is on, snap to the master's beats"
          on={snap?.masterPhase ?? false}
          off={!snap?.division}
          press={() => strip.setQuantize({ masterPhase: !snap?.masterPhase })}
        />
      </div>
      {@render ending(false)}
    {:else if subject.kind === "grid" && deck}
      {@const grid = deck.grid}
      {@const first = deck.flexible ? deck.usual : grid}
      {@const off = !grid || deck.flexible}
      {@const from = strip.firstGrid}
      {@const shift = grid && from ? (grid.origin - from.origin) / ms : 0}
      <div class="set">
        <Key text="−1" small="beat" {off} press={() => strip.moveGrid(index, -beat)} />
        <Key text="−1" small="ms" {off} repeats press={(big, again) => strip.moveGrid(index, big ? -10 * ms : -ms, again)} />
        <StatusBox
          label="Beat 1"
          value={first ? moment(first.origin / deck.rate, 3) : "—"}
          state={first ? "idle" : "none"}
          note={Math.abs(shift) >= 0.5 ? `${signed(shift, 0)} ms` : ""}
          width={112}
        />
        <Key text="+1" small="ms" {off} repeats press={(big, again) => strip.moveGrid(index, big ? 10 * ms : ms, again)} />
        <Key text="+1" small="beat" {off} press={() => strip.moveGrid(index, beat)} />
        <Key
          text="Here"
          small="Beat 1"
          title="The playhead is beat 1 of a bar"
          {off}
          press={() => grid && strip.setGrid(index, { ...grid, origin: strip.here(index) })}
        />
      </div>
      <div class="set">
        <Key text="½" {off} press={() => grid && strip.setBpm(index, grid.bpm / 2)} />
        <Key text="−.01" {off} repeats press={(big, again) => grid && strip.setBpm(index, grid.bpm - (big ? 0.1 : 0.01), again)} />
        {#if typing}
          <input
            aria-label="BPM"
            inputmode="decimal"
            value={grid ? grid.bpm.toFixed(2) : ""}
            use:focused
            onblur={(event) => typed(event.currentTarget, true)}
            onkeydown={(event) => {
              event.stopPropagation();
              if (event.key === "Enter" || event.key === "Escape") typed(event.currentTarget, event.key === "Enter");
            }}
          />
        {:else}
          <StatusBox
            label="BPM"
            value={grid ? grid.bpm.toFixed(2) : "—"}
            state={grid ? "idle" : "none"}
            note={deck.flexible ? "Flexible" : grid ? "" : "No grid"}
            title={deck.flexible ? "The tempo of this track changes. This is the BPM at the playhead" : "Click to type"}
            width={96}
            press={deck.flexible ? undefined : () => (typing = true)}
          />
        {/if}
        <Key text="+.01" {off} repeats press={(big, again) => grid && strip.setBpm(index, grid.bpm + (big ? 0.1 : 0.01), again)} />
        <Key text="×2" {off} press={() => grid && strip.setBpm(index, grid.bpm * 2)} />
        {#if deck.flexible}
          <Key
            text="One"
            small="tempo"
            title={`Use ${deck.usual?.bpm.toFixed(2)} BPM for the whole track, so the grid can be edited. Undo brings the changes back`}
            off={!deck.usual}
            press={() => strip.oneTempo(index)}
          />
        {:else}
          <Key text="Tap" small={strip.taps.length ? `${Math.min(strip.taps.length, 4)} of 4` : "Beat"} press={() => strip.tap(index)} />
        {/if}
      </div>
      {@render ending(true)}
    {:else if subject.kind === "tempo" && deck}
      {@const at = pointing(deck)}
      <div class="set">
        <StatusBox label="Deck" value={signed((deck.tempo - 1) * 100, 2)} note={deck.gliding ? "Moving" : deck.sync ? "Sync" : "%"} width={96} />
        {@render fader(deck, index, "Fader", undefined)}
      </div>
      <div class="set">
        {#each GLIDE_BARS as bars, place (bars)}
          <Key text={bars ? String(bars) : "Now"} small={bars === 0 ? "" : bars === 1 ? "bar" : "bars"} on={strip.glide === place} press={() => (strip.glide = place)} />
        {/each}
      </div>
      <div class="set">
        {#if deck.gliding}
          <Key text="Stop" small="Hold here" press={() => strip.stopGlide(index)} />
        {:else}
          <Key
            text="To fader"
            small={at.percent == null ? "—" : signed(at.percent, 2)}
            off={!strip.outOfLine[index]}
            press={() => at.percent != null && strip.goTo(index, 1 + at.percent / 100)}
          />
        {/if}
        <Key text="To zero" small="0.00" off={Math.abs(deck.tempo - 1) < 0.00005} press={() => strip.goTo(index, 1)} />
      </div>
      {@render ending(false)}
    {:else if subject.kind === "mark" && deck}
      {@const slot = subject.mark}
      {#if !mark}
        <div class="set">
          <Key text="Set here" small="Playhead" press={() => strip.setMark(index, slot, { ...slot, frame: strip.here(index) })} />
        </div>
      {:else}
        {@const at = line ? place(line, deck.rate, mark.frame) : null}
        {@const on = !!at && Math.abs(at.off / ms) < 0.5}
        {@const beats = mark.endFrame != null && beat > 0 ? (mark.endFrame - mark.frame) / beat : null}
        <div class="set">
          <Key text="−1" small="beat" off={!at} press={() => strip.moveMark(index, slot, -beat)} />
          <Key text="−1" small="ms" repeats press={(big, again) => strip.moveMark(index, slot, big ? -10 * ms : -ms, again)} />
          <StatusBox
            label="Bar"
            value={at?.name ?? "—"}
            note={!at ? "No grid" : on ? "On beat" : `${signed(at.off / ms, 0)} ms`}
            minor={{ label: "", value: moment(mark.frame / deck.rate, 2) }}
            width={118}
          />
          <Key text="+1" small="ms" repeats press={(big, again) => strip.moveMark(index, slot, big ? 10 * ms : ms, again)} />
          <Key text="+1" small="beat" off={!at} press={() => strip.moveMark(index, slot, beat)} />
        </div>
        <div class="set">
          <Key text="Here" small="Playhead" press={() => strip.moveMark(index, slot, strip.here(index) - mark.frame)} />
          <Key text="Snap" small="To beat" off={!at || on} press={() => at && strip.moveMark(index, slot, -at.off)} />
        </div>
        {#if slot.kind === "hot"}
          <div class="set">
            <Key
              text="Loop"
              small={mark.endFrame != null ? "On" : "Off"}
              on={mark.endFrame != null}
              off={mark.endFrame == null && (!at || mark.frame + 4 * beat > deck.length)}
              press={() => strip.loopMark(index, slot, mark.endFrame != null ? null : 4)}
            />
            {#if mark.endFrame != null}
              <Key text="½" off={beats == null || beats / 2 < SHORTEST_LOOP * 0.999} press={() => beats && strip.loopMark(index, slot, beats / 2)} />
              <StatusBox label="Beats" value={beats == null ? "—" : beatsName(beats)} width={76} />
              <Key
                text="×2"
                off={beats == null || beats * 2 > LONGEST_LOOP * 1.001 || mark.frame + beats * 2 * beat > deck.length}
                press={() => beats && strip.loopMark(index, slot, beats * 2)}
              />
              <Key
                text="Auto"
                small={mark.auto ? "On" : "Off"}
                title="The loop starts when the playhead reaches it"
                on={mark.auto ?? false}
                press={() => strip.setMark(index, slot, { ...mark, auto: !mark.auto })}
              />
            {/if}
          </div>
        {/if}
        <div class="set"><Key text="Clear" press={() => strip.setMark(index, slot, null)} /></div>
      {/if}
      {@render ending(true)}
    {/if}
  </div>
</section>
