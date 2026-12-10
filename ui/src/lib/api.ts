export type TrackRow = {
  id: number;
  title: string;
  artist: string;
  album: string;
  musicalKey: string | null;
  bpm: number | null;
  durationSeconds: number | null;
};

export type CueMark = {
  kind: "main" | "hot" | "memory";
  slot: number | null;
  frame: number;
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

const host = "http://127.0.0.1:47321";

export async function searchTracks(text: string): Promise<TrackRow[]> {
  const params = new URLSearchParams();
  const query = text.trim();
  if (query) {
    params.set("text", query);
  }
  const response = await fetch(`${host}/api/tracks?${params}`);
  if (!response.ok) {
    throw new Error(`catalogue ${response.status}`);
  }
  return (await response.json()) as TrackRow[];
}

export type DeckLive = {
  trackId: number | null;
  position: number;
  speed: number;
  playing: boolean;
  sampleRate: number;
  duration: number;
  loopStart: number | null;
  loopEnd: number | null;
  slipPosition: number | null;
  firingCue: number | null;
};

export type LiveMessage = {
  revision: number;
  decks: DeckLive[];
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
