"""How well can we find the phrases of a track ourselves?

    experiments/.venv/Scripts/python experiments/phrases.py

The labels are the phrases rekordbox found, which an import from a USB stick
puts in the catalogue. They are a computer's guess too, so a perfect score only
means the same mistakes. The catalogue is only read.

Every track is scored by a model that did not see it, nor another version of
the same song. A cut is a place where one phrase ends and the next starts:

    precision   of the cuts we made, the share rekordbox has as well
    recall      of the cuts rekordbox has, the share we made
    F           both in one number

Three sets of features are compared: the levels the catalogue already has for
the waveform (`bands`), those with the sound of each beat (`+sound`), and those
with its notes as well (`+notes`). The last two need the audio, which is
measured once and kept in experiments/data/phrases.

`blocks` is not trained. It cuts where the bars stop being alike, after Marmoret,
Cohen and Bimbot, "Barwise Music Structure Analysis with the Correlation
Block-Matching Segmentation Algorithm" (2023).

The last part is a rule and not a model: a breakdown is where the kick and the
bass are gone. Nobody labelled those by ear, so its score is only how often a
place starts or ends on a cut of rekordbox, next to what chance gives. The
places it finds are written to experiments/results/breakdowns.txt, to listen to.
"""

from __future__ import annotations

import argparse
import os
import re
import sqlite3
import subprocess
import sys
import time
from concurrent.futures import ProcessPoolExecutor
from pathlib import Path

os.environ.setdefault("OMP_NUM_THREADS", "1")
import numpy as np

ROOT = Path(__file__).resolve().parents[1]
CACHE = ROOT / "experiments" / "data" / "phrases"
RESULTS = ROOT / "experiments" / "results"
RATE = 22_050
HOP = 256
FOLDS = 5
# rekordbox has other names for calm music. These mean about the same.
KIND = {"intro": 0, "up": 1, "verse": 1, "down": 2, "bridge": 2, "chorus": 3, "outro": 4}
NAMES = ["intro", "up, verse", "down, bridge", "chorus", "outro"]
SETS = ["bands", "+sound", "+notes"]
WINDOWS = [1, 4, 8, 16, 32]
LONGEST = 160
JOBS = max(1, (os.cpu_count() or 4) - 2)


def quiet() -> None:
    """Below the music: the app may be playing on this computer."""
    if sys.platform == "win32":
        import ctypes

        kernel = ctypes.windll.kernel32
        kernel.GetCurrentProcess.restype = ctypes.c_void_p
        kernel.SetPriorityClass(ctypes.c_void_p(kernel.GetCurrentProcess()), 0x4000)


# ---- the catalogue ----

