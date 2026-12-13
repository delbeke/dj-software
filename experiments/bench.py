"""Score the beat grid, tempo, and key against labelled audio.

Usage, from the repository root:

    experiments/.venv/Scripts/python experiments/bench.py ballroom
    experiments/.venv/Scripts/python experiments/bench.py library C:/Users/Pieter/Music/Beatport
    ... --method librosa      (the reference, instead of ours)

`ours` runs the shipped analyser through `cargo run --release --example
bench`, so a run scores the code in the working tree. `librosa` is the
reference implementation of Ellis 2007 on a log-mel onset envelope.

ballroom: 698 thirty-second excerpts with hand-labelled beats (Gouyon et al.
2006, beats by Krebs, Böck and Widmer 2013). Scores where the beats fall.
library: a music folder whose files carry TBPM and TKEY tags. Scores tempo
and key only; the tags say nothing about where the beat is.

Each run writes experiments/results/<dataset>-<method>.json for comparing
one change against the last.
"""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
from concurrent.futures import ProcessPoolExecutor
from pathlib import Path

import mir_eval
import numpy as np

ROOT = Path(__file__).resolve().parent.parent
DATA = ROOT / "experiments" / "data"
RESULTS = ROOT / "experiments" / "results"

NOTES = {"C": 0, "C#": 1, "Db": 1, "D": 2, "D#": 3, "Eb": 3, "E": 4, "F": 5, "F#": 6,
         "Gb": 6, "G": 7, "G#": 8, "Ab": 8, "A": 9, "A#": 10, "Bb": 10, "B": 11}
NAMES = ["C", "Db", "D", "Eb", "E", "F", "F#", "G", "Ab", "A", "Bb", "B"]


# ---------------------------------------------------------------- datasets

def ballroom() -> list[dict]:
    audio = DATA / "BallroomData"
    labels = DATA / "ballroom-annotations"
    items = []
    for wav in sorted(audio.rglob("*.wav")):
        beats_file = labels / (wav.stem + ".beats")
        if not beats_file.exists():
            continue
        rows = [line.split() for line in beats_file.read_text().splitlines() if line.strip()]
        items.append({
            "path": str(wav),
            "group": wav.parent.name,
            "beats": [float(row[0]) for row in rows],
        })
    return items


def id3_text(data: bytes, frame: bytes) -> str | None:
    """The text of one ID3v2.3/2.4 text frame, enough for TBPM and TKEY."""
    at = data.find(frame)
    if at < 0:
        return None
    size = int.from_bytes(data[at + 4:at + 8], "big")
    body = data[at + 10:at + 10 + size]
    if not body:
        return None
    encoding, text = body[0], body[1:]
    codec = {0: "latin-1", 1: "utf-16", 2: "utf-16-be", 3: "utf-8"}.get(encoding, "latin-1")
    return text.decode(codec, "ignore").strip("\x00").strip() or None


def library(folder: str) -> list[dict]:
    items = []
    for path in sorted(Path(folder).rglob("*.mp3")):
        head = path.open("rb").read(400_000)
        bpm, key = id3_text(head, b"TBPM"), id3_text(head, b"TKEY")
        try:
            bpm = float(bpm) if bpm else None
        except ValueError:
            bpm = None
        key = tag_key(key)
        if bpm is None and key is None:
            continue
        items.append({"path": str(path), "group": "library", "bpm": bpm, "key": key})
    return items


def tag_key(text: str | None) -> str | None:
    """A tag such as 'Am', 'A min', 'F#m' or 'Ebmaj' as mir_eval's 'A minor'."""
    if not text:
        return None
    text = text.strip().replace("♯", "#").replace("♭", "b")
    lower = text.lower()
    minor = lower.endswith(("min", "minor", "m"))
    root = text
    for suffix in ("minor", "major", "min", "maj", "m"):
        if lower.endswith(suffix):
            root = text[: -len(suffix)]
            break
    root = root.strip()
    if root not in NOTES:
        return None
    return f"{NAMES[NOTES[root]]} {'minor' if minor else 'major'}"


def our_key(name: str) -> str | None:
    if name in ("-", ""):
        return None
    minor = name.endswith("m")
    root = name[:-1] if minor else name
    return f"{NAMES[NOTES[root]]} {'minor' if minor else 'major'}" if root in NOTES else None


