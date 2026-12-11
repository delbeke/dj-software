// Live messages arrive in bursts. Drawing the latest position on its own
// makes the waveform jump. The drawn frame keeps moving at the last speed,
// and a small disagreement is spread out so the picture catches up.

/** Guessing further than this without a message holds the playhead. */
const HOLD_S = 0.1;
/** A small gap closes over this long. */
const EASE_S = 0.05;
/** A wider gap is a seek, a cue, or a new track, and lands at once. */
const SNAP_S = 0.1;

export type Motion = {
  position: number;
  speed: number;
  receivedAt: number;
  loopStart: number | null;
  loopEnd: number | null;
  duration: number;
};

export type Glide = {
  drawn: number;
  residual: number;
  speed: number;
  at: number;
  receivedAt: number;
  loopStart: number | null;
  loopEnd: number | null;
  duration: number;
};

export function follow(previous: Glide | null, sample: Motion): Glide {
  if (previous == null || sample.receivedAt < previous.receivedAt) return hold(sample);
  const advanced = advance(previous, sample.receivedAt);
  const shown = placed(advanced.drawn, sample);
  const delta = sample.position - shown;
  const reach = Math.max(Math.abs(sample.speed), Math.abs(previous.speed)) * SNAP_S;
  if (!Number.isFinite(delta) || Math.abs(delta) > Math.max(reach, 1)) return hold(sample);
  return {
    drawn: shown,
    residual: delta,
    speed: sample.speed,
    at: sample.receivedAt,
    receivedAt: sample.receivedAt,
    loopStart: sample.loopStart,
    loopEnd: sample.loopEnd,
    duration: sample.duration,
  };
}

export function drawnAt(glide: Glide, now: number): number {
  return placed(advance(glide, now).drawn, glide);
}

function hold(sample: Motion): Glide {
  return {
    drawn: placed(sample.position, sample),
    residual: 0,
    speed: sample.speed,
    at: sample.receivedAt,
    receivedAt: sample.receivedAt,
    loopStart: sample.loopStart,
    loopEnd: sample.loopEnd,
    duration: sample.duration,
  };
}

function advance(glide: Glide, now: number): { drawn: number } {
  const end = Math.min(Math.max(now, glide.at), glide.receivedAt + HOLD_S * 1000);
  const dt = (end - glide.at) / 1000;
  if (dt <= 0) return { drawn: glide.drawn };
  const applied = glide.residual * (1 - Math.exp(-dt / EASE_S));
  return { drawn: glide.drawn + glide.speed * dt + applied };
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