def catalogue(db: Path, playlist: str | None = None) -> list[dict]:
    """The tracks with phrases of rekordbox, or those of a playlist, which may have none."""
    uri = f"file:{db.as_posix().replace(' ', '%20')}?mode=ro"
    with sqlite3.connect(uri, uri=True) as store:
        ask = lambda sql, *with_: store.execute(sql, with_).fetchall()
        tracks = []
        rows = ask(
            "SELECT t.id, t.title, t.artist, t.sample_rate, g.bpm, g.origin_frame, w.peaks FROM tracks t"
            " JOIN grids g ON g.track_id = t.id AND g.mode = 'fixed' JOIN waveforms w ON w.track_id = t.id"
            " WHERE t.id IN (" + ("SELECT track_id FROM phrases" if playlist is None else
                               "SELECT x.track_id FROM playlist_tracks x JOIN playlists p ON p.id = x.playlist_id WHERE p.name = ?")
            + ") ORDER BY t.id", *([] if playlist is None else [playlist])
        )
        for id_, title, artist, rate, bpm, origin, picture in rows:
            files = [
                Path(root) / name
                for root, name in ask(
                    "SELECT r.path, l.relative_path FROM locations l JOIN roots r ON r.id = l.root_id"
                    " WHERE l.track_id = ?", id_)
            ]
            file = next((file for file in files if file.is_file()), None)
            if file is None:
                continue
            phrases = ask("SELECT start_frame, end_frame, kind FROM phrases WHERE track_id = ? ORDER BY 1", id_)
            beat = 60.0 / bpm
            first = (origin / rate) % beat
            slices = np.frombuffer(picture, np.uint8, offset=12).reshape(-1, 5) / 255.0
            # A band is stored as the square root of its level.
            levels = np.c_[slices[:, 1], slices[:, 2:] ** 2]
            # A slice is a whole number of samples, so at 44.1 kHz there are not 200 a
            # second but 200.45. That is half a second by the end of a track.
            slices = rate / (rate // 200)
            count = int((len(levels) / slices - first) / beat)
            if count < 64:
                continue
            in_beats = lambda frame: (frame / rate - first) / beat
            tracks.append({
                "id": id_, "title": title, "artist": artist, "file": str(file), "beat": beat, "first": first,
                "count": count, "bar": round((origin / rate - first) / beat) % 4, "levels": levels, "slices": slices,
                "cuts": np.array([in_beats(start) for start, _, _ in phrases[1:]]),
                "phrases": [(in_beats(start), in_beats(end), KIND[kind]) for start, end, kind in phrases],
                # Another mix of a song in the training set would be a peek at the answer.
                "song": re.sub(r"[\(\[].*|\s-\s.*|\W", "", title.lower()) or str(id_),
            })
    return tracks


# ---- what each beat sounds like ----

def decode(file: str, rate: int, channels: int, kind: str) -> bytes:
    """The sound from ffmpeg, starting where our own decoder starts.

    An encoder puts 25 to 48 ms of silence before the music. ffmpeg leaves that
    out and our decoder does not, and the grid is counted from ours."""
    keep = ["-flags2", "+skip_manual"] + (["-ignore_editlist", "1"] if file.lower().endswith((".m4a", ".mp4")) else [])
    return subprocess.run(["ffmpeg", "-v", "error", *keep, "-i", file, "-map", "0:a:0", "-ac", str(channels), "-ar", str(rate), "-f", kind, "-"],
                          capture_output=True, check=True).stdout


def per_beat(values: np.ndarray, per_second: float, track: dict) -> np.ndarray:
    """The mean of each beat."""
    edges = np.round((track["first"] + np.arange(track["count"] + 1) * track["beat"]) * per_second).astype(int)
    edges = np.clip(edges, 0, len(values))
    total = np.r_[np.zeros((1, values.shape[1])), np.cumsum(values, 0)]
    return (total[edges[1:]] - total[edges[:-1]]) / np.maximum(np.diff(edges), 1)[:, None]


def listen(track: dict) -> dict:
    """Sound, notes, and kick of every beat, from the audio."""
    kept = CACHE / f"{track['id']}-{track['count']}-{track['first']:.4f}.npz"
    if kept.is_file():
        return dict(np.load(kept))
    quiet()
    import librosa

    audio = np.frombuffer(decode(track["file"], RATE, 1, "f32le"), np.float32)
    power = np.abs(librosa.stft(audio, n_fft=1024, hop_length=HOP)) ** 2
    mel = librosa.power_to_db(librosa.feature.melspectrogram(S=power, sr=RATE, n_mels=40), top_db=80).T
    rise = np.maximum(np.diff(mel, axis=0, prepend=mel[:1]), 0)
    long = np.abs(librosa.stft(audio, n_fft=8192, hop_length=HOP * 4))
    chroma = librosa.feature.chroma_stft(S=long ** 2, sr=RATE, n_fft=8192, tuning=0.0).T
    # The attack of the kick: how much the lows rise around the beat, against
    # how loud the lows of this track get.
    low = np.sqrt(power[2:7].sum(0))
    lift = np.maximum(low[4:] - low[:-4], 0)
    at = ((track["first"] + np.arange(track["count"]) * track["beat"]) * RATE / HOP).astype(int)
    kick = np.array([lift[max(0, i - 6):i + 8].max(initial=0) for i in at])
    found = {
        "mel": per_beat(mel, RATE / HOP, track), "rise": per_beat(rise, RATE / HOP, track),
        "chroma": per_beat(chroma, RATE / HOP / 4, track), "kick": kick,
    }
    CACHE.mkdir(parents=True, exist_ok=True)
    np.savez(kept, **found)
    return found


def around(values: np.ndarray, width: int) -> tuple[np.ndarray, np.ndarray]:
    """The mean of the beats before and after each beat."""
    count = len(values)
    total = np.r_[np.zeros((1, values.shape[1])), np.cumsum(values, 0)]
    at = np.arange(count)
    low, high = np.maximum(at - width, 0), np.minimum(at + width, count)
    before = (total[at] - total[low]) / np.maximum(at - low, 1)[:, None]
    return before, (total[high] - total[at]) / np.maximum(high - at, 1)[:, None]


def novelty(values: np.ndarray, width: int) -> np.ndarray:
    """How much the beats after a place differ from those before it, against how
    much they differ among themselves (Foote's checkerboard)."""
    unit = values / np.maximum(np.linalg.norm(values, axis=1, keepdims=True), 1e-9)
    alike = np.pad(unit @ unit.T, width)
    sign = np.sign(np.arange(-width, width) + 0.5)
    taper = np.exp(-0.5 * (np.arange(-width, width) / (width / 2)) ** 2)
    kernel = np.outer(sign * taper, sign * taper)
    return np.array([(alike[i:i + 2 * width, i:i + 2 * width] * kernel).sum() for i in range(len(values))]) / width


def standing(curve: np.ndarray, reach: int) -> np.ndarray:
    """The share of the neighbours this place is above."""
    padded = np.pad(curve, reach, constant_values=-np.inf)
    windows = np.lib.stride_tricks.sliding_window_view(padded, 2 * reach + 1)
    return (windows <= curve[:, None]).mean(1)


def in_step(curve: np.ndarray, every: int) -> np.ndarray:
    """How strong the places a whole number of `every` beats away are, over the
    track. Phrases mostly start 32 beats apart, so their places add up."""
    phase = np.arange(len(curve)) % every
    strength = np.bincount(phase, np.maximum(curve, 0), every) / np.maximum(np.bincount(phase, minlength=every), 1)
    return standing(np.tile(strength, 3), every // 2)[every:2 * every][phase]


def curves(values: np.ndarray) -> list[np.ndarray]:
    out = []
    for width in (8, 16, 32):
        curve = novelty(values, width)
        out += [curve, standing(curve, 4), standing(curve, 16), in_step(curve, 16), in_step(curve, 32)]
    return out


def features(track: dict) -> dict:
    heard = listen(track)
    quiet()
    count, at = track["count"], np.arange(track["count"])
    levels = per_beat(track["levels"], track["slices"], track)
    levels = levels / np.maximum(np.percentile(levels, 90, axis=0), 1e-4)
    kick = heard["kick"] / max(np.percentile(heard["kick"], 80), 1e-6)
    mel = (heard["mel"] - heard["mel"].mean(0)) / (heard["mel"].std() + 1e-6)
    rise = heard["rise"] / (heard["rise"].mean() + 1e-6)
    sound = np.c_[mel, rise[:, ::4], kick]
    notes = heard["chroma"] - heard["chroma"].mean(0)

    bands = [(at - track["bar"]) % 4, at / count, at, count - at]
    for width in WINDOWS:
        before, after = around(levels, width)
        bands += [*before.T, *after.T, *(after - before).T]
    bands += curves(levels - levels.mean(0))
    hearing = []
    groups = np.c_[mel[:, :4].mean(1), mel[:, 4:12].mean(1), mel[:, 12:24].mean(1), mel[:, 24:].mean(1),
                   rise[:, :6].mean(1), rise[:, 6:20].mean(1), rise[:, 20:].mean(1), kick]
    for width in WINDOWS:
        before, after = around(groups, width)
        hearing += [*before.T, *after.T, *(after - before).T]
        before, after = around(mel, width)
        hearing.append(np.linalg.norm(after - before, axis=1))
    # A crash on the first beat, and a fill in the bar before.
    before, _ = around(groups, 16)
    hearing += [*(groups - before).T]
    hearing += curves(sound)
    tones = []
    for width in (4, 8, 16, 32):
        before, after = around(notes, width)
        tones.append((before * after).sum(1) / np.maximum(np.linalg.norm(before, axis=1) * np.linalg.norm(after, axis=1), 1e-9))
    tones += curves(notes)
    hits = np.zeros(count, int)
    for cut in track["cuts"]:
        if 0 <= round(cut) < count:
            hits[round(cut)] = 1
    track = {key: value for key, value in track.items() if key != "levels"}
    sets = [np.array(bands).T, np.array(hearing).T, np.array(tones).T]
    return track | {"sets": [part.astype(np.float32) for part in sets], "hits": hits, "kick": kick, "blocks": blocks(track, mel),
                    "bass": levels[:, 1] / max(np.percentile(levels[:, 1], 75), 1e-6),
                    "describe": np.c_[levels, groups].astype(np.float32), "notes": notes.astype(np.float32)}


# ---- blocks, without training ----

def blocks(track: dict, mel: np.ndarray, near: int = 7, regular: float = 0.05) -> np.ndarray:
    """The cuts that leave phrases whose bars are alike. Only bars up to `near`
    apart are compared, and `regular` is how much a length other than 8 bars costs."""
    first = track["bar"]
    count = (track["count"] - first) // 4
    # The beats of a bar stay apart, so a pattern counts and not only its mean.
    bars = mel[first:first + 4 * count].reshape(count, -1)
    bars = bars / np.maximum(np.linalg.norm(bars, axis=1, keepdims=True), 1e-9)
    apart = np.maximum(2 - 2 * bars @ bars.T, 0)
    alike = np.exp(-apart / (2 * np.std(apart[~np.eye(count, dtype=bool)])))
    distance = np.abs(np.subtract.outer(np.arange(count), np.arange(count)))
    total = np.pad(np.where((distance > 0) & (distance <= near), alike, 0), ((1, 0), (1, 0))).cumsum(0).cumsum(1)
    inside = lambda start, end: total[end, end] - total[start, end] - total[end, start] + total[start, start]
    scale = max(inside(start, start + 8) / 8 for start in range(count - 7))
    odd = np.array([0.0 if n == 8 else 0.25 if n % 4 == 0 else 0.5 if n % 2 == 0 else 1.0 for n in range(LONGEST // 4 + 1)])
    best, back = np.full(count + 1, -np.inf), np.zeros(count + 1, int)
    best[0] = 0
    for end in range(1, count + 1):
        start = np.arange(max(0, end - LONGEST // 4), end)
        # The track can start or end in the middle of a phrase.
        trust = np.where((start == 0) | (end == count), 0.3, 1.0)
        value = best[start] + inside(start, end) / (end - start) - scale * regular * odd[end - start] * trust
        back[end] = start[value.argmax()]
        best[end] = value.max()
    cuts, at = [], back[count]
    while at > 0:
        cuts.append(at)
        at = back[at]
    return np.array(cuts[::-1], float) * 4 + first


# ---- cutting and naming ----

def describe(track: dict, start: float, end: float, wide: bool) -> np.ndarray:
    # What lies outside the track is unknown, which the trees can take.
    values = track["describe"] if wide else track["describe"][:, :4]
    count = track["count"]
    start = int(np.clip(round(start), 0, count - 1))
    end = int(np.clip(round(end), start + 1, count))

    def mean(low, high):
        low, high = max(low, 0), min(high, count)
        return values[low:high].mean(0) if high > low else np.full(values.shape[1], np.nan)

    here = mean(start, end)
    rank = (values.mean(0) <= here)
    return np.r_[here, here - mean(start - 16, start), mean(end, end + 16) - here, mean(end - 8, end) - mean(start, start + 8),
                 here - values.mean(0), rank, start / count, end / count, start, count - end, end - start]


def fit(tracks: list[dict], used: int):
    from sklearn.ensemble import HistGradientBoostingClassifier as Trees

    seen = np.vstack([np.hstack(track["sets"][:used]) for track in tracks])
    hits = np.concatenate([track["hits"] for track in tracks])
    cutter = Trees(max_iter=180, learning_rate=0.06, max_leaf_nodes=12, min_samples_leaf=40, l2_regularization=2.0,
                   max_features=0.3, random_state=0).fit(seen, hits)
    lengths = np.full(LONGEST + 1, 0.05)
    follows = np.full((5, 5), 0.5)
    for track in tracks:
        kinds = [kind for _, _, kind in track["phrases"]]
        for one, two in zip(kinds, kinds[1:]):
            follows[one, two] += 1
        for start, end, _ in track["phrases"]:
            if 0 < round(end - start) <= LONGEST:
                lengths[round(end - start)] += 1
    lengths = np.log(lengths / lengths.sum())
    spans = [(track, *phrase) for track in tracks for phrase in track["phrases"]]
    namer = Trees(max_iter=120, learning_rate=0.06, max_leaf_nodes=8, min_samples_leaf=15, l2_regularization=2.0,
                  max_features=0.3, random_state=0).fit(
        [describe(track, start, end, used > 1) for track, start, end, _ in spans], [kind for *_, kind in spans])
    return cutter, lengths, namer, np.log(follows / follows.sum(1, keepdims=True))


def chances(model, track: dict, used: int) -> np.ndarray:
    chance = np.clip(model[0].predict_proba(np.hstack(track["sets"][:used]))[:, 1], 1e-5, 1 - 1e-5)
    return np.log(chance / (1 - chance))


def cut(odds: np.ndarray, lengths: np.ndarray, eager: float) -> np.ndarray:
    """The set of cuts that is most likely, with how long phrases usually are."""
    count = len(odds)
    best, back = np.full(count + 1, -np.inf), np.zeros(count + 1, int)
    best[0] = 0
    for end in range(4, count + 1):
        start = np.arange(max(0, end - LONGEST), end - 3)
        # The track can start or end in the middle of a phrase.
        trust = np.where(start == 0, 0.3, 1.0) * (0.3 if end == count else 1.0)
        value = best[start] + lengths[end - start] * trust
        pick = value.argmax()
        best[end] = value[pick] + (odds[end] + eager if end < count else 0)
        back[end] = start[pick]
    cuts, at = [], back[count]
    while at > 0:
        cuts.append(at)
        at = back[at]
    return np.array(cuts[::-1], float)


def hits(ours: np.ndarray, theirs: np.ndarray, reach: float) -> int:
    """Pairs that are close, each used once."""
    count, at = 0, 0
    for cut_ in ours:
        while at < len(theirs) and theirs[at] < cut_ - reach:
            at += 1
        if at < len(theirs) and abs(theirs[at] - cut_) <= reach:
            count, at = count + 1, at + 1
    return count


def rate(pairs: list[tuple], reach: float) -> tuple[float, float, float]:
    found = sum(hits(ours, theirs, reach) for ours, theirs in pairs)
    precision = found / max(1, sum(len(ours) for ours, _ in pairs))
    recall = found / max(1, sum(len(theirs) for _, theirs in pairs))
    return precision, recall, 2 * precision * recall / max(precision + recall, 1e-9)


def name(model, track: dict, cuts: np.ndarray, used: int) -> np.ndarray:
    """A name for each beat: the row of names that is most likely as a whole."""
    edges = [0, *cuts.astype(int), track["count"]]
    chance = np.log(np.clip(model[2].predict_proba(
        [describe(track, start, end, used > 1) for start, end in zip(edges, edges[1:])]), 1e-4, 1))
    best, back = chance[0], []
    for row in chance[1:]:
        ways = best[:, None] + 0.5 * model[3]
        back.append(ways.argmax(0))
        best = ways.max(0) + row
    kinds = [int(best.argmax())]
    for step in back[::-1]:
        kinds.append(int(step[kinds[-1]]))
    out = np.zeros(track["count"], int)
    for start, end, kind in zip(edges, edges[1:], kinds[::-1]):
        out[start:end] = kind
    return out


def truth(track: dict) -> np.ndarray:
    out = np.full(track["count"], -1)
    for start, end, kind in track["phrases"]:
        out[max(0, round(start)):max(0, round(end))] = kind
    return out


TRACKS: list[dict] = []


def start_worker(tracks: list[dict]) -> None:
    quiet()
    TRACKS[:] = tracks


def fold(job: tuple[int, int]) -> list[tuple]:
    used, number = job
    songs = np.random.default_rng(1).permutation(sorted({track["song"] for track in TRACKS}))
    of = {song: index % FOLDS for index, song in enumerate(songs)}
    train = [track for track in TRACKS if of[track["song"]] != number]
    # How eager to cut is chosen on a part of the training tracks.
    aside = [track for track in train if hash_of(track["song"]) % 4 == 0]
    model = fit([track for track in train if hash_of(track["song"]) % 4], used)
    held = [(chances(model, track, used), track["cuts"]) for track in aside]
    eager = max(np.arange(1.0, 5.5, 0.5),
                key=lambda eager: rate([(cut(odds, model[1], eager), cuts) for odds, cuts in held], 4.1)[2])
    model = fit(train, used)
    out = []
    for track in TRACKS:
        if of[track["song"]] == number:
            cuts = cut(chances(model, track, used), model[1], eager)
            out.append((track["id"], cuts, name(model, track, cuts, used)))
    return out


def hash_of(text: str) -> int:
    import zlib

    return zlib.crc32(text.encode())


# ---- the stored picture ----

def picture(track: dict) -> dict:
    """What the rules below need, from the picture the app keeps of a track and
    its grid. No audio is read. crates/analyser/src/parts.rs does the same."""
    levels, rate, count = track["levels"], track["slices"], track["count"]
    beats = per_beat(levels, rate, track)
    beats = beats / np.maximum(np.percentile(beats, 90, axis=0), 1e-4)
    # The attack of the kick: how much the lows rise within 70 ms around the beat.
    low = levels[:, 1]
    low = (low + np.r_[0, low[:-1]]) / 2
    gap = int(round(0.07 * rate))
    lift = np.maximum(low[gap:] - low[:-gap], 0)
    at = (track["first"] + np.arange(count) * track["beat"]) * rate
    kick = np.array([lift[max(0, int(here - 0.07 * rate)):max(1, int(here + 0.093 * rate))].max(initial=0) for here in at])
    # The sound of a bar is its four bands, a quarter of a beat at a time.
    steps = per_beat(np.sqrt(levels), rate * 1.0, track | {"beat": track["beat"] / 4, "count": count * 4})
    steps = (steps - steps.mean(0)) / (steps.std(0) + 1e-6)
    return {key: value for key, value in track.items() if key != "levels"} | {
        "describe": beats, "kick": kick / max(np.percentile(kick, 80), 1e-6),
        "bass": beats[:, 1] / max(np.percentile(beats[:, 1], 75), 1e-6), "blocks": blocks(track, steps.reshape(count, -1)),
    }


# ---- the kick ----

def breakdowns(track: dict, kick: float = 0.35, bass: float = 0.45, shortest: int = 8) -> list[tuple[int, int]]:
    """Where the kick and the bass are gone for two bars or more, between the
    first and the last beat that has them. The intro and the outro are not
    breakdowns."""
    def smooth(values):
        # One kick in a bar is a fill, not a groove.
        return np.array([np.median(values[max(0, i - 2):i + 3]) for i in range(len(values))])

    gone = (smooth(track["kick"]) <= kick) & (smooth(track["bass"]) <= bass)
    there = np.flatnonzero(~gone)
    if len(there) < len(gone) * 0.25:
        return []
    edges = np.flatnonzero(np.diff(np.r_[0, gone.astype(int), 0]))
    return [(int(start), int(end)) for start, end in zip(edges[::2], edges[1::2])
            if end - start >= shortest and start > there[0] and end <= there[-1]]


def kick_breaks(track: dict, kick: float = 0.7, bass: float = 0.7, shortest: int = 4) -> list[tuple[int, int]]:
    """Where the kick is away and the bass is not full, read from the beats and
    not from the cuts. The limits were chosen on the 14 tracks marked from nothing."""
    smooth = lambda values: np.array([np.median(values[max(0, i - 1):i + 2]) for i in range(len(values))])
    gone = (smooth(track["kick"]) <= kick) & (smooth(track["bass"]) <= bass)
    edges = np.flatnonzero(np.diff(np.r_[0, gone.astype(int), 0]))
    spans = []
    for start, end in zip(edges[::2], edges[1::2]):
        # One or two kicks do not end a breakdown.
        if spans and start - spans[-1][1] <= 2:
            spans[-1][1] = int(end)
        else:
            spans.append([int(start), int(end)])
    return [(start, end) for start, end in spans if end - start >= shortest and start > 0 and end < len(gone) - 1]


def dips(track: dict, drop: float = 0.55) -> list[tuple[int, int]]:
    """Breaks of 1 or 2 bars, the way the eye finds them: the kick or the bass is
    far below what is on both sides. The other one may go on."""
    found, count = [], track["count"]
    for values in (np.minimum(track["kick"], 1.2), np.minimum(track["bass"], 1.2)):
        for length in (4, 8):
            for start in range(4, count - length - 3):
                end = start + length
                inside, before, after = values[start:end], np.median(values[start - 4:start]), np.median(values[end:end + 4])
                side, half = min(before, after), drop / 2
                deep = side - np.median(inside)
                # The step has to be at these beats and not at the ones beside them.
                if (deep >= drop and np.mean(inside < side - half) >= 0.75 and inside[0] < before - half and inside[-1] < after - half
                        and min(values[start - 1], values[end]) > inside.mean() + half):
                    found.append((deep, start, end))
    kept = []
    for _, start, end in sorted(found, reverse=True):
        if all(end <= a or start >= z for a, z in kept):
            kept.append((start, end))
    longer = kick_breaks(track)
    return sorted([span for span in kept if all(span[1] <= a or span[0] >= z for a, z in longer)]
                  + [span for span in longer if span[1] - span[0] <= 8])


def rise(track: dict, start: int, end: int, least: float = 0.1, straight: float = 0.7) -> tuple[int, int] | None:
    """The build-up in a break: flat first, then a straight rise of 4 bars or
    more in the level and the highs. A quiet gap before the kick is left out."""
    count = (end - start) // 4
    if count < 4:
        return None
    first = end - 4 * count
    energy = ((track["describe"][:, 0] + track["describe"][:, 3]) / 2)[first:end].reshape(count, 4).mean(1)
    last = count
    for gap in range(1, 5):
        if count - gap >= 4 and energy[-gap:].max() < energy[-gap - 2:-gap].mean() - 0.12:
            last = count - gap
    best = None
    for at in range(last - 3):
        # It starts a whole number of 4 bars before the kick or the gap.
        if at and (count - at) % 4 and (last - at) % 4:
            continue
        part, bar = energy[at:last], np.arange(last - at)
        slope, base = np.polyfit(bar, part, 1)
        if part.std() < 1e-6 or slope * (len(part) - 1) < least or np.corrcoef(bar, part)[0, 1] < straight:
            continue
        # A lift in only the last two bars announces the change and is no build-up.
        if part[-3] - part[0] < 0.15 * (part[-1] - part[0]):
            continue
        miss = ((part - slope * bar - base) ** 2).sum() + (((energy[:at] - energy[:at].mean()) ** 2).sum() if at else 0)
        if best is None or miss < best[0]:
            best = miss, at
    return None if best is None else (first + 4 * best[1], first + 4 * last)


def full_energy(track: dict, above: float = 0.11, after_rise: float = 0.06) -> list[tuple[int, int, bool]]:
    """The second pass. The first gives the places where something changes. Here
    each block with a kick is compared with the usual one of this track, and has
    to stand out less when a build-up leads into it."""
    breaks, count = kick_breaks(track), track["count"]
    after = [end for start, end in breaks if end - start > 8 and rise(track, start, end)]
    edges = sorted({0, count, *(int(cut_) for cut_ in track["blocks"]), *(at for span in breaks + dips(track) for at in span)})
    spans = [(start, end) for start, end in zip(edges, edges[1:]) if end - start >= 8
             and not (np.median(track["kick"][start:end]) <= 0.5 and np.median(track["bass"][start:end]) <= 0.7)]
    if not spans:
        return []
    energy = np.array([track["describe"][start:end, [0, 3]].mean() for start, end in spans])
    beats = np.array([end - start for start, end in spans], float)
    # A thin intro is not what the track is like.
    order = [at for at in np.argsort(energy) if energy[at] >= 0.6 * energy.max()]
    total = np.cumsum(beats[order])
    usual = energy[order[np.searchsorted(total, total[-1] / 2)]]
    return [(start, end, bool(here - usual >= above - after_rise * any(abs(start - at) <= 4 for at in after)))
            for (start, end), here in zip(spans, energy)]


def parts(track: dict, thin: float = 0.7) -> list[tuple[int, int, str]]:
    """One row of names from the first beat to the last."""
    count = track["count"]
    names = np.full(count, "", object)
    for start, end, is_full in full_energy(track):
        names[start:end] = "full" if is_full else "groove"
    for start, end in kick_breaks(track) + dips(track):
        names[start:end] = "breakdown"
        up = rise(track, start, end)
        if up:
            names[up[0]:up[1]] = "buildup"
    # What is left is a few beats, or has no kick at either end of the track.
    energy = track["describe"][:, [0, 3]].mean(1)
    heard = np.isin(names, ("groove", "full"))
    usual = np.median(energy[heard]) if heard.any() else np.median(energy)
    edges = sorted({0, count, *(int(cut_) for cut_ in track["blocks"]), *(np.flatnonzero(names[1:] != names[:-1]) + 1)})
    spans = list(zip(edges, edges[1:]))
    weak = lambda start, end: names[start] in ("", "groove") and (names[start] == "" or energy[start:end].mean() < thin * usual)
    for name, side in (("intro", spans), ("outro", spans[::-1])):
        for start, end in side:
            if not weak(start, end):
                break
            names[start:end] = name
    for at in range(count):
        if names[at] == "":
            names[at] = names[at - 1] if at else "groove"
    edges = [0, *(np.flatnonzero(names[1:] != names[:-1]) + 1), count]
    return [(int(start), int(end), names[start]) for start, end in zip(edges, edges[1:])]


# ---- the report ----

def clock(track: dict, beat: float) -> str:
    seconds = track["first"] + beat * track["beat"]
    return f"{int(seconds // 60)}:{int(seconds % 60):02d}"


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--db", type=Path, default=Path.home() / "Music" / "DJ Library" / "dj-library.sqlite")
    args = parser.parse_args()
    began = time.time()
    tracks = catalogue(args.db)
    with ProcessPoolExecutor(JOBS) as pool:
        tracks = list(pool.map(features, tracks))
    print(f"{len(tracks)} tracks, {len({track['song'] for track in tracks})} songs, "
          f"{sum(len(track['cuts']) for track in tracks)} cuts, measured in {time.time() - began:.0f} s")
    line = "{:<16}{:>7}{:>7}{:>7}   {:>7}{:>7}{:>7}   {:>18}{:>8}"
    print(line.format("", "1 bar", "", "", "1 beat", "", "", "1 bar per track", "named"))
    print(line.format("", "prec", "recall", "F", "prec", "recall", "F", "worst 10%  median", "right"))

    def show(label, results):
        pairs = [(cuts, track["cuts"]) for track, cuts, _ in results]
        each = [rate([pair], 4.1)[2] for pair in pairs]
        right = "-"
        if results[0][2] is not None:
            told = [(names[truth(track) >= 0], truth(track)[truth(track) >= 0]) for track, _, names in results]
            right = f"{np.mean(np.concatenate([a == b for a, b in told])):.2f}"
        cells = [f"{value:.2f}" for reach in (4.1, 0.6) for value in rate(pairs, reach)]
        spread = f"{np.percentile(each, 10):.2f}      {np.median(each):.2f}"
        print(line.format(label, *cells, spread, right))

    show("every 32 beats", [(track, np.arange(track["bar"] + 32, track["count"], 32.0), None) for track in tracks])
    show("blocks", [(track, track["blocks"], None) for track in tracks])
    by_id = {track["id"]: track for track in tracks}
    with ProcessPoolExecutor(JOBS, initializer=start_worker, initargs=(tracks,)) as pool:
        jobs = [(used, number) for used in (3, 2, 1) for number in range(FOLDS)]
        folds = list(pool.map(fold, jobs))
    results = {}
    for used in (1, 2, 3):
        parts = [part for job, part in zip(jobs, folds) if job[0] == used]
        results[used] = [(by_id[id_], cuts, names) for part in parts for id_, cuts, names in part]
        show(SETS[used - 1], results[used])

    print("\nBy name, as a share of the beats, with +notes")
    ours = np.concatenate([names for _, _, names in results[3]])
    theirs = np.concatenate([truth(track) for track, _, _ in results[3]])
    for kind, label in enumerate(NAMES):
        both = np.sum((ours == kind) & (theirs == kind))
        print(f"  {label:<14}found {both / np.sum(theirs == kind):.2f}   right when said "
              f"{both / max(1, np.sum((ours == kind) & (theirs >= 0))):.2f}   rekordbox {np.mean(theirs[theirs >= 0] == kind):.2f} of the time")

    full, said = theirs[theirs >= 0] == 3, ours[theirs >= 0] == 3
    print(f"  full energy (chorus) or not: right {np.mean(full == said):.2f} of the time, "
          f"always the same answer {max(full.mean(), 1 - full.mean()):.2f}")
    pairs = [(np.array([at for at in cuts if names[int(at)] != names[int(at) - 1]]),
              np.array([two[0] for one, two in zip(track["phrases"], track["phrases"][1:]) if one[2] != two[2]]))
             for track, cuts, names in results[3]]
    print("  only cuts where the name changes, within 1 bar: precision {:.2f}, recall {:.2f}, F {:.2f}".format(*rate(pairs, 4.1)))

    print("\nThe kick and the bass are gone (a rule, not trained)")
    near = lambda track, beats: [np.abs(track["cuts"] - beat).min() <= 1.1 for beat in beats]
    starts, ends, chance = [], [], []
    under, total, reached, calls = np.zeros(5), 0, [0, 0], []
    RESULTS.mkdir(parents=True, exist_ok=True)
    with open(RESULTS / "breakdowns.txt", "w", encoding="utf-8") as out:
        for track in tracks:
            spans, names = breakdowns(track), truth(track)
            calls.append(len(spans))
            starts += near(track, [start for start, _ in spans])
            ends += near(track, [end for _, end in spans])
            chance += near(track, range(track["count"]))
            gone = np.zeros(track["count"], bool)
            for start, end in spans:
                gone[start:end] = True
                said = np.bincount(names[start:end][names[start:end] >= 0], minlength=5)
                out.write(f"{' - '.join(filter(None, (track['artist'], track['title'])))}\t{clock(track, start)}\t{clock(track, end)}\t"
                          f"{end - start} beats\t{NAMES[said.argmax()] if said.sum() else '-'}\n")
            under += np.bincount(names[gone & (names >= 0)], minlength=5)
            total += np.sum(names == 2)
            for start, end, kind in track["phrases"]:
                if kind == 2 and min(track["count"], round(end)) - max(0, round(start)) >= 8:
                    reached[1] += 1
                    reached[0] += gone[max(0, round(start)):round(end)].mean() > 0.5
    print(f"  {sum(calls)} places in {np.sum(np.array(calls) > 0)} of {len(tracks)} tracks")
    print("  rekordbox calls that time: " + ", ".join(f"{label} {share:.0%}" for label, share in zip(NAMES, under / under.sum())))
    print(f"  of rekordbox's {reached[1]} down and bridge phrases, they are gone in {reached[0]}")
    print(f"  on a cut of rekordbox, within a beat: {np.mean(starts):.0%} of the starts, {np.mean(ends):.0%} of the ends, "
          f"{np.mean(chance):.0%} by chance")
    print(f"\n{time.time() - began:.0f} s")


if __name__ == "__main__":
    main()
