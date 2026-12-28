"""Learn what a beat looks like from the grids prepared in rekordbox.

Usage, from the repository root:

    experiments/.venv/Scripts/python experiments/beat_template.py

The analyser folds a track onto one beat in 24 frequency bands and compares
that pattern with a template at every place in the beat. This writes the
template, crates/analyser/src/beat_template.rs. It is a softmax regression:
one weight per place, band, and measure, the same weights for every place, so
the only thing it can learn is what sits where around a beat.

The labels are the tracks in experiments/data/rekordbox.xml whose grid keeps
one tempo and whose tempo we agree with. The score printed first is on tracks
the template did not see: five parts, with every version of a song in the
same part. The template written is learned from all of them.
"""

from __future__ import annotations

import hashlib
import os
import re
import subprocess
import sys
import xml.etree.ElementTree as ET
from pathlib import Path
from urllib.parse import unquote

import numpy as np

ROOT = Path(__file__).resolve().parent.parent
XML = ROOT / "experiments" / "data" / "rekordbox.xml"
OUT = ROOT / "crates" / "analyser" / "src" / "beat_template.rs"
BINS, COLUMNS = 24, 48
PARTS = 5


def steady_grid(track) -> tuple[float, float] | None:
    """Seconds per beat and the time of a beat, when one tempo stays within
    40 ms of every beat of the prepared grid."""
    tempos = [(float(t.get("Inizio")), float(t.get("Bpm"))) for t in track.findall("TEMPO")]
    if not tempos:
        return None
    stops = [start for start, _ in tempos[1:]] + [float(track.get("TotalTime", "0")) + 1.0]
    beats = np.concatenate([np.arange(start, stop - 0.01, 60.0 / bpm)
                            for (start, bpm), stop in zip(tempos, stops)])
    if len(beats) < 32:
        return None
    number = np.concatenate([[0], np.cumsum(np.maximum(1, np.round(
        np.diff(beats) / np.median(np.diff(beats)))))])
    period, first = np.polyfit(number, beats, 1)
    return (period, first) if np.abs(beats - period * number - first).max() <= 0.04 else None


def labelled() -> dict[str, dict]:
    """Path to grid and part, one path per song file."""
    items, seen = {}, set()
    for track in ET.parse(XML).getroot().find("COLLECTION"):
        path = Path(unquote(track.get("Location", "")).removeprefix("file://localhost/"))
        grid = steady_grid(track)
        if grid is None or not path.exists():
            continue
        same = (path.name.lower(), path.stat().st_size)
        if same in seen:
            continue
        seen.add(same)
        title = track.get("Name", "").lower()
        song = re.sub(r"[^a-z0-9]", "", re.sub(r"[(\[].*?[)\]]", "", title)) or title
        items[str(path)] = {"grid": grid,
                            "part": int(hashlib.md5(song.encode()).hexdigest(), 16) % PARTS}
    return items


