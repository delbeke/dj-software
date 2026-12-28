"""Score the key lock against the recording it stretches.

There is no recording of the same take at another tempo, so each moment of the
output is compared with the moment of the source it was made from:

- env: how far the envelopes behind an ear's filters are from the recorded
  ones, in percent, in three ranges. Partials that share a filter beat against
  each other, so this hears lost phase coherence, doubled hits, and roughness.
- tone: difference of the long-window spectra in dB. Wobble and side tones.
- hit: loss in dB of the rise at the clear attacks. pre: sound in dB that leaks
  in ahead of them. Both are 0 when the attack is the recorded one.
- peak: growth of the highest peaks in dB.

Nearer to 0 is better everywhere. A column is an instrument, not a judge: listen too.
"""

import argparse
import concurrent.futures
import json
import os
import subprocess
from pathlib import Path

import numpy as np
import soundfile

ROOT = Path(__file__).resolve().parent.parent
RENDER = ROOT / "target/release/examples/keylock_render.exe"
RATE = 48_000
STEP = 48  # frames per envelope value, 1 ms
BLOCK = 64  # envelope values compared at a time
SLACK = 14  # envelope values a block may be early or late
COLUMNS = ["env", "low", "mid", "high", "tone", "hit", "pre", "peak"]


def resampled(path):
    raw = subprocess.run(
        ["ffmpeg", "-v", "error", "-i", str(path), "-ar", str(RATE), "-ac", "2",
         "-f", "f32le", "-"],
        capture_output=True, check=True).stdout
    return np.frombuffer(raw, np.float32).reshape(-1, 2).astype(np.float64)


def render(engine, source, out, tempo, seconds):
    if engine == "rubberband":
        subprocess.run(
            ["ffmpeg", "-v", "error", "-y", "-i", str(source), "-af",
             f"aresample={RATE},rubberband=tempo={tempo}:channels=together",
             "-c:a", "pcm_f32le", str(out)], check=True)
    elif engine == "wsola":
        subprocess.run(
            ["ffmpeg", "-v", "error", "-y", "-i", str(source), "-af",
             f"aresample={RATE},atempo={tempo}", "-c:a", "pcm_f32le", str(out)],
            check=True)
    else:
        subprocess.run([str(engine), str(source), str(out), str(tempo), "0",
                        str(seconds), str(RATE), "1"], check=True, capture_output=True)
    return soundfile.read(out, always_2d=True)[0]


def centres():
    erb = np.linspace(21.4 * np.log10(1 + 0.00437 * 45),
                      21.4 * np.log10(1 + 0.00437 * 15_000), 44)
    return (10 ** (erb / 21.4) - 1) / 0.00437


