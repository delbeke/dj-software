// The state of the settings strip: the one subject it holds, the last values
// it sent, and what Undo puts back. The host decides. A value sent here is
// shown until the deck answers, so a held key steps from where it got to.

import type { Control, CueMark, DeckLive, Effect, DeskState, LoadedTrack, Snap } from "./api";
import {
  GLIDE_BARS, LIMIT_DB, limiterBox, LOAD_HIGH, MAX_BPM, MIN_BPM, moved, outOfLine, sameMark, settled, soundBox, tappedBpm, type Grid, type LimiterBox, type MarkId, type SoundBox,
} from "./strip.ts";
import { beatAt, frameOf, lineAt, stretchOf, type Stretch } from "./tempos.ts";

export type Subject =
  | { kind: "general" }
  | { kind: "quantize" }
  | { kind: "grid"; deck: number }
  | { kind: "tempo"; deck: number }
  | { kind: "mark"; deck: number; mark: MarkId };

/** One deck as the strip sees it. Only while the deck holds the track on the screen. */
export type StripDeck = {
  track: number;
  title: string;
  colour: string | null;
  rate: number;
  length: number;
  position: number;
  playing: boolean;
  tempo: number;
  sync: boolean;
  gliding: boolean;
  keyLock: boolean;
  /** Where the hardware fader points, -1 to 1. Null until it has moved. */
  fader: number | null;
  /** The grid at the playhead. */
  grid: Grid | null;
  /** The parts that keep one tempo, on a track where it changes. The strip
   * does not edit those. Otherwise empty. */
  tempos: Stretch[];
  /** The one tempo that stands for them all, with the first beat. */
  usual: Grid | null;
  flexible: boolean;
  cues: CueMark[];
};

type Stamp = DeckLive & { at: number };
type Sent =
  | { kind: "grid"; deck: number; track: number; value: Grid | null; at: number }
  | { kind: "mark"; deck: number; track: number; mark: MarkId; value: CueMark | null; at: number };
type Before =
  | { kind: "tempos"; deck: number; track: number }
  | { kind: "grid"; deck: number; track: number; value: Grid | null }
  | { kind: "mark"; deck: number; track: number; mark: MarkId; value: CueMark | null };

/** A value the deck refused or rounded stops being shown after this long. */
const ANSWER_MS = 400;
/** A fader on its way is a moment behind the deck. Longer than this is out of line. */
const LAG_MS = 150;
const TAP_PAUSE_MS = 2_000;
const REST: Subject = { kind: "general" };

export class Strip {
  subject = $state<Subject>(REST);
  /** Place in GLIDE_BARS. */
  glide = $state(2);
  taps = $state.raw<number[]>([]);
  outOfLine = $state<[boolean, boolean]>([false, false]);
  limiter = $state<LimiterBox>(null);
  private limitedAt = -Infinity;
  sound = $state<SoundBox>(null);
  /** The host's count at the last message, null before the first. */
  private lateSeen: number | null = null;
  private lateAt = -Infinity;
  private highAt = -Infinity;
  private undoable = $state.raw<Before[]>([]);
  private sent = $state.raw<Sent[]>([]);
  /** Quantize as last asked for. A second press builds on it, not on the deck's older answer. */
  private asked = $state.raw<{ snap: Snap; at: number } | null>(null);
  private openedFor: number | null = null;
  private outSince: (number | null)[] = [null, null];

  private readonly tracks: () => (LoadedTrack | null)[];
  private readonly live: () => Stamp[];
  private readonly state: () => DeskState;
  private readonly send: (message: Control) => void;

  constructor(
    tracks: () => (LoadedTrack | null)[],
    live: () => Stamp[],
    state: () => DeskState,
    send: (message: Control) => void,
  ) {
    this.tracks = tracks;
    this.live = live;
    this.state = state;
    this.send = send;
  }

