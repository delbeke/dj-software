"""Score the beat grid, tempo, and key against labelled audio.

Usage, from the repository root:

    experiments/.venv/Scripts/python experiments/bench.py ballroom
    experiments/.venv/Scripts/python experiments/bench.py library C:/Users/Pieter/Music/Beatport
    experiments/.venv/Scripts/python experiments/bench.py rekordbox --playlist DAGDISCO
    ... --method librosa      (the reference, instead of ours)

`ours` runs the shipped analyser through `cargo run --release --example
bench`, so a run scores the code in the working tree. `librosa` is the
reference implementation of Ellis 2007 on a log-mel onset envelope.

ballroom: 698 thirty-second excerpts with hand-labelled beats (Gouyon et al.
2006, beats by Krebs, Böck and Widmer 2013). Scores where the beats fall.
library: a music folder whose files carry TBPM and TKEY tags. Scores tempo
and key only; the tags say nothing about where the beat is.
rekordbox: the tracks of one playlist in a rekordbox XML export, scored
against the grids prepared there. Scores whether our beats fall on theirs,
half a beat away, or elsewhere, and whether bar 1 falls on their downbeat.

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


def rekordbox(xml: Path, playlist: str) -> list[dict]:
    """The tracks of `playlist` with the grid rekordbox keeps for each.

    `playlist` is a name, or a path such as 'Imported Playlists/0_START/DAGDISCO'.
    When more than one playlist has that name, the one nearest the root wins.
    Each TEMPO entry starts a stretch of the grid at `Inizio` seconds, with
    `Battito` the place of that beat in the bar, and runs until the next one.
    """
    import xml.etree.ElementTree as ET
    from urllib.parse import unquote

    root = ET.parse(xml).getroot()
    wanted = [part for part in playlist.split("/") if part]
    found = []

    def walk(node, path):
        for child in node.findall("NODE"):
            here = path + [child.get("Name")]
            if here[-len(wanted):] == wanted and child.get("Type") == "1":
                found.append((len(here), here, child))
            walk(child, here)

    walk(root.find("PLAYLISTS"), [])
    if not found:
        sys.exit(f"no playlist {playlist!r} in {xml}")
    found.sort(key=lambda entry: entry[0])
    if len(found) > 1:
        names = ", ".join(" / ".join(entry[1]) for entry in found)
        print(f"{len(found)} playlists match ({names}); using {' / '.join(found[0][1])}")
    tracks = {track.get("TrackID"): track for track in root.find("COLLECTION")}

    items = []
    for key in found[0][2].findall("TRACK"):
        track = tracks.get(key.get("Key"))
        if track is None:
            continue
        location = unquote(track.get("Location", "")).removeprefix("file://localhost/")
        tempos = [(float(t.get("Inizio")), float(t.get("Bpm")), int(t.get("Battito", "1")))
                  for t in track.findall("TEMPO")]
        if not tempos or not Path(location).exists():
            print(f"skipped, {'no grid' if not tempos else 'missing file'}: {location}")
            continue
        end = float(track.get("TotalTime", "0")) + 1.0
        beats, places = [], []
        for index, (start, bpm, place) in enumerate(tempos):
            stop = tempos[index + 1][0] if index + 1 < len(tempos) else end
            # A hair under the next entry, so its own first beat is not doubled.
            times = np.arange(start, stop - 0.01, 60.0 / bpm)
            beats.extend(times)
            places.extend((place - 1 + n) % 4 for n in range(len(times)))
        items.append({
            "path": location,
            "group": Path(location).suffix.lower().lstrip("."),
            "grid": np.array(beats),
            "bar_place": np.array(places),
            "bpm": tempos[0][1],
            "stretches": len(tempos),
        })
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


def compare_grid(item: dict, result: dict, window=0.07) -> dict:
    """How our beats sit on a prepared grid.

    Each of our beats is measured from the nearest of theirs, in parts of
    their beat. Within `window` of their beat is on the beat, within `window`
    of the point halfway between two of theirs is half a beat off. The bar is
    compared on the beats that are on: how many beats our bar 1 sits after
    their downbeat, 0 when the bars agree.
    """
    reference, places = item["grid"], item["bar_place"]
    estimated = grid_beats(result)
    estimated = estimated[(estimated >= reference[0] - 0.25) & (estimated <= reference[-1] + 0.25)]
    row = {"bpm": result.get("bpm"), "verdict": "none", "on": 0.0, "half": 0.0,
           "offset_ms": None, "bar_shift": None}
    if len(estimated) == 0 or len(reference) < 2:
        return row
    at = np.clip(np.searchsorted(reference, estimated), 1, len(reference) - 1)
    nearest = np.where(estimated - reference[at - 1] < reference[at] - estimated, at - 1, at)
    period = np.diff(reference)[np.clip(nearest, 0, len(reference) - 2)]
    off = estimated - reference[nearest]
    on = np.abs(off) <= window
    half = np.abs(np.abs(off) - period / 2) <= window
    row["on"], row["half"] = float(on.mean()), float(half.mean())
    row["verdict"] = "on" if row["on"] >= 0.5 else "half" if row["half"] >= 0.5 else "other"
    if on.any():
        row["offset_ms"] = float(np.median(off[on])) * 1000
        first = result.get("first")
        if first is not None and result.get("bpm"):
            ours = np.round((estimated[on] - first) * result["bpm"] / 60.0).astype(int) % 4
            shifts = np.bincount((ours - places[nearest[on]]) % 4, minlength=4)
            row["bar_shift"] = int(np.argmax(shifts)) if row["verdict"] == "on" else None
    return row


def score_grids(items: list[dict], results: dict[str, dict]) -> dict:
    rows = []
    for item in items:
        result = results.get(item["path"])
        if result is None:
            rows.append({"path": item["path"], "group": item["group"], "verdict": "undecoded"})
            continue
        row = compare_grid(item, result)
        row.update(path=item["path"], group=item["group"], reference_bpm=item["bpm"],
                   stretches=item["stretches"])
        rows.append(row)

    def summary(group: list[dict]) -> dict:
        scored = [row for row in group if row["verdict"] != "undecoded"]
        on = [row for row in scored if row["verdict"] == "on"]
        share = lambda xs: round(len(xs) / len(scored), 3) if scored else None
        offsets = [row["offset_ms"] for row in on if row["offset_ms"] is not None]
        tempo = [tempo_scores(row["bpm"], row["reference_bpm"])[0] for row in scored]
        return {
            "files": len(scored),
            "undecoded": len(group) - len(scored),
            "on_beat": share(on),
            "half_beat": share([row for row in scored if row["verdict"] == "half"]),
            "other": share([row for row in scored if row["verdict"] == "other"]),
            "no_grid": share([row for row in scored if row["verdict"] == "none"]),
            "bar_1_agrees": round(sum(row["bar_shift"] == 0 for row in on) / len(on), 3) if on else None,
            "median_offset_ms": round(float(np.median(offsets)), 1) if offsets else None,
            "tempo_acc1": round(float(np.mean(tempo)), 3) if tempo else None,
        }

    groups: dict[str, list[dict]] = {}
    for row in rows:
        groups.setdefault(row["group"], []).append(row)
    report = {"all": summary(rows)}
    if len(groups) > 1:
        report.update({name: summary(group) for name, group in sorted(groups.items())})
    return {"summary": report, "files": rows}


def show_grids(report: dict, title: str) -> None:
    print(f"\n{title}")
    print(f"{'file':44s}{'theirs':>8s}{'ours':>9s}  {'verdict':9s}{'on':>6s}{'half':>6s}"
          f"{'off ms':>8s}{'bar':>5s}{'parts':>6s}")
    for row in report["files"]:
        name = Path(row["path"]).name[:43]
        if row["verdict"] == "undecoded":
            print(f"{name:44s}{'':17s}  undecoded")
            continue
        ours = "-" if row["bpm"] is None else f"{row['bpm']:.2f}"
        offset = "-" if row["offset_ms"] is None else f"{row['offset_ms']:+.0f}"
        bar = "-" if row["bar_shift"] is None else f"+{row['bar_shift']}"
        print(f"{name:44s}{row['reference_bpm']:8.2f}{ours:>9s}  {row['verdict']:9s}"
              f"{row['on']:6.2f}{row['half']:6.2f}{offset:>8s}{bar:>5s}{row['stretches']:6d}")
    columns = ["files", "undecoded", "on_beat", "half_beat", "other", "no_grid", "bar_1_agrees",
               "median_offset_ms", "tempo_acc1"]
    labels = ["files", "undecoded", "on beat", "half", "other", "no grid", "bar 1 =", "offset ms", "acc1"]
    print(f"\n{'':10s}" + "".join(f"{label:>11s}" for label in labels))
    for name, summary in report["summary"].items():
        print(f"{name[:10]:10s}" + "".join(
            f"{'-' if summary[k] is None else summary[k]:>11}" for k in columns))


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
    parser.add_argument("dataset", choices=["ballroom", "library", "rekordbox"])
    parser.add_argument("folder", nargs="?",
                        help="music folder for library; XML export for rekordbox "
                             "(experiments/data/rekordbox.xml when left off)")
    parser.add_argument("--playlist", help="rekordbox playlist, a name or a path of names")
    parser.add_argument("--method", choices=["ours", "librosa"], default="ours")
    args = parser.parse_args()

    if args.dataset == "rekordbox":
        if not args.playlist:
            sys.exit("rekordbox needs --playlist")
        items = rekordbox(Path(args.folder) if args.folder else DATA / "rekordbox.xml", args.playlist)
        results = run_ours(items) if args.method == "ours" else run_librosa(items)
        report = score_grids(items, results)
        show_grids(report, f"rekordbox {args.playlist}, {args.method}, {len(items)} files")
        RESULTS.mkdir(parents=True, exist_ok=True)
        name = "".join(c if c.isalnum() else "-" for c in args.playlist.split("/")[-1].lower())
        (RESULTS / f"rekordbox-{name}-{args.method}.json").write_text(json.dumps(report, indent=2))
        return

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
