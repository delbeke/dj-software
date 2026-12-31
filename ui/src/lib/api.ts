import type { Stretch } from "./tempos.ts";

export type TrackRow = {
  id: number;
  title: string;
  artist: string;
  album: string;
  musicalKey: string | null;
  bpm: number | null;
  durationSeconds: number | null;
};

export type PlaylistSummary = {
  id: number;
  name: string;
};

export class CatalogueError extends Error {
  readonly status: number;

  constructor(status: number, label: string) {
    super(`${label} ${status}`);
    this.name = "CatalogueError";
    this.status = status;
  }
}

export type CueMark = {
  kind: "main" | "hot" | "memory";
  slot: number | null;
  frame: number;
  /** A pad that holds a loop: `frame` is the in point and this the out point. */
  endFrame?: number | null;
  /** The loop turns on when the playhead reaches its in point. */
  auto?: boolean;
};

export type LoopMark = {
  startFrame: number;
  endFrame: number;
};

/** A part of the arrangement, as rekordbox named it. */
export type PhraseMark = {
  kind: "intro" | "up" | "down" | "verse" | "bridge" | "chorus" | "outro";
  startFrame: number;
  endFrame: number;
};

/** A part of the arrangement, as our own analyser hears it. */
export type PartMark = {
  kind: "intro" | "groove" | "breakdown" | "buildup" | "full" | "outro";
  startFrame: number;
  endFrame: number;
};

export type TrackView = {
  id: number;
  title: string;
  artist: string;
  album: string;
  colour: string | null;
  musicalKey: string | null;
  bpm: number | null;
  originFrame: number | null;
  grid: "fixed" | "flexible" | null;
  /** The parts that keep one tempo. Empty unless the grid is flexible, and `bpm` is then the usual tempo. */
  tempos: Stretch[];
  durationFrames: number | null;
  sampleRate: number | null;
  waveformBytes: number;
  cues: CueMark[];
  loops: LoopMark[];
  parts: PartMark[];
  phrases: PhraseMark[];
};

export type LoadedTrack = {
  view: TrackView;
  peaks: Uint8Array;
};

export const host = "http://127.0.0.1:47321";

/** In the app the window starts the host itself, and only the log can say why it is not there. */
export const HOST_DOWN = import.meta.env?.PROD
  ? "The player is not running yet. If this stays, start the app again. The reason is in dj-host.log, in DJ Library in your music folder."
  : "The host is not running. Start it with dj-host screen.";

export type CatalogueQuery = {
  text: string;
  key: string;
  minBpm: string;
  maxBpm: string;
};

function tempoParam(value: string): string | null {
  const trimmed = value.trim();
  if (!trimmed || !Number.isFinite(Number(trimmed))) return null;
  return trimmed;
}

export function catalogueParams(query: CatalogueQuery): URLSearchParams {
  const params = new URLSearchParams();
  const text = query.text.trim();
  if (text) params.set("text", text);
  const key = query.key.trim();
  if (key) params.set("key", key);
  const min = tempoParam(query.minBpm);
  if (min) params.set("minBpm", min);
  const max = tempoParam(query.maxBpm);
  if (max) params.set("maxBpm", max);
  return params;
}

export async function searchTracks(query: CatalogueQuery): Promise<TrackRow[]> {
  const response = await fetch(`${host}/api/tracks?${catalogueParams(query)}`);
  if (!response.ok) {
    throw new CatalogueError(response.status, "catalogue");
  }
  return (await response.json()) as TrackRow[];
}

export async function listPlaylists(): Promise<PlaylistSummary[]> {
  const response = await fetch(`${host}/api/playlists`);
  if (!response.ok) {
    throw new CatalogueError(response.status, "playlists");
  }
  return (await response.json()) as PlaylistSummary[];
}

export async function playlistTracks(id: number, query: CatalogueQuery): Promise<TrackRow[]> {
  const response = await fetch(`${host}/api/playlists/${id}?${catalogueParams(query)}`);
  if (!response.ok) {
    throw new CatalogueError(response.status, "playlist");
  }
  return (await response.json()) as TrackRow[];
}

export async function createPlaylist(name: string): Promise<PlaylistSummary> {
  const response = await fetch(`${host}/api/playlists`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ name }),
  });
  if (!response.ok) {
    throw new CatalogueError(response.status, "playlist");
  }
  return (await response.json()) as PlaylistSummary;
}

export async function addToPlaylist(playlistId: number, trackId: number): Promise<void> {
  const response = await fetch(`${host}/api/playlists/${playlistId}/tracks`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ trackId }),
  });
  if (!response.ok) {
    throw new CatalogueError(response.status, "playlist");
  }
}

export async function removeFromPlaylist(playlistId: number, trackId: number): Promise<void> {
  const response = await fetch(`${host}/api/playlists/${playlistId}/tracks/${trackId}`, {
    method: "DELETE",
  });
  if (!response.ok) {
    throw new CatalogueError(response.status, "playlist");
  }
}