# ---------------------------------------------------------------- methods

def run_ours(items: list[dict]) -> dict[str, dict]:
    build = subprocess.run(
        ["cargo", "build", "--release", "-q", "-p", "dj-host", "--example", "bench"],
        cwd=ROOT, env={**os.environ, "CARGO_TARGET_DIR": str(ROOT / "target" / "agent")},
    )
    if build.returncode != 0:
        sys.exit("cargo build failed")
    exe = ROOT / "target" / "agent" / "release" / "examples" / "bench.exe"
    if not exe.exists():
        exe = exe.with_suffix("")
    paths = "\n".join(item["path"] for item in items) + "\n"
    done = subprocess.run([str(exe)], input=paths, capture_output=True, text=True,
                          encoding="utf-8", check=True)
    out = {}
    for line in done.stdout.splitlines():
        path, bpm, first, key, seconds = line.split("\t")
        out[path] = {
            "bpm": None if bpm == "-" else float(bpm),
            "first": None if first == "-" else float(first),
            "key": our_key(key),
            "seconds": float(seconds),
        }
    return out


def librosa_one(path: str) -> tuple[str, dict]:
    import librosa

    sr = 22050
    if path.lower().endswith(".wav"):
        y, _ = librosa.load(path, sr=sr, mono=True)
    else:
        # libsndfile's MP3 reader crashes on some ID3 comment frames.
        raw = subprocess.run(["ffmpeg", "-v", "error", "-i", path, "-ac", "1", "-ar", str(sr),
                              "-f", "f32le", "-"], capture_output=True, check=True).stdout
        y = np.frombuffer(raw, dtype="<f4").copy()
    tempo, beats = librosa.beat.beat_track(y=y, sr=sr, units="time")
    chroma = librosa.feature.chroma_cqt(y=y, sr=sr).mean(axis=1)
    return path, {
        "bpm": float(np.atleast_1d(tempo)[0]),
        "beats": [float(b) for b in beats],
        "key": profile_key(chroma),
        "seconds": len(y) / sr,
    }


def profile_key(chroma: np.ndarray) -> str:
    """Krumhansl–Kessler on a mean chroma, the textbook baseline."""
    major = np.array([6.35, 2.23, 3.48, 2.33, 4.38, 4.09, 2.52, 5.19, 2.39, 3.66, 2.29, 2.88])
    minor = np.array([6.33, 2.68, 3.52, 5.38, 2.60, 3.53, 2.54, 4.75, 3.98, 2.69, 3.34, 3.17])
    best = max(
        (np.corrcoef(np.roll(chroma, -tonic), profile)[0, 1], tonic, mode)
        for tonic in range(12)
        for mode, profile in (("major", major), ("minor", minor))
    )
    return f"{NAMES[best[1]]} {best[2]}"


def run_librosa(items: list[dict]) -> dict[str, dict]:
    with ProcessPoolExecutor() as pool:
        return dict(pool.map(librosa_one, [item["path"] for item in items], chunksize=4))


# ---------------------------------------------------------------- scoring

def grid_beats(result: dict) -> np.ndarray:
    """Every beat of a fixed grid inside the file, before the first beat too,
    the way the screen draws it."""
    if result.get("beats") is not None:
        return np.array(result["beats"])
    if result["bpm"] is None or result["first"] is None:
        return np.array([])
    period = 60.0 / result["bpm"]
    start = result["first"] - np.floor(result["first"] / period) * period
    return np.arange(start, result["seconds"], period)


def tempo_scores(estimate: float | None, truth: float) -> tuple[bool, bool]:
    """Acc1: within 4%. Acc2: also at 1/3, 1/2, 2 or 3 times (Gouyon 2006)."""
    if not estimate:
        return False, False
    def close(value):
        return abs(value - truth) <= 0.04 * truth
    return close(estimate), any(close(estimate * f) for f in (1, 2, 3, 1 / 2, 1 / 3))


def signed_offsets(estimated: np.ndarray, reference: np.ndarray, window=0.12) -> list[float]:
    """Estimated minus labelled time, for each label with a beat near it.
    A positive median is a grid that sits late."""
    if len(estimated) == 0:
        return []
    out = []
    for beat in reference:
        nearest = estimated[np.argmin(np.abs(estimated - beat))]
        if abs(nearest - beat) <= window:
            out.append(nearest - beat)
    return out


