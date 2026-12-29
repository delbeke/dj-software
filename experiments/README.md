# Analyser benchmark

`bench.py` scores the shipped analyser, or librosa as a reference, against labelled audio. Python stays here; the analyser that ships is Rust ([docs/stack.md](../docs/stack.md#analyser-python-for-research-rust-for-shipping)).

## Setup

From the repository root:

```powershell
py install 3.13
& .\experiments\setup.ps1
```

The venv is Python 3.13 because librosa's beat tracker runs on Numba, whose compiled code crashes on 3.14. MP3s reach librosa through `ffmpeg`, because libsndfile's MP3 reader crashes on some ID3 comment frames.

Ballroom, the beat-labelled set: unpack the audio (`data1.tar.gz`, 1.4 GB, from <http://mtg.upf.edu/ismir2004/contest/tempoContest/data1.tar.gz>) into `experiments/data/BallroomData`, and clone the labels:

```powershell
git clone --depth 1 https://github.com/CPJKU/BallroomAnnotations experiments/data/ballroom-annotations
```

rekordbox, prepared grids: in rekordbox, File → Export Collection in xml format, saved as `experiments/data/rekordbox.xml`. Only the playlist named with `--playlist` is scored, so pick one whose grids were checked by ear.

`experiments/data`, `experiments/results`, and the venv are gitignored.

## Running

```powershell
experiments/.venv/Scripts/python experiments/bench.py ballroom
experiments/.venv/Scripts/python experiments/bench.py library C:/Users/Pieter/Music/Beatport
experiments/.venv/Scripts/python experiments/bench.py ballroom --method librosa
experiments/.venv/Scripts/python experiments/bench.py rekordbox --playlist DAGDISCO
```

`ours` builds `crates/host/examples/bench.rs` and runs the working tree's analyser through the deck's decoder. Each run writes `experiments/results/<dataset>-<method>.json`.

## The beat template

```powershell
experiments/.venv/Scripts/python experiments/beat_template.py
```

The analyser finds the beat by comparing a track, folded onto one beat, with a template (`crates/analyser/src/beat.rs`). This learns the template from the grids in `experiments/data/rekordbox.xml` and writes `crates/analyser/src/beat_template.rs`. It decodes every track in the export, so it takes a few minutes. It prints the share of beats that are right on songs the template did not see; compare that with the last run before keeping a new one. Raise `GRID_VERSION` when the template changes, or the library keeps its old grids.

## Key lock

`keylock.py` stretches every WAV in a folder and scores the result. Short excerpts of 8 to 14 seconds are enough. Build the program first, and keep a copy of it from before a change:

```powershell
cargo build --release -p dj-engine --example keylock_render
experiments/.venv/Scripts/python experiments/keylock.py C:/path/to/excerpts --engine C:/path/to/before.exe --engine target/release/examples/keylock_render.exe
```

`--engine rubberband` and `--engine wsola` score ffmpeg's two stretchers for comparison. The columns are explained at the top of the script. `env` counts any change in how the notes of a chord beat against each other, also one nobody would call worse, so trust it for drums and single voices and not for chords. No column predicted Pieter's votes over two blind tests.

`keylock_listen.py` makes a blind listening test of two or more programs, with all versions playing in step and the recording to compare with. It uses tempos 16% and 30% away, where faults are easiest to hear. Numbers find faults; this decides:

```powershell
experiments/.venv/Scripts/python experiments/keylock_listen.py C:/path/to/excerpts --engine before=C:/path/to/before.exe --engine after=target/release/examples/keylock_render.exe
```

## What the columns mean

| Column | Meaning |
|---|---|
| beat F | mir_eval beat F-measure, ±70 ms, first 5 s ignored. The grid is drawn across the whole file, as the screen does |
| offset ms | Median of grid minus labelled beat, over labelled beats with a grid line within 120 ms. Positive is a late grid |
| 1st<70ms | Share of files whose first beat is within 70 ms of the first labelled beat |
| 1st ms | Median of first beat minus first labelled beat |
| acc1 / acc2 | Tempo within 4%; acc2 also accepts 1/3, 1/2, 2 and 3 times |
| key w / key = | mir_eval weighted key score (fifth 0.5, relative 0.3, parallel 0.2) and exact matches |

The rekordbox dataset prints a row per file and then these columns:

| Column | Meaning |
|---|---|
| on beat | Share of files where most of our beats are within 70 ms of a rekordbox beat |
| half | Share of files where most of our beats are within 70 ms of halfway between two of theirs: the grid is on the off-beat |
| other | Neither: a tempo at a wrong ratio, a tempo that drifts off their grid, or a phase a fraction of a beat away |
| no grid | Decoded, but the analyser returned no grid |
| bar 1 = | Of the files on the beat, the share whose bar 1 falls on a rekordbox downbeat. The per-file `bar` column is how many beats ours sits after theirs |
| offset ms | Median of our beat minus theirs on the files on the beat. It shows a decoder offset between the two programs |

A `.m4a` file is listed as undecoded, because the deck's decoder has no AAC.

Ballroom has beat labels and no key. The library has TBPM and TKEY tags and no beat positions, so it scores tempo and key only.

## Phrases

```powershell
experiments/.venv/Scripts/python experiments/phrases.py
```

This asks whether we can find the phrases of a track ourselves. It learns from the phrases that rekordbox found and an import put in the catalogue, and scores each track with a model that did not see that song. The catalogue is only read. The first run decodes every track; later ones take a bit over a minute.

On 2026-12-29, with 119 tracks and 1783 cuts, F within one bar:

| | Cuts | Names, share of the time |
|---|---|---|
| A cut every 32 beats | 0.52 | |
| The levels the catalogue already has | 0.70 | 0.74 |
| With the sound of each beat | 0.70 | 0.74 |
| With its notes as well | 0.70 | 0.74 |
| Block matching on bars, not trained | 0.67 | |

- The sound and the notes add nothing, so measuring them for a whole library is not worth it. Two people who mark the same song agree for about 0.77 ([10-phrases](../docs/research/10-phrases.md)), so 0.7 is closer to the limit than it looks.
- Block matching compares every bar with every other and cuts where they stop being alike. It learned nothing from rekordbox and comes close to the models that did.
- Whether the track is at full energy (a chorus) is right 82% of the time, against 52% for always the same answer.
- It finds 21% of the time rekordbox calls down or bridge.
- A plain rule looks more useful for a breakdown, but nobody has checked it by ear yet: the kick and the bass are gone for two bars or more. It finds 281 places in 94 tracks. 43% of them start and 60% end on a cut of rekordbox, against 9% by chance. rekordbox calls most of that time "up", so its names cannot tell whether the rule is right. That takes listening: the places are in `experiments/results/breakdowns.txt`.

### Marks by ear

```powershell
experiments/.venv/Scripts/python experiments/phrases_mark.py
experiments/.venv/Scripts/python experiments/phrases_mark.py --score
```

The first opens a page to mark where 20 tracks change, starting from the suggestions of block matching. Every change is saved in `phrase-labels.json` beside the catalogue, and the tracks stay the same once they are chosen. Where rekordbox has the wrong beat as the first of a bar, B and Shift B move the bars with their marks, for this page only. Four of the tracks start empty, because a suggestion pulls the ear towards itself: those are the fair test. `--score` compares block matching and rekordbox with the marks of the tracks that are done, those four apart. `--score --all` takes every track.

`parts` in `phrases.py` has the rules that the app uses, in `crates/analyser/src/parts.rs`. Try a change here first, where the marks are, and then change both.

`--playlist Beatport` marks 10 tracks of that playlist instead, taken by chance, which all start empty and are saved in `phrase-labels-beatport.json`. They need a beat grid and no phrases of rekordbox. A build-up is a rise of 4 bars or more: a short lift before a change is not one.

### What to keep in mind

The labels of rekordbox are a computer's guess as well. Read rekordbox's terms before a model that learned from them goes into a release. The rule did not learn from them.