def folded(paths: list[str]) -> dict[str, tuple]:
    target = ROOT / "target" / "agent"
    build = subprocess.run(
        ["cargo", "build", "--release", "-q", "-p", "dj-host", "--example", "beat_patterns"],
        cwd=ROOT, env={**os.environ, "CARGO_TARGET_DIR": str(target)})
    if build.returncode != 0:
        sys.exit("cargo build failed")
    # Each file also uses a few threads of its own.
    workers = max(1, (os.cpu_count() or 4) // 2)
    done = subprocess.run([str(target / "release" / "examples" / "beat_patterns"), str(workers)],
                          input="\n".join(paths) + "\n", capture_output=True, text=True,
                          encoding="utf-8", check=True)
    out = {}
    for line in done.stdout.splitlines():
        path, bpm, first, seconds, pattern = line.split("\t")
        out[path] = (float(bpm), float(first), float(seconds),
                     np.array(pattern.split(), dtype=np.float32).reshape(BINS, COLUMNS))
    return out


def seen_from_every_place(patterns: np.ndarray) -> np.ndarray:
    places = (np.arange(BINS)[:, None] + np.arange(BINS)[None]) % BINS
    return patterns[:, places].reshape(len(patterns), BINS, BINS * COLUMNS)


def learn(patterns: np.ndarray, beats: np.ndarray, epochs=25, rate=3e-3, decay=1e-2) -> np.ndarray:
    """Softmax regression with Adam. The label is spread over the places next
    to the beat, because a place is 20 ms and a label is not that exact."""
    seen = seen_from_every_place(patterns)
    away = ((np.arange(BINS)[None] - beats[:, None] * BINS + BINS / 2) % BINS) - BINS / 2
    wanted = np.exp(-0.5 * (away / 0.8) ** 2)
    wanted = (wanted / wanted.sum(1, keepdims=True)).astype(np.float32)
    weights = np.zeros(BINS * COLUMNS, np.float32)
    mean, square, step = np.zeros_like(weights), np.zeros_like(weights), 0
    random = np.random.default_rng(0)
    for epoch in range(epochs):
        order = random.permutation(len(seen))
        now = rate * (0.5 + 0.5 * np.cos(np.pi * epoch / epochs))
        for start in range(0, len(order), 256):
            batch = order[start:start + 256]
            score = seen[batch] @ weights
            share = np.exp(score - score.max(1, keepdims=True))
            share /= share.sum(1, keepdims=True)
            slope = np.einsum("np,npd->d", (share - wanted[batch]) / len(batch), seen[batch])
            step += 1
            mean = 0.9 * mean + 0.1 * slope
            square = 0.999 * square + 0.001 * slope * slope
            weights -= (now * (mean / (1 - 0.9 ** step)) / (np.sqrt(square / (1 - 0.999 ** step)) + 1e-8)
                        + now * decay * weights).astype(np.float32)
    return weights


def main() -> None:
    items = labelled()
    rows = folded(list(items))
    patterns, beats, periods, parts = [], [], [], []
    for path, (bpm, _, seconds, pattern) in rows.items():
        period, first = items[path]["grid"]
        ours = 60.0 / bpm
        # Beats by which the two tempos part between the middle and an end.
        if abs(ours - period) * seconds / 2 / period / ours > 0.12:
            continue
        middle = first + round((seconds / 2 - first) / period) * period
        patterns.append(pattern)
        beats.append(middle / ours % 1)
        periods.append(period)
        parts.append(items[path]["part"])
    patterns, beats = np.stack(patterns), np.array(beats)
    periods, parts = np.array(periods), np.array(parts)
    print(f"{len(items)} files with one tempo in rekordbox, {len(patterns)} at our tempo")

    right = np.zeros(len(patterns), bool)
    for part in range(PARTS):
        held = parts == part
        weights = learn(patterns[~held], beats[~held])
        place = (seen_from_every_place(patterns[held]) @ weights).argmax(1) / BINS
        away = np.abs((place - beats[held] + 0.5) % 1 - 0.5)
        right[held] = (away * periods[held] <= 0.07) & (away <= 0.17)
    print(f"beat within 70 ms on songs it did not see: {right.mean():.3f}")

    weights = learn(patterns, beats)
    lines = [" ".join(f"{value:.3f}," for value in weights[at:at + 12])
             for at in range(0, len(weights), 12)]
    OUT.write_text(
        "//! Written by `experiments/beat_template.py`. Do not edit.\n"
        "//!\n"
        "//! For each place after the beat and each band, low to high, the weight of\n"
        "//! the level and of the rise.\n\n"
        "use crate::beat::PATTERN;\n\n"
        "#[rustfmt::skip]\n"
        "pub(crate) const TEMPLATE: [f32; PATTERN] = [\n    "
        + "\n    ".join(lines) + "\n];\n", encoding="utf-8", newline="\n")
    print(f"wrote {OUT.relative_to(ROOT)}")


if __name__ == "__main__":
    main()
