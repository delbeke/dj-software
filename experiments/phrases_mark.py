"""Mark by ear where 20 tracks change, to judge a phrase detector with.

    experiments/.venv/Scripts/python experiments/phrases_mark.py
    experiments/.venv/Scripts/python experiments/phrases_mark.py --score
    experiments/.venv/Scripts/python experiments/phrases_mark.py --playlist Beatport

The first run picks the tracks, from ones where block matching agrees with
rekordbox to ones where it does not, and writes them with its suggestions to
`phrase-labels.json` beside the catalogue. After that the choice stays, also when
the library grows. The page saves every change there. The catalogue is only read.

A suggestion pulls the ear towards itself. So four tracks start empty, and
`--score` shows them apart: those are the fair test. With a playlist there are 10
tracks, taken by chance, that all start empty and have a file of their own.
"""

from __future__ import annotations

import argparse
import io
import json
import os
import re
import threading
import wave
import webbrowser
from concurrent.futures import ProcessPoolExecutor
from functools import lru_cache
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import numpy as np

import phrases

PAGE = Path(__file__).with_name("phrases_mark.html")
KINDS = ["intro", "groove", "breakdown", "buildup", "full", "outro"]
TRACKS = 20
EMPTY = 4
FROM_PLAYLIST = 10
RATE = 44_100


def suggest(track: dict) -> list[list]:
    """The cuts of block matching, with a name from the kick, the bass, and the level."""
    edges = sorted({0, *(int(cut) for cut in track["blocks"])} | {track["count"]})
    level = track["describe"][:, 0]
    parts = []
    for start, end in zip(edges, edges[1:]):
        loud = level[start:end].mean() >= 0.85
        gone = np.median(track["kick"][start:end]) <= 0.35 and np.median(track["bass"][start:end]) <= 0.45
        kind = "breakdown" if gone else "full" if loud else "groove"
        if kind != "full" and start == 0:
            kind = "intro"
        if kind != "full" and end == track["count"]:
            kind = "outro"
        parts.append([start, kind])
    return parts


def entry(track: dict, empty: bool) -> dict:
    suggested = suggest(track)
    return {
        "id": track["id"], "artist": track["artist"], "title": track["title"], "empty": empty, "done": False,
        "suggested": suggested, "parts": [[0, "intro"]] if empty else suggested,
    }


def pick_from(db: Path, playlist: str) -> list[dict]:
    """Taken by chance before anything is measured, so the easy ones are not favoured."""
    one_each = list({track["song"]: track for track in phrases.catalogue(db, playlist) if not track["phrases"]}.values())
    if not one_each:
        raise SystemExit(f"no tracks with a beat grid in a playlist called {playlist}")
    chance = np.random.default_rng(5)
    chosen = [one_each[index] for index in chance.permutation(len(one_each))[:FROM_PLAYLIST]]
    with ProcessPoolExecutor(phrases.JOBS) as pool:
        return [entry(track, True) for track in pool.map(phrases.features, chosen)]