  deck(index: number): StripDeck | null {
    const view = this.tracks()[index]?.view;
    const live = this.live()[index];
    if (!view || !live || live.trackId !== view.id) return null;
    const usual = view.bpm != null ? { bpm: view.bpm, origin: view.originFrame ?? 0 } : null;
    let grid = live.grid ?? usual;
    let flexible = live.flexible ?? view.grid === "flexible";
    let cues = live.cues ?? view.cues;
    for (const sent of this.sent) {
      if (sent.deck !== index || sent.track !== view.id) continue;
      if (sent.kind === "grid") {
        grid = sent.value;
        flexible = false;
      } else {
        cues = cues.filter((cue) => !sameMark(cue, sent.mark));
        if (sent.value) cues = [...cues, sent.value];
      }
    }
    return {
      track: view.id,
      title: view.title || "Untitled",
      colour: view.colour,
      rate: live.sampleRate || view.sampleRate || 0,
      length: live.duration || view.durationFrames || 0,
      position: live.position,
      playing: live.playing,
      tempo: live.tempo ?? 1,
      sync: (this.state().sync ?? "off") !== "off",
      gliding: live.gliding ?? false,
      keyLock: live.keyLock ?? false,
      fader: live.fader ?? null,
      grid,
      tempos: flexible ? view.tempos : [],
      usual,
      flexible,
      cues,
    };
  }

  get range(): number {
    return this.state().tempoRange ?? 0.08;
  }

  get fx(): Effect | null {
    return this.state().fx ?? null;
  }

  /** Null until the host has said. */
  get crossfader(): boolean | null {
    return this.state().crossfader ?? null;
  }

  /** Null until the host has said. */
  get loadLock(): boolean | null {
    return this.state().loadLock ?? null;
  }

  /** Null until the host has said. */
  get autoGain(): boolean | null {
    return this.state().autoGain ?? null;
  }

  /** How many dB the limiter takes off. */
  get limitDb(): number {
    return this.state().limitDb ?? 0;
  }

  /** Buffers that came too late since the host started. */
  get late(): number {
    return this.state().late ?? 0;
  }

  /** The share of its time the sound needs, in percent. */
  get load(): number {
    return Math.round((this.state().load ?? 0) * 100);
  }

  get quantize(): Snap | null {
    return this.asked?.snap ?? this.state().quantize ?? null;
  }

  get master(): number | null {
    return this.state().master ?? null;
  }

  get canUndo(): boolean {
    return this.undoable.length > 0;
  }

  /** The grid before the first edit, to say how far it moved. */
  get firstGrid(): Grid | null {
    const first = this.undoable.find((before) => before.kind === "grid");
    return first?.kind === "grid" ? first.value : null;
  }

  mark(deck: number, id: MarkId): CueMark | null {
    return this.deck(deck)?.cues.find((cue) => sameMark(cue, id)) ?? null;
  }

  open(subject: Subject) {
    const deck = "deck" in subject ? this.deck(subject.deck) : null;
    if ("deck" in subject && !deck) return;
    this.subject = subject;
    this.undoable = [];
    this.taps = [];
    this.openedFor = deck?.track ?? null;
  }

  close() {
    this.open(REST);
  }

  /** After each message from the host. */
  settle(now: number) {
    if (this.sent.length > 0) {
      const waiting = this.sent.filter((sent) => now - sent.at < ANSWER_MS && !this.answered(sent));
      if (waiting.length !== this.sent.length) this.sent = waiting;
    }
    if (this.asked) {
      const answer = this.state().quantize;
      const { snap, at } = this.asked;
      const same = answer && (Object.keys(snap) as (keyof Snap)[]).every((name) => snap[name] === answer[name]);
      if (same || now - at >= ANSWER_MS) this.asked = null;
    }
    if (this.limitDb >= LIMIT_DB) this.limitedAt = now;
    this.limiter = limiterBox(now - this.limitedAt);
    // What the host counted before this page looked is not news.
    if (this.lateSeen != null && this.late > this.lateSeen) this.lateAt = now;
    this.lateSeen = this.late;
    if ((this.state().load ?? 0) >= LOAD_HIGH) this.highAt = now;
    this.sound = soundBox(now - this.lateAt, now - this.highAt);
    const subject = this.subject;
    if ("deck" in subject && this.deck(subject.deck)?.track !== this.openedFor) this.close();
    for (const index of [0, 1]) {
      const deck = this.deck(index);
      const out = deck?.fader != null && outOfLine(deck.tempo, deck.fader, this.range);
      this.outSince[index] = out ? (this.outSince[index] ?? now) : null;
      const since = this.outSince[index];
      const shown = since != null && now - since >= LAG_MS;
      if (this.outOfLine[index] !== shown) this.outOfLine[index] = shown;
    }
  }

