// The host says where a deck was at a moment, in bursts and always late. The
// drawn frame lies on the line through that moment at the deck's speed, so it
// does not matter when a message arrives. Where a new line differs from what
// is on the screen, the difference fades out.

/** Guessing further than this past the last known moment holds the playhead. */
const HOLD_S = 0.3;
/** Two sound buffers are never exactly one buffer apart. A gap this small is
 * that unevenness and fades slowly, so it does not show as a change of speed. */
const UNEVEN_S = 0.004;
const UNEVEN_FADE_S = 0.5;
/** A larger gap is a change on the deck, and closes over this long. */
const FADE_S = 0.05;
/** A wider gap is a seek, a cue, or a new track, and lands at once. */
const SNAP_S = 0.1;

export type Motion = {
  position: number;
  speed: number;
  /** When the deck was at `position`, on the page's clock in milliseconds. */
  at: number;
  loopStart: number | null;
  loopEnd: number | null;
  duration: number;
};

export type Glide = Motion & {
  /** How far the drawn frame was from the line at `since`. */
  gap: number;
  since: number;
  fade: number;
};

/** Go on from `previous` along a new report. `now` is when it is taken in. */
export function follow(previous: Glide | null, sample: Motion, now: number): Glide {
  const next: Glide = { ...sample, gap: 0, since: now, fade: FADE_S };
  if (previous == null) return next;
  const gap = shortest(drawnAt(previous, now) - drawnAt(next, now), sample);
  const speed = Math.max(Math.abs(sample.speed), Math.abs(previous.speed));
  if (!Number.isFinite(gap) || Math.abs(gap) > Math.max(speed * SNAP_S, 1)) return next;
  const uneven = sample.speed === previous.speed && Math.abs(gap) <= speed * UNEVEN_S;
  return { ...next, gap, fade: uneven ? UNEVEN_FADE_S : FADE_S };
}

export function drawnAt(glide: Glide, now: number): number {
  // The time of a video frame can lie before the last report. The line goes
  // both ways, so that frame is not drawn too far.
  const along = Math.min((now - glide.at) / 1000, HOLD_S);
  const left = glide.gap * Math.exp(-Math.max(0, now - glide.since) / 1000 / glide.fade);
  return placed(glide.position + glide.speed * along + left, glide);
}

/** In a loop, the way over its end can be the short one. */
function shortest(gap: number, { loopStart, loopEnd }: Motion): number {
  if (loopStart == null || loopEnd == null || loopEnd <= loopStart) return gap;
  const span = loopEnd - loopStart;
  return gap - span * Math.round(gap / span);
}

function placed(frame: number, bounds: Pick<Motion, "loopStart" | "loopEnd" | "duration">): number {
  const start = bounds.loopStart;
  const end = bounds.loopEnd;
  if (start != null && end != null && end > start) {
    const span = end - start;
    let into = (frame - start) % span;
    if (into < 0) into += span;
    frame = start + into;
  }
  if (bounds.duration > 0) return Math.min(Math.max(frame, 0), bounds.duration);
  return Math.max(frame, 0);
}

/** How long the quickest message of a stretch counts. */
const STRETCH_MS = 5_000;

/**
 * The host's clock, read on the page's. Messages take a varying time to get
 * here. The quickest of the last seconds is the best measure of how far the
 * two clocks are apart.
 */
export class HostClock {
  private quickest = Infinity;
  private before = Infinity;
  private began = -Infinity;
  private last = -Infinity;

  /** The page's time for `at`, from a message that left at `sent` and is here at `now`. */
  local(at: number, sent: number, now: number): number {
    // A host that started again counts from zero.
    if (sent < this.last) this.quickest = this.before = Infinity;
    this.last = sent;
    if (now - this.began > STRETCH_MS) {
      this.before = this.quickest;
      this.quickest = Infinity;
      this.began = now;
    }
    this.quickest = Math.min(this.quickest, now - sent);
    return at + Math.min(this.quickest, this.before);
  }
}