export async function deletePlaylist(id: number): Promise<void> {
  const response = await fetch(`${host}/api/playlists/${id}`, { method: "DELETE" });
  if (!response.ok) {
    throw new CatalogueError(response.status, "playlist");
  }
}

export type DeckLive = {
  trackId: number | null;
  position: number;
  speed: number;
  playing: boolean;
  sampleRate: number;
  duration: number;
  /** The tempo fader: 1 is the recorded speed, 1.02 is 2% faster. */
  tempo?: number;
  loopStart: number | null;
  loopEnd: number | null;
  /** A loop in waiting for its loop out. Absent once the loop is on. */
  loopIn?: number | null;
  slipPosition: number | null;
  firingCue: number | null;
  /** Every cue the deck holds now: main, then pads, then memory cues. */
  cues?: CueMark[];
  /** The grid the deck plays on. An edit moves it before the catalogue has it. */
  grid?: { bpm: number; origin: number } | null;
  /** The tempo changes along the track, and `grid` is the part under the playhead. */
  flexible?: boolean;
  keyLock?: boolean;
  /** The tempo is on its way to another. */
  gliding?: boolean;
  /** Where the hardware tempo fader points: -1 slow, 1 fast. Null until it has moved. */
  fader?: number | null;
  /** The channel fader is closed. Only then does the host take a seek. */
  faderDown?: boolean;
  gain?: DeckGain;
};

/** What is added before the channel fader, in dB. Null is silence. */
export type DeckGain = {
  auto: number | null;
  trim: number | null;
  /** False while the track is not analysed and `auto` is a guess. */
  measured: boolean;
};

/** The quantize settings. `division` is in beats and 0 is off. */
export type Snap = {
  division: number;
  cueSet: boolean;
  cueJump: boolean;
  loops: boolean;
  playStart: boolean;
  beatJump: boolean;
  masterPhase: boolean;
};

type MarkSlot = { kind: "main" } | { kind: "hot" | "memory"; slot: number };

/** What the screen asks of the decks. The same messages as `Control` in crates/protocol. */
export type Control =
  | { do: "quantize"; snap: Snap }
  | { do: "crossfader"; on: boolean }
  | { do: "loadLock"; on: boolean }
  | { do: "autoGain"; on: boolean }
  | { do: "autoplay"; ask: AutoplayAsk }
  | { do: "play"; deck: number; trackId: number; on: boolean }
  | { do: "returnToCue"; deck: number; trackId: number }
  | { do: "jumpCue"; deck: number; trackId: number; mark: MarkSlot }
  | { do: "beatLoop"; deck: number; trackId: number; beats: number | null }
  | { do: "seek"; deck: number; trackId: number; frame: number; chosen?: boolean }
  | { do: "tempoRange"; range: number }
  | { do: "keyLock"; deck: number; on: boolean }
  | { do: "master"; deck: number }
  | { do: "glide"; deck: number; tempo: number; beats: number }
  | { do: "stopGlide"; deck: number }
  | { do: "grid"; deck: number; trackId: number; grid: { bpm: number; origin: number } | null }
  | { do: "followTempos"; deck: number; trackId: number }
  | { do: "mark"; deck: number; trackId: number; mark: MarkSlot; frame: number; endFrame: number | null; auto: boolean }
  | { do: "clearMark"; deck: number; trackId: number; mark: MarkSlot };

/** The analyser's current run. After it, `done` equals `total` until the next one. */
export type AnalysisLive = {
  done: number;
  total: number;
  failed: number;
  trackId: number | null;
  title: string;
  /** Null until enough tracks are timed. */
  leftSeconds: number | null;
  /** The rest waits until no deck plays. */
  held?: boolean;
};

/** A key on the autoplay bar. */
export type AutoplayAsk =
  | { to: "play" | "repeat" | "stop"; on: boolean }
  | { to: "next" | "previous" | "close" };

/** Autoplay, from its start until its bar is closed. */
export type AutoplayLive = {
  playlistId: number;
  name: string;
  /** Null once the track is no longer in the playlist. */
  index: number | null;
  total: number;
  /** The seconds of the playlist before this track, of this track, and after it. */
  before: number;
  length: number;
  after: number;
  deck: number;
  trackId: number;
  title: string;
  artist: string;
  /** Null when autoplay ends after this track. `deck` is where it plays with the faders as they are. */
  next: { title: string; artist: string; deck: number; faderDown: boolean } | null;
  /** The DJ loaded the other deck, so autoplay leaves it alone. */
  theirs: boolean;
  repeat: boolean;
  stopping: boolean;
  over: { why: "finished" | "stopped" | "nothing" } | { why: "taken"; deck: number } | null;
};

/** The playlist a track was loaded from. A smart playlist has no entries. */
export type LoadedFrom = { playlistId: number; entryId: number | null };