  private answered(sent: Sent): boolean {
    const live = this.live()[sent.deck];
    const near = (a: number | null | undefined, b: number | null | undefined) =>
      a == null || b == null ? (a ?? null) === (b ?? null) : Math.abs(a - b) < 1e-6;
    if (sent.kind === "grid") {
      return near(live.grid?.bpm, sent.value?.bpm) && near(live.grid?.origin, sent.value?.origin);
    }
    const cue = live.cues?.find((item) => sameMark(item, sent.mark));
    return (
      near(cue?.frame, sent.value?.frame) &&
      near(cue?.endFrame, sent.value?.endFrame) &&
      (cue?.auto ?? false) === (sent.value?.auto ?? false)
    );
  }

  // ---- stored edits. `again` is a held key, which Undo takes back in one go.

  setGrid(index: number, value: Grid | null, again = false) {
    const deck = this.deck(index);
    if (!deck || deck.flexible) return;
    if (!again) this.undoable = [...this.undoable, { kind: "grid", deck: index, track: deck.track, value: deck.grid }];
    this.putGrid(index, deck.track, value && settled(value, deck.rate));
  }

  setMark(index: number, mark: MarkId, value: CueMark | null, again = false) {
    const deck = this.deck(index);
    if (!deck) return;
    if (!again) {
      const before = this.mark(index, mark);
      this.undoable = [...this.undoable, { kind: "mark", deck: index, track: deck.track, mark, value: before }];
    }
    this.putMark(index, deck.track, mark, value);
  }

  undo() {
    const last = this.undoable.at(-1);
    if (!last) return;
    this.undoable = this.undoable.slice(0, -1);
    if (last.kind === "tempos") {
      this.sent = this.sent.filter((sent) => sent.kind !== "grid" || sent.deck !== last.deck);
      this.send({ do: "followTempos", deck: last.deck, trackId: last.track });
    } else if (last.kind === "grid") this.putGrid(last.deck, last.track, last.value);
    else this.putMark(last.deck, last.track, last.mark, last.value);
  }

  private putGrid(deck: number, track: number, value: Grid | null) {
    this.sent = [
      ...this.sent.filter((sent) => sent.kind !== "grid" || sent.deck !== deck),
      { kind: "grid", deck, track, value, at: performance.now() },
    ];
    this.send({ do: "grid", deck, trackId: track, grid: value });
  }

  private putMark(deck: number, track: number, mark: MarkId, value: CueMark | null) {
    this.sent = [
      ...this.sent.filter((sent) => sent.kind !== "mark" || sent.deck !== deck || !sameMark(sent.mark, mark)),
      { kind: "mark", deck, track, mark, value, at: performance.now() },
    ];
    const slot = mark.kind === "main" ? { kind: "main" as const } : { kind: mark.kind, slot: mark.slot ?? 0 };
    if (!value) this.send({ do: "clearMark", deck, trackId: track, mark: slot });
    else {
      this.send({
        do: "mark",
        deck,
        trackId: track,
        mark: slot,
        frame: value.frame,
        endFrame: value.endFrame ?? null,
        auto: value.auto ?? false,
      });
    }
  }

  // ---- the beat grid

  moveGrid(index: number, frames: number, again = false) {
    const grid = this.deck(index)?.grid;
    if (grid) this.setGrid(index, { ...grid, origin: grid.origin + frames }, again);
  }

  /** One tempo for a track that has more, for when they are wrong. From then
   * on it is a grid like any other, and Undo brings them back. */
  oneTempo(index: number) {
    const deck = this.deck(index);
    if (!deck?.flexible || !deck.usual) return;
    this.undoable = [...this.undoable, { kind: "tempos", deck: index, track: deck.track }];
    this.putGrid(index, deck.track, settled(deck.usual, deck.rate));
  }