def score(items: list[dict], results: dict[str, dict], dataset: str) -> dict:
    groups: dict[str, dict[str, list]] = {}
    for item in items:
        result = results.get(item["path"])
        group = groups.setdefault(item["group"], {k: [] for k in
                                  ("f", "acc1", "acc2", "offset", "first", "key", "tempo_n")})
        if result is None:
            continue
        if "beats" in item:
            reference = np.array(item["beats"])
            estimated = grid_beats(result)
            group["f"].append(mir_eval.beat.f_measure(
                mir_eval.beat.trim_beats(reference), mir_eval.beat.trim_beats(estimated)))
            group["offset"].extend(signed_offsets(estimated, reference))
            truth_bpm = 60.0 / np.median(np.diff(reference))
            a1, a2 = tempo_scores(result["bpm"], truth_bpm)
            group["acc1"].append(a1)
            group["acc2"].append(a2)
            first = result.get("first")
            if first is None and result.get("beats"):
                first = result["beats"][0]
            if first is not None:
                group["first"].append(first - reference[0])
        if item.get("bpm"):
            a1, a2 = tempo_scores(result["bpm"], item["bpm"])
            group["acc1"].append(a1)
            group["acc2"].append(a2)
        if item.get("key") and result.get("key"):
            group["key"].append(mir_eval.key.weighted_score(item["key"], result["key"]))

    def summary(values: dict[str, list]) -> dict:
        def mean(xs):
            return round(float(np.mean(xs)), 3) if xs else None
        def ms(xs):
            return round(float(np.median(xs)) * 1000, 1) if xs else None
        first = values["first"]
        return {
            "files": max(len(values["acc1"]), len(values["key"])),
            "beat_f": mean(values["f"]),
            "median_offset_ms": ms(values["offset"]),
            "first_beat_within_70ms": mean([abs(x) <= 0.07 for x in first]),
            "first_beat_median_ms": ms(first),
            "tempo_acc1": mean(values["acc1"]),
            "tempo_acc2": mean(values["acc2"]),
            "key_weighted": mean(values["key"]),
            "key_exact": mean([x == 1.0 for x in values["key"]]),
        }

    everything = {k: sum((g[k] for g in groups.values()), []) for k in
                  ("f", "acc1", "acc2", "offset", "first", "key", "tempo_n")}
    report = {"all": summary(everything)}
    if len(groups) > 1:
        report.update({name: summary(g) for name, g in sorted(groups.items())})
    return report


def show(report: dict, title: str) -> None:
    columns = [("files", "files"), ("beat_f", "beat F"), ("median_offset_ms", "offset ms"),
               ("first_beat_within_70ms", "1st<70ms"), ("first_beat_median_ms", "1st ms"),
               ("tempo_acc1", "acc1"), ("tempo_acc2", "acc2"),
               ("key_weighted", "key w"), ("key_exact", "key =")]
    print(f"\n{title}")
    print(f"{'':22s}" + "".join(f"{label:>10s}" for _, label in columns))
    for name, row in report.items():
        cells = "".join(f"{'-' if row[k] is None else row[k]:>10}" for k, _ in columns)
        print(f"{name[:22]:22s}{cells}")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("dataset", choices=["ballroom", "library"])
    parser.add_argument("folder", nargs="?", help="music folder for the library dataset")
    parser.add_argument("--method", choices=["ours", "librosa"], default="ours")
    args = parser.parse_args()

    if args.dataset == "ballroom":
        items = ballroom()
    else:
        if not args.folder:
            sys.exit("library needs a folder")
        items = library(args.folder)
    if not items:
        sys.exit(f"no labelled files for {args.dataset}; see experiments/README.md")

    results = run_ours(items) if args.method == "ours" else run_librosa(items)
    report = score(items, results, args.dataset)
    show(report, f"{args.dataset}, {args.method}, {len(items)} files")
    RESULTS.mkdir(parents=True, exist_ok=True)
    (RESULTS / f"{args.dataset}-{args.method}.json").write_text(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