def pick(db: Path) -> list[dict]:
    with ProcessPoolExecutor(phrases.JOBS) as pool:
        tracks = list(pool.map(phrases.features, phrases.catalogue(db)))
    one_each = list({track["song"]: track for track in tracks}.values())
    agrees = lambda track: phrases.rate([(track["blocks"], track["cuts"])], 4.1)[2]
    one_each.sort(key=lambda track: (agrees(track), track["id"]))
    chance = np.random.default_rng(3)
    chosen = [group[chance.integers(len(group))] for group in np.array_split(np.array(one_each, object), TRACKS)]
    out = []
    for index, track in enumerate(chosen):
        out.append(entry(track, index % (TRACKS // EMPTY) == 2))
    out = [out[index] for index in chance.permutation(len(out))]
    # Two with suggestions first, to get to know the page, and the empty ones between the rest.
    empty, rest = ([track for track in out if track["empty"] == want] for want in (True, False))
    for index, track in enumerate(empty):
        rest.insert(2 + index * (TRACKS // EMPTY), track)
    return rest


class Labels:
    def __init__(self, path: Path, db: Path, playlist: str | None):
        self.path, self.lock = path, threading.Lock()
        if path.is_file():
            self.tracks = json.loads(path.read_text(encoding="utf-8"))["tracks"]
        else:
            print("choosing the tracks, this takes a moment the first time")
            self.tracks = pick_from(db, playlist) if playlist else pick(db)
            self.write()

    def write(self) -> None:
        """Whole or not at all, so a crash cannot leave half a file."""
        fresh = self.path.with_suffix(".new")
        fresh.write_text(json.dumps({"tracks": self.tracks}, ensure_ascii=False, indent=1), encoding="utf-8")
        os.replace(fresh, self.path)

    def change(self, id_: int, parts: list, done: bool, bar: int | None = None) -> None:
        clean = [[int(beat), str(kind)] for beat, kind in parts]
        beats = [beat for beat, _ in clean]
        if not clean or beats[0] != 0 or beats != sorted(set(beats)) or any(kind not in KINDS for _, kind in clean):
            raise ValueError("these are not the parts of a track")
        if bar not in (None, 0, 1, 2, 3):
            raise ValueError("a bar has four beats")
        with self.lock:
            track = next(track for track in self.tracks if track["id"] == id_)
            track["parts"], track["done"] = clean, bool(done)
            if bar is not None:
                track["bar"] = int(bar)
            self.write()


@lru_cache(maxsize=3)
def sound(file: str) -> bytes:
    """A WAV, because a browser jumps to the wrong place in some MP3s."""
    raw = phrases.decode(file, RATE, 2, "s16le")
    out = io.BytesIO()
    with wave.open(out, "wb") as file_:
        file_.setnchannels(2)
        file_.setsampwidth(2)
        file_.setframerate(RATE)
        file_.writeframes(raw)
    return out.getvalue()


def serve(labels: Labels, library: dict[int, dict], port: int, show: bool) -> None:
    hosts = {f"127.0.0.1:{port}", f"localhost:{port}"}

    class Page(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def answer(self, body: bytes, kind: str, status: int = 200) -> None:
            self.send_response(status)
            self.send_header("Content-Type", kind)
            self.send_header("Content-Length", str(len(body)))
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
            try:
                self.wfile.write(body)
            except ConnectionError:
                pass  # another track was chosen before this one had loaded

        def json(self, value, status: int = 200) -> None:
            self.answer(json.dumps(value).encode(), "application/json", status)

        def do_GET(self):
            # Another site cannot read this through a name that points here.
            if self.headers.get("Host") not in hosts:
                return self.json("no", 403)
            what, _, id_ = self.path.strip("/").partition("/")
            if not what:
                return self.answer(PAGE.read_bytes(), "text/html; charset=utf-8")
            if what == "tracks":
                known = [track for track in labels.tracks if track["id"] in library]
                facts = ("beat", "first", "bar", "count", "slices")
                # A bar line that was corrected on the page goes before the one of the catalogue.
                return self.json([{key: library[track["id"]][key] for key in facts} | track for track in known])
            track = library.get(int(id_)) if id_.isdecimal() else None
            if track and what == "sound":
                return self.answer(sound(track["file"]), "audio/wav")
            if track and what == "wave":
                levels = track["levels"][:, :1], np.sqrt(track["levels"][:, 1:])
                return self.answer((np.hstack(levels) * 255).astype(np.uint8).tobytes(), "application/octet-stream")
            self.json("not here", 404)

        def do_POST(self):
            # A form on another site cannot send JSON without asking first.
            if self.headers.get("Host") not in hosts or self.headers.get("Content-Type") != "application/json":
                return self.json("no", 403)
            try:
                sent = json.loads(self.rfile.read(min(int(self.headers["Content-Length"]), 1_000_000)))
                labels.change(sent["id"], sent["parts"], sent["done"], sent.get("bar"))
            except (ValueError, KeyError, TypeError, StopIteration) as error:
                return self.json(str(error), 400)
            except OSError as error:
                return self.json(str(error), 500)
            self.json("saved")

    server = ThreadingHTTPServer(("127.0.0.1", port), Page)
    server.daemon_threads = True
    print(f"marks: {labels.path}\npage:  http://127.0.0.1:{port}\nCtrl+C stops it", flush=True)
    if show:
        webbrowser.open(f"http://127.0.0.1:{port}")
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass


# What the lights need to know: the names that count as the same, and what comes before.
QUIET = ("breakdown", "buildup")
EVENTS = {
    "kick leaves": lambda old, new: new in QUIET and old not in QUIET,
    "kick returns": lambda old, new: old in QUIET and new in ("groove", "full"),
    "full energy": lambda old, new: new == "full" and old != "full",
}
# rekordbox's names, in the order of phrases.NAMES.
THEIRS = ["intro", "groove", "breakdown", "full", "outro"]


def events(parts: list, wanted) -> np.ndarray:
    return np.array([start for (_, old), (start, new) in zip(parts, parts[1:]) if wanted(old, new)], float)


def runs(parts: list, count: int, kinds: tuple, least: int) -> list[tuple[int, int]]:
    """Where neighbours have one of these names, as one part, inside the track."""
    out = []
    for (start, kind), end in zip(parts, [beat for beat, _ in parts[1:]] + [count]):
        if kind in kinds:
            if out and out[-1][1] == start:
                out[-1] = (out[-1][0], end)
            else:
                out.append((start, end))
    return [(start, end) for start, end in out if end - start >= least and start > 0 and end < count]


def score_rises(group: list[dict], library: dict[int, dict]) -> None:
    """The kick and the build-ups, read from the beats."""
    with ProcessPoolExecutor(phrases.JOBS) as pool:
        heard = dict(zip([t["id"] for t in group], pool.map(phrases.features, [library[t["id"]] for t in group])))
    breaks = {t["id"]: phrases.kick_breaks(heard[t["id"]]) for t in group}
    for side, event in enumerate(("kick leaves", "kick returns")):
        pick = lambda spans: np.array([span[side] for span in spans if span[1] - span[0] > 8], float)
        pairs = [(pick(breaks[t["id"]]), pick(runs(t["parts"], library[t["id"]]["count"], QUIET, 9))) for t in group]
        print("  {:<13}{:<16}{:>3} times, by ear {:>3}: precision {:.2f}, recall {:.2f}".format(
            event, "over 2 bars", *(sum(map(len, side_)) for side_ in zip(*pairs)), *phrases.rate(pairs, 4.1)[:2]))
    short = {t["id"]: phrases.dips(heard[t["id"]]) for t in group}
    marked = {t["id"]: [span for span in runs(t["parts"], library[t["id"]]["count"], QUIET, 1) if span[1] - span[0] <= 8] for t in group}
    # A longer break that ends there counts as found too.
    near = lambda spans, end, reach: any(abs(end - z) <= reach for _, z in spans)
    print("  breaks of 1 or 2 bars: {} of {} found, {} more that were not marked".format(
        sum(near(short[id_] + breaks[id_], end, 4) for id_ in marked for _, end in marked[id_]), sum(map(len, marked.values())),
        sum(not near(runs(t["parts"], library[t["id"]]["count"], QUIET, 1), end, 4) for t in group for _, end in short[t["id"]])))
    ours = ear = found = 0
    full = {True: [0, 0], False: [0, 0]}
    for t in group:
        rises = {span: phrases.rise(heard[t["id"]], *span) for span in breaks[t["id"]]}
        left = [span for span in rises.values() if span]
        marked = runs(t["parts"], library[t["id"]]["count"], ("buildup",), 16)
        ours, ear = ours + len(left), ear + len(marked)
        for start, end in marked:
            # The same one when they share half of the shorter.
            shared = [(min(end, z) - max(start, a), (a, z)) for a, z in left if min(end, z) - max(start, a) >= min(end - start, z - a) / 2]
            if shared:
                left.remove(max(shared)[1])
                found += 1
        for (_, end), up in rises.items():
            after = next((kind for beat, kind in t["parts"] if abs(beat - end) <= 4 and kind in ("groove", "full")), None)
            if after:
                full[bool(up)][0] += after == "full"
                full[bool(up)][1] += 1
    print(f"  build-ups of 4 bars or more: {found} of {ear} found, {ours - found} false")
    said = np.zeros((2, 2))
    for t in group:
        names = np.empty(library[t["id"]]["count"], object)
        for (start, kind), end in zip(t["parts"], [beat for beat, _ in t["parts"][1:]] + [len(names)]):
            names[start:end] = kind
        for start, end, is_full in phrases.full_energy(heard[t["id"]]):
            said[int(is_full)] += np.sum(names[start:end] == "groove"), np.sum(names[start:end] == "full")
    print("  groove or full energy, by comparing blocks: right {:.0%} of the time, full energy right when said {:.2f}, found {:.2f}".format(
        (said[0, 0] + said[1, 1]) / said.sum(), said[1, 1] / max(1, said[1].sum()), said[1, 1] / max(1, said[:, 1].sum())))
    print("  the kick returns to full energy: {} of {} after a rise, {} of {} without".format(*full[True], *full[False]))


def score(labels: Labels, library: dict[int, dict], every: bool) -> None:
    done = [track for track in labels.tracks if (track["done"] or every) and track["id"] in library]
    print(f"{len(done)} of {len(labels.tracks)} tracks" + ("" if every else " are done"))
    starts = lambda parts: np.array([beat for beat, _ in parts[1:]], float)

    def spread(parts, count):
        out = np.zeros(count, int)
        for (start, kind), end in zip(parts, [beat for beat, _ in parts[1:]] + [count]):
            out[start:end] = KINDS.index(kind)
        return out

    for title, group in (("started empty", [t for t in done if t["empty"]]), ("started from suggestions", [t for t in done if not t["empty"]])):
        if not group:
            continue
        print(f"\n{title}: {len(group)} tracks, {sum(len(t['parts']) - 1 for t in group)} changes")
        known = all(library[t["id"]]["phrases"] for t in group)
        for name, cuts in (("block matching", lambda t: starts(t["suggested"])), ("rekordbox", lambda t: library[t["id"]]["cuts"]))[:1 + known]:
            print("  {:<16}within 1 bar: precision {:.2f}, recall {:.2f}, F {:.2f}".format(
                name, *phrases.rate([(cuts(t), starts(t["parts"])) for t in group], 4.1)))
        theirs = lambda t: [[start, THEIRS[kind]] for start, _, kind in library[t["id"]]["phrases"]]
        for event, wanted in EVENTS.items():
            for name, parts in (("block matching", lambda t: t["suggested"]), ("rekordbox", theirs))[:1 + known]:
                pairs = [(events(parts(t), wanted), events(t["parts"], wanted)) for t in group]
                print("  {:<13}{:<16}{:>3} times, by ear {:>3}: precision {:.2f}, recall {:.2f}".format(
                    event, name, *(sum(map(len, side)) for side in zip(*pairs)), *phrases.rate(pairs, 4.1)[:2]))
        score_rises(group, library)
        ours, ear = (np.concatenate([spread(t[key], library[t["id"]]["count"]) for t in group]) for key in ("suggested", "parts"))
        for kind in ("full", "breakdown"):
            at = KINDS.index(kind)
            both = np.sum((ours == at) & (ear == at))
            print(f"  {kind:<16}found {both / max(1, np.sum(ear == at)):.2f} of the time, right when said {both / max(1, np.sum(ours == at)):.2f}")


def main() -> None:
    parser = argparse.ArgumentParser()
    folder = Path.home() / "Music" / "DJ Library"
    parser.add_argument("--db", type=Path, default=folder / "dj-library.sqlite")
    parser.add_argument("--playlist", help="mark tracks of this playlist instead, which need no phrases of rekordbox")
    parser.add_argument("--labels", type=Path, help="phrase-labels.json beside the catalogue, or one named after the playlist")
    parser.add_argument("--port", type=int, default=47330)
    parser.add_argument("--no-browser", action="store_true")
    parser.add_argument("--score", action="store_true", help="compare the marks with the detector and with rekordbox")
    parser.add_argument("--all", action="store_true", help="also score the tracks that are not marked as done")
    args = parser.parse_args()
    if args.labels is None:
        own = "-" + re.sub(r"\W+", "-", args.playlist.lower()) if args.playlist else ""
        args.labels = folder / f"phrase-labels{own}.json"
    if args.score and not args.labels.is_file():
        parser.error(f"there are no marks yet in {args.labels}")
    labels = Labels(args.labels, args.db, args.playlist)
    chosen = {track["id"] for track in labels.tracks}
    library = {track["id"]: track for track in phrases.catalogue(args.db, args.playlist) if track["id"] in chosen}
    for track in labels.tracks:
        if track["id"] not in library:
            print(f"not found, so left out: {track['artist']} - {track['title']}")
    if args.score:
        score(labels, library, args.all)
    else:
        serve(labels, library, args.port, not args.no_browser)


if __name__ == "__main__":
    main()
