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
};

export type LoopMark = {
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
  durationFrames: number | null;
  sampleRate: number | null;
  waveformBytes: number;
  cues: CueMark[];
  loops: LoopMark[];
};

export type LoadedTrack = {
  view: TrackView;
  peaks: Uint8Array;
};

export const host = "http://127.0.0.1:47321";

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
};

export type LiveMessage = {
  revision: number;
  decks: DeckLive[];
  /** Bumped by every catalogue change: an edit, a finished analysis, a play. */
  catalogue?: number;
  /** Every browse-knob click since the host started, clockwise positive. */
  browse?: number;
  /** LOAD button presses per deck since the host started. */
  loads?: number[];
};

export type LoadResult = {
  deck: number;
  trackId: number;
  revision: number;
};

export async function loadDeck(deck: number, trackId: number): Promise<LoadResult> {
  const response = await fetch(`${host}/api/decks/${deck}/load`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ trackId }),
  });
  if (!response.ok) {
    throw new Error(`load ${response.status}`);
  }
  return (await response.json()) as LoadResult;
}

export function watchDecks(
  onMessage: (message: LiveMessage) => void,
  onConnection: (open: boolean) => void,
): () => void {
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
  return () => {
    closed = true;
    if (wait != null) window.clearTimeout(wait);
    socket?.close();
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
