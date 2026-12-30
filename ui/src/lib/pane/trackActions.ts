// Edits to tracks and to the entries of a playlist. Each reports what it did
// and, where there is a way back, leaves it on the undo list.

import {
  analyseTracks,
  cancelAnalysis,
  createNode,
  deleteNode,
  editTracks,
  insertEntries,
  orderEntries,
  removeEntries,
  readRows,
  removePlays,
  setPlayed,
  type ImportResult,
  type TrackChange,
} from "./client";
import { afterPlaying, sourceKey, type AddPlace, type NodeView, type Row } from "./model";
import { freeName } from "./nodeActions";
import { EVERYTHING, plural, type Pane } from "./pane.svelte";
import type { StickRun } from "./sticks";

function uniqueTracks(list: Row[]): number[] {
  return [...new Set(list.map((row) => row.id))];
}

export type Placed = { entry: number; track: number; position: number };

/** The playlist entries among these rows, in playlist order. */
export function placed(list: Row[]): Placed[] {
  return list
    .filter((row) => row.entryId != null)
    .map((row) => ({ entry: row.entryId as number, track: row.id, position: row.position ?? 0 }))
    .sort((a, b) => a.position - b.position);
}

/** Put removed entries back where they were, first to last. */
export async function putBack(playlistId: number, entries: Placed[]) {
  for (const item of entries) await insertEntries(playlistId, [item.track], item.position);
}

export async function removeFromPlaylist(pane: Pane, list: Row[], playlist = pane.openPlaylist) {
  if (!playlist || playlist.locked) return;
  const entries = placed(list);
  if (!entries.length) return;
  await pane.act(async () => {
    await removeEntries(
      playlist.id,
      entries.map((item) => item.entry),
    );
    pane.did(`Removed ${plural(entries.length, "track")} from ${playlist.name}`, () => putBack(playlist.id, entries));
  });
}

export function removeFromHistory(pane: Pane, list: Row[]) {
  const plays = list.map((row) => row.playId).filter((id): id is number => id != null);
  if (!plays.length) return;
  pane.confirm = {
    title: "Remove from history",
    text: `Forget ${plural(plays.length, "play")}? The played mark on the tracks stays.`,
    label: "Remove",
    run: () =>
      pane.act(async () => {
        await removePlays(plays);
        pane.say(`Removed ${plural(plays.length, "play")} from the history`);
      }),
  };
}

export async function markPlayed(pane: Pane, list: Row[], played: boolean) {
  const ids = uniqueTracks(list);
  const before = new Map(list.map((row) => [row.id, row.played]));
  await pane.act(async () => {
    await setPlayed(ids, played);
    pane.did(`Marked ${plural(ids.length, "track")} ${played ? "played" : "not played"}`, async () => {
      const was = ids.filter((id) => before.get(id));
      const wasNot = ids.filter((id) => !before.get(id));
      if (was.length) await setPlayed(was, true);
      if (wasNot.length) await setPlayed(wasNot, false);
    });
  });
}

async function editField<K extends "rating" | "colour">(pane: Pane, list: Row[], field: K, value: Row[K], label: string) {
  const ids = uniqueTracks(list);
  const before = list.map((row) => ({ id: row.id, value: row[field] }));
  await pane.act(async () => {
    await editTracks(ids, { [field]: value } as TrackChange);
    pane.did(label, async () => {
      for (const item of before) await editTracks([item.id], { [field]: item.value } as TrackChange);
    });
  });
}

export function rate(pane: Pane, list: Row[], rating: number) {
  return editField(pane, list, "rating", rating, rating ? `Rated ${"★".repeat(rating)}` : "Cleared the rating");
}

export function colour(pane: Pane, list: Row[], choice: { name: string; value: string } | null) {
  const label = choice ? `Coloured ${choice.name.toLowerCase()}` : "Cleared the colour";
  return editField(pane, list, "colour", choice?.value ?? null, label);
}

/** Save the track dialog. A failure goes to the dialog, which stays open. */
export async function saveTracks(pane: Pane, list: Row[], change: TrackChange) {
  const ids = uniqueTracks(list);
  const fields = Object.keys(change) as (keyof TrackChange)[];
  const before = list.map((row) => {
    const old: TrackChange = {};
    for (const field of fields) {
      if (field === "key") old.key = row.musicalKey;
      else (old as Record<string, unknown>)[field] = row[field as keyof Row];
    }
    return { id: row.id, old };
  });
  await editTracks(ids, change);
  pane.did(`Edited ${plural(ids.length, "track")}`, async () => {
    for (const item of before) await editTracks([item.id], item.old);
  });
  await pane.refresh();
}