  /** The grid at `frame`, which can have another tempo than the playhead. */
  gridAt(index: number, frame: number): Grid | null {
    const deck = this.deck(index);
    return deck?.tempos.length ? lineAt(deck.tempos, deck.rate, frame) : (deck?.grid ?? null);
  }

  /** The frame `beats` after `frame`. Null without a grid. */
  beatsFrom(index: number, frame: number, beats: number): number | null {
    const deck = this.deck(index);
    if (!deck?.grid) return null;
    const tempos = deck.tempos.length ? deck.tempos : [stretchOf(deck.grid, deck.rate)];
    return frameOf(tempos, beatAt(tempos, frame) + beats);
  }

  /** Without a grid, the playhead becomes beat 1. */
  setBpm(index: number, bpm: number, again = false) {
    const deck = this.deck(index);
    if (!deck || !(bpm >= MIN_BPM && bpm <= MAX_BPM)) return;
    this.setGrid(index, { bpm, origin: deck.grid?.origin ?? this.here(index) }, again);
  }

  tap(index: number) {
    const now = performance.now();
    const last = this.taps.at(-1);
    this.taps = last != null && now - last > TAP_PAUSE_MS ? [now] : [...this.taps, now];
    const tempo = this.deck(index)?.tempo || 1;
    if (this.taps.length >= 4) this.setBpm(index, tappedBpm(this.taps, tempo), this.taps.length > 4);
  }

  /** The playhead now, a moment past the last message while the deck plays. */
  here(index: number): number {
    const live = this.live()[index];
    const since = Math.min(0.1, Math.max(0, (performance.now() - live.at) / 1000));
    return Math.min(Math.max(0, live.position + live.speed * since), live.duration || Infinity);
  }

  // ---- marks

  moveMark(index: number, id: MarkId, frames: number, again = false) {
    const mark = this.mark(index, id);
    const deck = this.deck(index);
    if (mark && deck) this.setMark(index, id, moved(mark, frames, deck.length), again);
  }

  /** A loop of `beats` from the mark, or without beats a plain cue. */
  loopMark(index: number, id: MarkId, beats: number | null) {
    const mark = this.mark(index, id);
    const deck = this.deck(index);
    if (!mark || !deck) return;
    if (beats == null) {
      this.setMark(index, id, { kind: mark.kind, slot: mark.slot, frame: mark.frame });
    } else {
      const endFrame = this.beatsFrom(index, mark.frame, beats);
      if (endFrame != null && endFrame <= deck.length) this.setMark(index, id, { ...mark, endFrame });
    }
  }

  // ---- the desk. Nothing here is stored with a track.

  setQuantize(change: Partial<Snap>) {
    if (!this.quantize) return;
    const snap = { ...this.quantize, ...change };
    this.asked = { snap, at: performance.now() };
    this.send({ do: "quantize", snap });
  }

  setRange(range: number | null) {
    if (range != null) this.send({ do: "tempoRange", range });
  }

  setCrossfader(on: boolean) {
    this.send({ do: "crossfader", on });
  }

  setAutoGain(on: boolean) {
    this.send({ do: "autoGain", on });
  }

  setLoadLock(on: boolean) {
    this.send({ do: "loadLock", on });
  }

  /** Move the playhead. The host drops it unless the channel fader is down. */
  seek(index: number, frame: number) {
    const deck = this.deck(index);
    if (deck) this.send({ do: "seek", deck: index, trackId: deck.track, frame });
  }

  setKeyLock(deck: number, on: boolean) {
    this.send({ do: "keyLock", deck, on });
  }

  setMaster(deck: number) {
    this.send({ do: "master", deck });
  }

  goTo(deck: number, tempo: number) {
    this.send({ do: "glide", deck, tempo, beats: GLIDE_BARS[this.glide] * 4 });
  }

  stopGlide(deck: number) {
    this.send({ do: "stopGlide", deck });
  }
}