export type LiveMessage = {
  revision: number;
  /** When the decks were where the message says, and when it left, in milliseconds on the host's clock. */
  at?: number;
  sent?: number;
  decks: DeckLive[];
  /** Per deck, the playlist its track was loaded from. Null when it came from elsewhere. */
  from?: (LoadedFrom | null)[];
  /** Bumped by every catalogue change: an edit, a finished analysis, a play. */
  catalogue?: number;
  /** Null before the first run. */
  analysis?: AnalysisLive | null;
  /** Null while autoplay is off. */
  autoplay?: AutoplayLive | null;
  /** Every browse-knob click since the host started, clockwise positive. */
  browse?: number;
  /** Every browse-knob press since the host started. */
  browsePresses?: number;
  /** LOAD button presses per deck since the host started. */
  loads?: number[];
  /** The deck that leads the mix. */
  master?: number | null;
  /** Beat sync, one state for both decks. */
  sync?: "off" | "semi" | "on";
  /** Half the travel of the tempo faders: 0.08 is ±8%. */
  tempoRange?: number;
  quantize?: Snap;
  colorFx?: ColorEffect;
  fx?: Effect;
  /** Whether the crossfader is in the mix, not where it stands. */
  crossfader?: boolean;
  /** Whether a deck that plays refuses another track. */
  loadLock?: boolean;
  /** Whether tracks are brought to one loudness. */
  autoGain?: boolean;
  /** How many dB the limiter takes off the main output. */
  limitDb?: number;
  /** Buffers that reached the sound card too late, since the host started. */
  late?: number;
  /** The share of its time the sound needs to be made, 1 for all of it. */
  load?: number;
};

/** The part of the feed that is about both decks. */
export type DeskState = Pick<LiveMessage, "tempoRange" | "quantize" | "master" | "sync" | "colorFx" | "fx" | "crossfader" | "loadLock" | "autoGain" | "limitDb" | "late" | "load">;

/** What the CFX knobs play, in the order the controller steps through. */
export const COLOR_EFFECTS = [
  ["filter", "Filter"],
  ["noise", "Noise"],
] as const;

/** The effect on the CFX knobs. `list` is whether the controller has the list open. */
export type ColorEffect = { on: boolean; effect: (typeof COLOR_EFFECTS)[number][0]; list: boolean };

/** Low Cut Echo. `deck` is the channel it is on, null on the whole mix. */
export type Effect = { on: boolean; depth: number; beats: number; deck: number | null };

export type LoadResult = {
  deck: number;
  trackId: number;
  revision: number;
};

/** The load lock is on and the deck plays. */
export class DeckPlaying extends Error {}

export async function loadDeck(deck: number, trackId: number, from: LoadedFrom | null): Promise<LoadResult> {
  const response = await fetch(`${host}/api/decks/${deck}/load`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ trackId, from }),
  });
  if (response.status === 423) throw new DeckPlaying();
  if (!response.ok) {
    throw new Error(`load ${response.status}`);
  }
  return (await response.json()) as LoadResult;
}

/** Follows the decks. `send` asks something of them, and does nothing while the host is away. */
export function watchDecks(
  onMessage: (message: LiveMessage) => void,
  onConnection: (open: boolean) => void,
): { send: (message: Control) => void; stop: () => void } {
  let closed = false;
  let socket: WebSocket | null = null;
  let wait: number | null = null;
  const connect = () => {
    if (closed) return;
    const current = new WebSocket("ws://127.0.0.1:47321/api/live");
    socket = current;
    current.onopen = () => {
      if (socket === current) onConnection(true);
    };
    current.onmessage = (event) => {
      if (socket !== current || typeof event.data !== "string") return;
      onMessage(JSON.parse(event.data) as LiveMessage);
    };
    current.onclose = () => {
      if (closed || (socket !== current && socket !== null)) return;
      socket = null;
      onConnection(false);
      wait = window.setTimeout(() => {
        wait = null;
        connect();
      }, 400);
    };
  };
  connect();
  return {
    send(message) {
      if (socket?.readyState === WebSocket.OPEN) socket.send(JSON.stringify(message));
    },
    stop() {
      closed = true;
      if (wait != null) window.clearTimeout(wait);
      socket?.close();
    },
  };
}

/** The facts of a track without its waveform, to follow an edit made while it is loaded. */
export async function readTrackView(id: number): Promise<TrackView> {
  const detail = await fetch(`${host}/api/tracks/${id}`);
  if (!detail.ok) throw new Error(`track ${detail.status}`);
  return (await detail.json()) as TrackView;
}

export async function loadTrack(id: number): Promise<LoadedTrack> {
  const [detail, wave] = await Promise.all([
    fetch(`${host}/api/tracks/${id}`),
    fetch(`${host}/api/tracks/${id}/waveform`),
  ]);
  if (!detail.ok) {
    throw new Error(`track ${detail.status}`);
  }
  const view = (await detail.json()) as TrackView;
  const peaks = wave.ok ? new Uint8Array(await wave.arrayBuffer()) : new Uint8Array();
  return { view, peaks };
}
