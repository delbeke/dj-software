/** The tempo the deck plays at, from the analysed BPM and the tempo fader. */
export function heardBpm(bpm: number | null, tempo: number): number | null {
  if (bpm == null || !Number.isFinite(bpm) || !Number.isFinite(tempo)) return null;
  return bpm * tempo;
}

/** The fader as a signed percentage with two decimals: `+1.25%`, `−0.50%`, `0.00%`. */
export function tempoPercent(tempo: number): string {
  if (!Number.isFinite(tempo)) return "0.00%";
  const percent = (tempo - 1) * 100;
  const shown = percent.toFixed(2);
  if (shown === "0.00" || shown === "-0.00") return "0.00%";
  return percent > 0 ? `+${shown}%` : `−${shown.slice(1)}%`;
}
