"""Build a blind listening test between builds of keylock_render.

Writes listen.html and its clips to a folder. The page plays the versions in
step, switches between them while they play, and does not say which is which
until the end. The recording itself can be heard too, to tell a fault of the
stretcher from a fault of the recording.
"""

import argparse
import base64
import concurrent.futures
import json
import subprocess
from pathlib import Path

import numpy as np
import soundfile

ROOT = Path(__file__).resolve().parent.parent
RATE = 48_000


def clip(job):
    source, tempo, engines, out = job
    recording, rate = soundfile.read(source, always_2d=True)
    seconds = len(recording) / rate / tempo - 0.2
    sounds = [(recording, rate)]
    for label, program in engines:
        wav = out / f"{source.stem}-{tempo}-{label}.wav"
        subprocess.run([program, str(source), str(wav), str(tempo), "0",
                        str(seconds), str(RATE), "1"], check=True, capture_output=True)
        sounds.append((soundfile.read(wav, always_2d=True)[0], RATE))
        wav.unlink()
    # The same gain for all, so none clips and none is louder.
    top = max(np.abs(sound).max() for sound, _ in sounds)
    data = []
    for index, (sound, rate) in enumerate(sounds):
        flac = out / f"{source.stem}-{tempo}-{index}.flac"
        soundfile.write(flac, sound * min(1.0, 0.97 / top), rate, subtype="PCM_16")
        data.append(base64.b64encode(flac.read_bytes()).decode())
        flac.unlink()
    name = f"clip-{source.stem}-{tempo}.js"
    (out / name).write_text(f"loaded({json.dumps(name)}, {json.dumps(data)});")
    return {"file": name, "tempo": tempo,
            "title": f"{source.stem}, {(tempo - 1) * 100:+.0f}%"}