def envelopes(x):
    """Compressed envelopes, one row per ear filter and channel sum."""
    # The filters are narrow, so each is brought down to 8 kHz on the way back.
    size = -(-(len(x) + 4_800) // RATE) * RATE
    part = size // 6
    spectra = np.fft.fft(x, size, axis=0)
    smooth = np.fft.fftfreq(part, 1 / 8_000)
    smooth = 1 / (1 + (smooth / 250) ** 4)
    count = -(-len(x) // STEP)
    rows = []
    for centre in centres():
        middle = round(centre * size / RATE)
        bins = middle + np.fft.fftfreq(part, 1 / part).astype(int)
        inside = (bins > 0) & (bins < size // 2)
        width = 1.019 * 24.7 * (1 + 0.00437 * centre)
        shape = inside / (1 + 1j * (bins * RATE / size - centre) / width) ** 4
        band = np.fft.ifft(spectra[np.where(inside, bins, 0)] * shape[:, None], axis=0)
        power = (np.abs(band) ** 2).sum(axis=1)
        power = np.fft.ifft(np.fft.fft(power) * smooth).real
        rows.append(np.maximum(power[::8][:count], 0))
    rows = np.array(rows)
    loud = rows.mean(axis=1, keepdims=True)
    floor = loud * 1e-4 + rows.mean() * 1e-5
    return (rows + floor) ** 0.2  # about how loudness grows with power


def compare(source, output, tempo):
    """Distance per filter, each block at its best common shift."""
    ours = output
    blocks = range(300, ours.shape[1] - BLOCK - 300, BLOCK // 2)
    total = np.zeros(len(source))
    energy = np.zeros(len(source))
    offset = np.arange(BLOCK) - (BLOCK - 1) / 2
    lags = []
    for at in blocks:
        centre = (at + (BLOCK - 1) / 2) * tempo
        here = ours[:, at:at + BLOCK]
        best = None
        for warp in (1.0, tempo):
            for lag in range(-SLACK, SLACK + 1):
                where = centre + offset * warp + lag * 0.5
                whole = np.floor(where).astype(int)
                if whole[0] < 0 or whole[-1] + 1 >= source.shape[1]:
                    continue
                along = where - whole
                there = source[:, whole] * (1 - along) + source[:, whole + 1] * along
                off = (here - there) ** 2
                score = off.sum()
                if best is None or score < best[0]:
                    spread = there - there.mean(axis=1, keepdims=True)
                    size = (spread ** 2).sum(axis=1) + 0.02 * (there ** 2).sum(axis=1)
                    best = (score, off.sum(axis=1), size, lag * 0.5)
        if best is None:
            continue
        total += best[1]
        energy += best[2]
        lags.append(best[3])
    return 100 * np.sqrt(total / energy), np.array(lags)


def tones(source, output, tempo):
    size = 16_384
    window = np.hanning(size)
    off, weight = 0.0, 0.0
    for at in range(size, len(output) - size, size // 2):
        there = int(round((at + size / 2) * tempo - size / 2))
        if there + size > len(source):
            break
        # The same tones pass at another speed, so look a little around.
        a = sum(np.abs(np.fft.rfft(output[at:at + size, c] * window)) ** 2 for c in (0, 1))
        b = sum(np.abs(np.fft.rfft(source[there:there + size, c] * window)) ** 2
                for c in (0, 1))
        top = int(5_000 * size / RATE)
        low = int(40 * size / RATE)
        a, b = a[low:top], b[low:top]
        k = np.exp(-np.linspace(-2, 2, 7) ** 2)
        k /= k.sum()
        a, b = np.convolve(a, k, "same"), np.convolve(b, k, "same")
        near = np.convolve(b, np.ones(61) / 61, "same")
        floor = near * 1e-3 + 1e-9
        d = np.abs(10 * np.log10((a + floor) / (b + floor)))
        w = near ** 0.3
        off += (d * w).sum()
        weight += w.sum()
    return off / weight


def attacks(x):
    """Frames of the clear attacks, from the rise of the fast envelope."""
    edge = np.diff(x.sum(axis=1), prepend=0.0)
    power = (edge ** 2)[: len(edge) // 96 * 96].reshape(-1, 96).mean(axis=1) + 1e-9
    found = []
    for i in range(12, len(power) - 8):
        after = power[i:i + 3].mean()
        before = power[i - 10:i].mean()
        if after > 12 * before and power[i] >= power[i - 3:i + 4].max() * 0.5:
            if not found or i - found[-1] > 25:
                found.append(i)
    return [i * 96 for i in found]


def hits(source, output, tempo):
    def edges(x):
        d = np.diff(x, axis=0, prepend=x[:1])
        return np.concatenate([[0.0], np.cumsum((d ** 2).sum(axis=1))])

    a, b = edges(source), edges(output)
    losses, leaks = [], []
    for at in attacks(source):
        due = int(round(at / tempo))
        if due < 14_400 or due + 14_400 > len(output) or at + 4_800 > len(source):
            continue
        mean = lambda s, f, t: (s[f + t] - s[f]) / t + 1e-10
        rise = [mean(b, due + lag, 240) for lag in range(-480, 480, 16)]
        lag = int(np.argmax([r / mean(b, due + l - 720, 720)
                             for r, l in zip(rise, range(-480, 480, 16))])) * 16 - 480
        local = [mean(a, at + l, 240) / mean(a, at + l - 720, 720)
                 for l in range(-96, 200, 16)]
        ref = at - 96 + 16 * int(np.argmax(local))
        due += lag
        losses.append(10 * np.log10(mean(a, ref, 240) / mean(b, due, 240)))
        leaks.append(10 * np.log10(mean(b, due - 720, 700) / mean(a, ref - 720, 700)))
    if not losses:
        return 0.0, 0.0
    return float(np.mean(losses)), float(np.mean(leaks))


def score(job):
    engine, name, path, out, tempo, seconds = job
    source = resampled(path)
    kept = out.with_name(f"{path.stem}.env.npy")
    if not kept.exists() or kept.stat().st_mtime < path.stat().st_mtime:
        partial = kept.with_suffix(f".{os.getpid()}.npy")
        np.save(partial, envelopes(source))
        partial.replace(kept)
    output = render(engine, path, out, tempo, seconds)
    have = min(len(output), int(len(source) / tempo))
    output = output[:have]
    env, lags = compare(np.load(kept), envelopes(output), tempo)
    hz = centres()
    rms = lambda pick: float(np.sqrt((env[pick] ** 2).mean()))
    hit, pre = hits(source, output, tempo)
    top = lambda x: np.quantile(np.abs(x), 0.9999)
    return {
        "track": name, "tempo": tempo, "env": rms(hz > 0), "low": rms(hz < 300),
        "mid": rms((hz >= 300) & (hz < 3_000)), "high": rms(hz >= 3_000),
        "tone": tones(source, output, tempo), "hit": hit, "pre": pre,
        "peak": float(20 * np.log10(top(output) / top(source))),
        "lag": float(np.std(lags)),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("folder", type=Path, help="short WAV excerpts to stretch")
    parser.add_argument("--engine", action="append",
                        help="a keylock_render program, rubberband, or wsola")
    parser.add_argument("--tempo", type=float, action="append")
    parser.add_argument("--out", type=Path, default=ROOT / "experiments/results/key-lock")
    parser.add_argument("--by", choices=["tempo", "track"], default="tempo")
    parser.add_argument("--workers", type=int, default=10)
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    tempos = args.tempo or [0.92, 0.97, 1.03, 1.08]
    print(f"{'engine':>14} {args.by:>12} " + " ".join(f"{c:>6}" for c in COLUMNS))
    for engine in args.engine or [str(RENDER)]:
        label = Path(engine).stem
        jobs = []
        for path in sorted(args.folder.glob("*.wav")):
            length = soundfile.info(path).duration
            for tempo in tempos:
                out = args.out / f"{path.stem}-{tempo}-{label}.wav"
                jobs.append((engine, path.stem, path, out, tempo, length / tempo - 0.2))
        with concurrent.futures.ProcessPoolExecutor(args.workers) as pool:
            rows = list(pool.map(score, jobs))
        (args.out / f"{label}.json").write_text(json.dumps(rows, indent=1))
        keys = sorted({row[args.by] for row in rows})
        for key in [*keys, "all"]:
            some = [r for r in rows if key == "all" or r[args.by] == key]
            means = [np.mean([r[c] for r in some]) for c in COLUMNS]
            print(f"{label:>14} {key!s:>12} " + " ".join(f"{m:6.2f}" for m in means), flush=True)


if __name__ == "__main__":
    main()
