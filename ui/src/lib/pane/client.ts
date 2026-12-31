// The library pane's requests to the host. The window does not open the
// database: every read and edit here is a call on localhost.

import { CatalogueError, catalogueParams, host, type CatalogueQuery } from "../api";
import type { NodeKind, NodeView, Row, SessionView, SmartQuery, Source } from "./model";
import type { StickNode, StickRun, StickTarget } from "./sticks";

async function send<T>(method: string, path: string, body?: unknown): Promise<T> {
  const response = await fetch(`${host}${path}`, {
    method,
    headers: body === undefined ? undefined : { "content-type": "application/json" },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  if (!response.ok) {
    let message = "";
    try {
      message = ((await response.json()) as { error?: string }).error ?? "";
    } catch {
      // The body was not JSON. The status is enough.
    }
    const error = new CatalogueError(response.status, message || path);
    if (message) error.message = message;
    throw error;
  }
  return (await response.json()) as T;
}

/** Play a playlist from this row, or from the top. */
export function startAutoplay(playlistId: number, from: Row | null): Promise<unknown> {
  return send("POST", "/api/autoplay", { playlistId, entryId: from?.entryId ?? null, trackId: from?.id ?? null });
}

export type Tree = { nodes: NodeView[]; sessions: SessionView[] };

export function readTree(): Promise<Tree> {
  return send("GET", "/api/tree");
}

export function readRows(source: Source, query: CatalogueQuery): Promise<Row[]> {
  const params = catalogueParams(query);
  if (source.kind === "collection") return send("GET", `/api/tracks?${params}`);
  if (source.kind === "history") {
    if (source.session != null) params.set("session", String(source.session));
    return send("GET", `/api/history?${params}`);
  }
  return send("GET", `/api/playlists/${source.id}?${params}`);
}

/** The collection's first `limit` matches, in artist order. */
export function readCollection(query: CatalogueQuery, limit: number): Promise<Row[]> {
  const params = catalogueParams(query);
  params.set("limit", String(limit));
  return send("GET", `/api/tracks?${params}`);
}

export type TrackDetails = {
  id: number;
  files: { path: string; present: boolean }[];
  edited: string[];
  playlists: number[];
};

export function readDetails(trackId: number): Promise<TrackDetails> {
  return send("GET", `/api/tracks/${trackId}/details`);
}

export function createNode(parentId: number | null, kind: NodeKind, name: string): Promise<{ id: number }> {
  return send("POST", "/api/nodes", { parentId, kind, name });
}

export type NodeChange = {
  name?: string;
  notes?: string;
  colour?: string | null;
  locked?: boolean;
  query?: SmartQuery;
  pinned?: boolean;
};

export function editNode(id: number, change: NodeChange): Promise<unknown> {
  return send("PATCH", `/api/nodes/${id}`, change);
}

export function orderPins(ids: number[]): Promise<unknown> {
  return send("POST", "/api/pins/order", { ids });
}

export function moveNode(id: number, parentId: number | null, index: number): Promise<unknown> {
  return send("POST", `/api/nodes/${id}/move`, { parentId, index });
}

export function duplicateNode(id: number): Promise<{ id: number }> {
  return send("POST", `/api/nodes/${id}/duplicate`, {});
}

export function deleteNode(id: number): Promise<unknown> {
  return send("DELETE", `/api/nodes/${id}`);
}

export function resetNodePlayed(id: number): Promise<{ tracks: number }> {
  return send("POST", `/api/nodes/${id}/reset-played`, {});
}

export function analyseNode(id: number, force: boolean): Promise<{ tracks: number }> {
  return send("POST", `/api/nodes/${id}/analyse`, { force });
}

export function exportNode(id: number, path: string): Promise<{ written: number; skipped: number }> {
  return send("POST", `/api/nodes/${id}/export`, { path });
}

export function insertEntries(playlistId: number, trackIds: number[], at?: number): Promise<{ entryIds: number[] }> {
  return send("POST", `/api/playlists/${playlistId}/entries`, { trackIds, at: at ?? null });
}

export function removeEntries(playlistId: number, entryIds: number[]): Promise<unknown> {
  return send("POST", `/api/playlists/${playlistId}/remove`, { entryIds });
}

export function orderEntries(playlistId: number, entryIds: number[]): Promise<unknown> {
  return send("POST", `/api/playlists/${playlistId}/order`, { entryIds });
}

export function moveEntries(
  from: number,
  entryIds: number[],
  to: number,
  at: number | null,
  copy: boolean,
): Promise<{ entryIds: number[] }> {
  return send("POST", `/api/playlists/${from}/move`, { entryIds, to, at, copy });
}

export function setPlayed(trackIds: number[], played: boolean): Promise<unknown> {
  return send("POST", "/api/tracks/played", { trackIds, played });
}

export type TrackChange = {
  title?: string;
  artist?: string;
  album?: string;
  genre?: string;
  year?: number | null;
  label?: string;
  comment?: string;
  key?: string | null;
  rating?: number;
  colour?: string | null;
};

export function editTracks(trackIds: number[], edit: TrackChange): Promise<unknown> {
  return send("POST", "/api/tracks/edit", { trackIds, edit });
}

export function analyseTracks(trackIds: number[], force: boolean): Promise<unknown> {
  return send("POST", "/api/tracks/analyse", { trackIds, force });
}

/** Drop the tracks that wait. The one being measured is finished. */
export function cancelAnalysis(): Promise<{ dropped: number }> {
  return send("POST", "/api/analysis/cancel", {});
}

export function revealTrack(trackId: number): Promise<unknown> {
  return send("POST", `/api/tracks/${trackId}/reveal`, {});
}

export function removePlays(playIds: number[]): Promise<unknown> {
  return send("POST", "/api/history/remove", { playIds });
}

export function deleteSession(id: number): Promise<unknown> {
  return send("DELETE", `/api/history/${id}`);
}

export type ImportPlan = {
  known: string[];
  groups: { folder: string; files: string[] }[];
  refused: { path: string; reason: string }[];
};

export function planImport(paths: string[]): Promise<ImportPlan> {
  return send("POST", "/api/import/plan", { paths });
}

export type ImportResult = {
  trackIds: number[];
  entryIds: number[];
  roots: number[];
  failed: { path: string; reason: string }[];
};

export function importFiles(
  paths: string[],
  roots: string[],
  playlistId: number | null,
  at: number | null,
): Promise<ImportResult> {
  return send("POST", "/api/import", { paths, roots, playlistId, at });
}

export type StickFound = { name: string; path: string };

/** The drives rekordbox has prepared. */
export function findSticks(): Promise<StickFound[]> {
  return send("POST", "/api/sticks");
}

export type Stick = { name: string; nodes: StickNode[]; folder: string | null };

export function openStick(path: string): Promise<Stick> {
  return send("POST", "/api/sticks/open", { path });
}

export function importStick(path: string, playlists: number[], phrasesOnly: boolean): Promise<unknown> {
  return send("POST", "/api/sticks/import", { path, playlists, phrasesOnly });
}

/** The drives a playlist can go to. */
export function stickTargets(): Promise<StickTarget[]> {
  return send("POST", "/api/sticks/targets");
}

export function exportStick(path: string, node: number): Promise<unknown> {
  return send("POST", "/api/sticks/export", { path, node });
}

export function stickRun(): Promise<StickRun> {
  return send("POST", "/api/sticks/run");
}

export function cancelStick(): Promise<unknown> {
  return send("POST", "/api/sticks/cancel");
}