PAGE = """<!doctype html><html lang="en"><meta charset="utf-8">
<meta name="viewport" content="width=device-width"><title>Key lock listening test</title>
<style>
body{font:16px/1.5 system-ui;background:#14161a;color:#e8e8e6;max-width:42rem;margin:3rem auto;padding:0 1rem}
button{font:inherit;color:inherit;background:#24272e;border:1px solid #444a55;border-radius:6px;padding:.6rem 1.1rem;margin:.2rem .3rem .2rem 0;cursor:pointer}
button[aria-pressed=true]{background:#e8e8e6;color:#14161a}
button:focus-visible{outline:2px solid #8ab4f8;outline-offset:2px}
button:disabled{opacity:.4;cursor:default}kbd{border:1px solid #444a55;border-radius:4px;padding:0 .35rem}
.row{display:flex;flex-wrap:wrap;align-items:center}.row span{width:4rem}
table{border-collapse:collapse;width:100%}td,th{text-align:left;padding:.3rem .5rem;border-bottom:1px solid #2c3038}
</style><h1>Key lock listening test</h1>
<div id="test"><p>The versions of a clip play in step, and are shuffled for every clip. Switch while it
plays, then pick the best and the worst. <kbd>1</kbd> to <kbd>COUNT</kbd> switch, <kbd>0</kbd> is
the recording at its own speed, <kbd>space</kbd> starts and stops.</p>
<h2 id="title"></h2><p><button id="play">Play</button><span id="versions"></span></p>
<div class="row" id="best"><span>Best</span></div><div class="row" id="worst"><span>Worst</span></div>
<p><button id="next">Next clip</button><button id="same">No difference</button><button id="bad">Skip, bad recording</button></p></div>
<div id="result" hidden></div>
<script>
const clips = CLIPS, names = NAMES;
const $ = id => document.getElementById(id);
const shuffle = list => { for (let i = list.length - 1; i > 0; i--) { const j = Math.floor(Math.random() * (i + 1)); [list[i], list[j]] = [list[j], list[i]]; } return list; };
shuffle(clips);
let context, gains = [], sources = [], buffers, began = 0, at = 0, heard = 1, order, waiting, best, worst;
const votes = [];
const button = (text, parent, act) => { const b = document.createElement('button'); b.textContent = text; b.onclick = act; parent.append(b); return b; };
const versions = [button('Recording', $('versions'), () => choose(0)), ...names.map((_, i) => button(`Version ${i + 1}`, $('versions'), () => choose(i + 1)))];
const bests = names.map((_, i) => button(i + 1, $('best'), () => { best = i; if (worst === i) worst = null; mark(); }));
const worsts = names.map((_, i) => button(i + 1, $('worst'), () => { worst = i; if (best === i) best = null; mark(); }));
function mark() {
  bests.forEach((b, i) => b.setAttribute('aria-pressed', i === best));
  worsts.forEach((b, i) => b.setAttribute('aria-pressed', i === worst));
  $('next').disabled = best == null || worst == null;
}
window.loaded = (name, data) => { if (name === clips[at].file) waiting(data); };
async function load() {
  const clip = clips[at];
  stop(); buffers = null; best = worst = null; mark(); choose(1);
  order = shuffle(names.map((_, i) => i));
  $('title').textContent = `Clip ${at + 1} of ${clips.length}: ${clip.title}`;
  $('play').disabled = true;
  const data = await new Promise(done => { waiting = done; const s = document.createElement('script'); s.src = clip.file; s.onload = () => s.remove(); document.body.append(s); });
  context ??= new AudioContext();
  const all = await Promise.all(data.map(text => context.decodeAudioData(Uint8Array.from(atob(text), c => c.charCodeAt(0)).buffer)));
  buffers = [all[0], ...order.map(i => all[i + 1])];
  $('play').disabled = false;
}
function start(i, when, offset) {
  sources[i]?.stop(when);
  const s = context.createBufferSource(); s.buffer = buffers[i]; s.loop = true;
  s.connect(gains[i]); s.start(when, offset); sources[i] = s;
}
function choose(which) {
  heard = which;
  versions.forEach((b, i) => b.setAttribute('aria-pressed', i === which));
  if (!sources.length) return;
  // The recording runs at its own speed, so it is picked up at the same moment of the music.
  if (which === 0) start(0, context.currentTime, (context.currentTime - began) % buffers[1].duration * clips[at].tempo);
  gains.forEach((gain, i) => gain.gain.setTargetAtTime(i === which ? 1 : 0, context.currentTime, 0.004));
}
function stop() { sources.forEach(s => s.stop()); sources = []; $('play').textContent = 'Play'; }
async function play() {
  if (!buffers) return;
  if (sources.length) return stop();
  await context.resume();
  gains = buffers.map((_, i) => { const g = context.createGain(); g.gain.value = i === heard ? 1 : 0; g.connect(context.destination); return g; });
  began = context.currentTime + 0.05;
  buffers.forEach((_, i) => start(i, began, 0));
  $('play').textContent = 'Stop';
}
function vote(first, last) {
  if (!buffers) return;
  votes.push([clips[at].title, first, last]);
  at++;
  if (at < clips.length) return load();
  stop(); $('test').hidden = true;
  const count = (name, column) => votes.filter(v => v[column] === name).length;
  const rows = [['Version', 'Best', 'Worst'], ...names.map(n => [n, count(n, 1), count(n, 2)]), ['', '', ''], ['Clip', 'Best', 'Worst'], ...votes];
  $('result').hidden = false;
  $('result').innerHTML = `<h2>Result</h2><table>${rows.map(r => `<tr>${r.map(c => `<td>${c}</td>`).join('')}</tr>`).join('')}</table>`;
}
$('play').onclick = play;
$('next').onclick = () => vote(names[order[best]], names[order[worst]]);
$('same').onclick = () => vote('same', 'same');
$('bad').onclick = () => vote('skipped', 'skipped');
addEventListener('keydown', e => { if (e.key >= '0' && e.key <= String(names.length)) choose(+e.key); if (e.key === ' ') { e.preventDefault(); play(); } });
load();
</script></html>"""


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("folder", type=Path, help="short WAV excerpts to stretch")
    parser.add_argument("--engine", action="append", required=True, metavar="NAME=PROGRAM",
                        help="a keylock_render program and what to call it, two or more")
    parser.add_argument("--tempo", type=float, action="append",
                        help="without it, each excerpt gets one of 16%% and one of 30%%, up and down")
    parser.add_argument("--out", type=Path, default=ROOT / "experiments/results/key-lock/listen")
    args = parser.parse_args()
    engines = [tuple(engine.split("=", 1)) for engine in args.engine]
    args.out.mkdir(parents=True, exist_ok=True)
    jobs = [(path, tempo, engines, args.out)
            for index, path in enumerate(sorted(args.folder.glob("*.wav")))
            for tempo in args.tempo or [(0.84, 1.3), (0.7, 1.16)][index % 2]]
    with concurrent.futures.ProcessPoolExecutor(8) as pool:
        clips = list(pool.map(clip, jobs))
    page = args.out / "listen.html"
    page.write_text(PAGE.replace("CLIPS", json.dumps(clips)).replace("COUNT", str(len(engines)))
                    .replace("NAMES", json.dumps([name for name, _ in engines])), encoding="utf8")
    print(page)


if __name__ == "__main__":
    main()
