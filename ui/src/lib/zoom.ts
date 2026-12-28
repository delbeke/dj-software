/**
 * How many beats the zoomed wave shows, from close by to far off. The steps are
 * small, because this is a taste in the detailed view and not a way to see the
 * whole track: that is the overview's job.
 */
export const ZOOM_BEATS = [4, 5, 6, 8, 10, 12, 16] as const;

export const DEFAULT_BEATS = 8;

/** The next level closer by (`1`) or further off (`-1`). Null at the end. */
export function zoomStep(beats: number, closer: 1 | -1): number | null {
  return ZOOM_BEATS[ZOOM_BEATS.findIndex((level) => level === beats) - closer] ?? null;
}

/** A kept level, or the default when it is not one of ours. */
export function knownZoom(kept: unknown): number {
  return ZOOM_BEATS.find((level) => level === kept) ?? DEFAULT_BEATS;
}