/** The index a place means now. Nothing is the end. */
async function indexOf(pane: Pane, playlist: NodeView, place: AddPlace): Promise<number | undefined> {
  if (place === "end") return undefined;
  if (place === "start") return 0;
  const rows = await readRows({ kind: "node", id: playlist.id }, EVERYTHING);
  const at = afterPlaying(rows, pane.host.playing(), playlist.id);
  if (at == null) throw new Error(`Nothing plays from ${playlist.name} any more, so nothing was added.`);
  return at;
}

const PLACED: Record<AddPlace, string> = { start: " at the start", playing: " after the playing track", end: "" };

export async function addTo(pane: Pane, playlist: NodeView, list: Row[], place: AddPlace = "end") {
  const tracks = list.map((row) => row.id);
  await pane.act(async () => {
    const added = await insertEntries(playlist.id, tracks, await indexOf(pane, playlist, place));
    pane.did(`Added ${plural(tracks.length, "track")} to ${playlist.name}${PLACED[place]}`, () =>
      removeEntries(playlist.id, added.entryIds),
    );
  });
}

export async function newPlaylistFrom(pane: Pane, list: Row[]) {
  const open = pane.openNode;
  const parent = open && open.kind !== "folder" ? open.parentId : null;
  await pane.act(async () => {
    const created = await createNode(parent, "playlist", freeName(pane.nodes, parent, "New playlist"));
    await insertEntries(created.id, list.map((row) => row.id));
    if (parent != null) pane.toggle(parent, true);
    pane.did(`Made a playlist of ${plural(list.length, "track")}`, () => deleteNode(created.id));
    await pane.refresh();
    pane.renaming = created.id;
  });
}

export async function analyse(pane: Pane, list: Row[], force: boolean) {
  const ids = uniqueTracks(list);
  // One that failed is measured in full: it may hold values from an earlier pass.
  const failed = uniqueTracks(list.filter((row) => row.analysis === "failed"));
  await pane.act(async () => {
    await analyseTracks(ids, force);
    if (!force && failed.length) await analyseTracks(failed, true);
    pane.say(force ? `Reanalysing ${plural(ids.length, "track")}` : `Analysing ${plural(ids.length, "track")}`);
  });
}

/** What is still missing is queued again when the host starts. */
export async function stopAnalysis(pane: Pane) {
  await pane.act(async () => {
    const { dropped } = await cancelAnalysis();
    pane.say(`${plural(dropped, "track")} taken off the queue`);
  });
}

/** Make the sorted order the playlist's own. */
export async function adoptSort(pane: Pane) {
  const playlist = pane.openPlaylist;
  if (!playlist || playlist.locked || pane.sort == null) return;
  if (pane.filtered) {
    pane.say("Clear the search first, so every track gets a place.");
    return;
  }
  const before = pane.rows.map((row) => row.entryId as number);
  const after = pane.shown.map((row) => row.entryId as number);
  await pane.act(async () => {
    await orderEntries(playlist.id, after);
    pane.sorts = { ...pane.sorts, [sourceKey(pane.source)]: null };
    pane.did(`${playlist.name} now plays in this order`, () => orderEntries(playlist.id, before));
  });
}

/** Ask about new files. A playlist that cannot take them leaves them in the collection only. */
export function startImport(pane: Pane, paths: string[] | null, into: NodeView | null) {
  const playlist = into && into.kind === "playlist" && !into.locked ? { id: into.id, name: into.name } : null;
  pane.importDialog = { paths, playlist, at: null };
}

export function imported(pane: Pane, result: ImportResult) {
  const playlist = pane.importDialog?.playlist;
  if (result.trackIds.length) {
    pane.did(
      `Added ${plural(result.trackIds.length, "track")}${playlist ? ` to ${playlist.name}` : ""}`,
      playlist && result.entryIds.length ? () => removeEntries(playlist.id, result.entryIds) : null,
    );
  }
  void pane.refresh();
}

/** Show the playlist an import from a stick made. */
export async function importedStick(pane: Pane, run: StickRun) {
  if (run.export) return;
  await pane.refresh();
  if (run.playlists.length) pane.open({ kind: "node", id: run.playlists[0] });
}
