// Which playlists of a rekordbox stick are chosen, and what a run says about
// itself. The dialog only draws this.

export type StickNode = {
  id: number;
  parentId: number | null;
  name: string;
  folder: boolean;
  tracks: number;
};

export type StickRun = {
  running: boolean;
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

/** What a finished run did, in a sentence or two. */
export function summary(run: StickRun): string {
  const parts = [`${tracks(run.added)} copied`];
  if (run.known) parts.push(`${run.known} already in your library`);
  const text = `${parts.join(", ")}.`;
  if (run.error) return `The import stopped. ${text}`;
  if (run.cancelled) return `Stopped before a playlist was made. ${text} Import again to go on from here.`;
  return text;
}
