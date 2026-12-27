// Which playlists of a rekordbox stick are chosen, and what a run says about
// itself. The dialog only draws this.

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
  done: number;
  total: number;
  title: string;
  added: number;
  known: number;
  playlists: number[];
  notes: { title: string; reason: string }[];
  error: string | null;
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

const tracks = (count: number) => `${count} ${count === 1 ? "track" : "tracks"}`;

function exported(run: StickRun): string {
  if (run.error) return "The export stopped. The playlists on the USB are as they were.";
  if (run.cancelled) return "Stopped. The USB is as it was.";
  const known = run.known ? `, ${run.known} already on it` : "";
  return `The playlist is on the USB. ${tracks(run.added)} copied${known}. Eject the USB in Windows before you pull it out.`;
}

/** What an export does to this drive, before it starts. */
export function targetNote(target: StickTarget, nodes: StickNode[], name: string): string {
  const there = nodes.filter((node) => !node.folder && node.name.trim() === name.trim());
  // The one outside every folder is the one an export takes.
  const taken = there.find((node) => node.parentId === null) ?? there[0];
  if (taken) return `The USB has a playlist with this name, with ${tracks(taken.tracks)}. This export replaces what is in it.`;
  return target.prepared ? "The other playlists on the USB stay." : "Nothing on the USB is deleted.";
}

/** Players do not read a drive that Windows formatted its own way. */
export function unreadable(target: StickTarget): boolean {
  return target.format?.toUpperCase() === "NTFS";
}

/** What a finished run did, in a sentence or two. */
export function summary(run: StickRun): string {
  if (run.export) return exported(run);
  const parts = [`${tracks(run.added)} copied`];
  if (run.known) parts.push(`${run.known} already in your library`);
  const text = `${parts.join(", ")}.`;
  if (run.error) return `The import stopped. ${text}`;
  if (run.cancelled) return `Stopped before a playlist was made. ${text} Import again to go on from here.`;
  return text;
}
