// Which playlists of a rekordbox stick are chosen, and what a run says about
// itself. The dialog only draws this.

import { timeLeft } from "./model.ts";

export type StickNode = {
  id: number;
  parentId: number | null;
  name: string;
  folder: boolean;
  tracks: number;
};

/** A drive a playlist can go to. */
export type StickTarget = { name: string; path: string; prepared: boolean; format: string | null };

export type StickRun = {
  running: boolean;
  /** The run writes the USB instead of reading it. */
  export: boolean;
  cancelled: boolean;
  /** The playlist that goes over, or how many when there are more. */
  what: string;
  /** The name of the USB. */
  drive: string;
  done: number;
  total: number;
  title: string;
  added: number;
  known: number;
  /** Nothing but phrases comes over, for tracks that are in the library. */
  phrasesOnly: boolean;
  /** Tracks whose phrases came over. */
  phrases: number;
  playlists: number[];
  notes: { title: string; reason: string }[];
  error: string | null;
  /** How much of the work is done, from 0 to 1. */
  part: number;
  /** Null while the speed is not known. */
  leftSeconds: number | null;
};

/** The playlists in a line of the tree: itself, or everything in a folder. */
export function playlistsIn(nodes: StickNode[], node: StickNode): number[] {
  if (!node.folder) return [node.id];
  return nodes.filter((other) => other.parentId === node.id).flatMap((child) => playlistsIn(nodes, child));
}

/** Tick everything in a line, or untick it when all of it was ticked. */
export function toggled(nodes: StickNode[], chosen: Set<number>, node: StickNode): Set<number> {
  const inside = playlistsIn(nodes, node);
  const next = new Set(chosen);
  const all = inside.every((id) => next.has(id));
  for (const id of inside) {
    if (all) next.delete(id);
    else next.add(id);
  }
  return next;
}

/** How far a line sits from the left. The list has parents first. */
export function depth(nodes: StickNode[], node: StickNode): number {
  const parent = nodes.find((other) => other.id === node.parentId);
  return parent ? depth(nodes, parent) + 1 : 0;
}

export const trackCount = (count: number) => `${count} ${count === 1 ? "track" : "tracks"}`;

/** What an export does to this drive, before it starts. */
export function targetNote(target: StickTarget, nodes: StickNode[], name: string): string {
  const there = nodes.filter((node) => !node.folder && node.name.trim() === name.trim());
  // The one outside every folder is the one an export takes.
  const taken = there.find((node) => node.parentId === null) ?? there[0];
  if (taken) return `The USB has a playlist with this name, with ${trackCount(taken.tracks)}. This export replaces what is in it.`;
  return target.prepared ? "The other playlists on the USB stay." : "Nothing on the USB is deleted.";
}

/** Players do not read a drive that Windows formatted its own way. */
export function unreadable(target: StickTarget): boolean {
  return target.format?.toUpperCase() === "NTFS";
}

/** Finer than for an analysis near the end: here somebody waits to pull the USB out. */
function left(seconds: number): string {
  if (seconds > 55) return timeLeft(Math.max(60, seconds));
  return seconds < 10 ? "a few seconds left" : `about ${Math.ceil(seconds / 10) * 10} s left`;
}

/** The words beside the bar. */
export function progress(run: StickRun): { count: string; left: string; now: string } {
  // Every track is over, and the library or the playlist is being written.
  if (run.total && run.done >= run.total) return { count: `${run.total} of ${run.total}`, left: "almost done", now: "Finishing…" };
  return {
    count: run.total ? `Track ${run.done + 1} of ${run.total}` : "",
    left: run.leftSeconds == null ? "" : left(run.leftSeconds),
    now: run.title || (run.export ? "Reading the playlist…" : "Reading the USB…"),
  };
}

export type Outcome = {
  /** How it ended. */
  line: string;
  /** What came of the tracks. */
  counts: string;
  /** What to do or know now. */
  next: string;
};

function phrasesOutcome(run: StickRun): Outcome {
  const counts = `Phrases for ${trackCount(run.phrases)} came over`;
  if (run.error) return { line: "The import stopped.", counts, next: "" };
  if (run.cancelled) return { line: "Import stopped.", counts, next: "Import again to go on from here." };
  return { line: run.phrases ? `${counts}.` : "No phrases came over.", counts: "", next: "You can take the USB out." };
}

/** What a finished run did. */
export function outcome(run: StickRun): Outcome {
  const known = run.known ? `, ${run.known} already ${run.export ? "on it" : "in your library"}` : "";
  const phrases = run.phrases ? `, phrases for ${run.phrases}` : "";
  const counts = `${trackCount(run.added)} copied${known}${phrases}`;
  if (run.export) {
    if (run.error) return { line: "The export stopped.", counts: "", next: "The playlists on the USB are as they were." };
    if (run.cancelled) return { line: "Export stopped.", counts: "", next: "The USB is as it was." };
    return { line: `“${run.what}” is on ${run.drive}.`, counts, next: "Eject the USB in Windows before you pull it out." };
  }
  if (run.phrasesOnly) return phrasesOutcome(run);
  if (run.error) return { line: "The import stopped.", counts, next: "" };
  if (run.cancelled) return { line: "Import stopped before a playlist was made.", counts, next: "Import again to go on from here." };
  const line = run.playlists.length > 1 ? `${run.playlists.length} playlists are in your library.` : `“${run.what}” is in your library.`;
  return { line: run.playlists.length ? line : "No playlist was made.", counts, next: run.playlists.length ? "You can take the USB out." : "" };
}

/** How much is ticked: `2 playlists, 47 tracks`. A track in both counts twice. */
export function picked(nodes: StickNode[], chosen: Set<number>): string {
  const lists = nodes.filter((node) => !node.folder && chosen.has(node.id));
  if (!lists.length) return "Nothing chosen";
  const count = lists.reduce((sum, node) => sum + node.tracks, 0);
  return `${lists.length} ${lists.length === 1 ? "playlist" : "playlists"}, ${trackCount(count)}`;
}
