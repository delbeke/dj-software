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

`experiments/data`, `experiments/results`, and the venv are gitignored.

## Running

```powershell
experiments/.venv/Scripts/python experiments/bench.py ballroom
experiments/.venv/Scripts/python experiments/bench.py library C:/Users/Pieter/Music/Beatport
experiments/.venv/Scripts/python experiments/bench.py ballroom --method librosa
```

`ours` builds `crates/host/examples/bench.rs` and runs the working tree's analyser through the deck's decoder. Each run writes `experiments/results/<dataset>-<method>.json`.

## What the columns mean

| Column | Meaning |
|---|---|
| beat F | mir_eval beat F-measure, ±70 ms, first 5 s ignored. The grid is drawn across the whole file, as the screen does |
| offset ms | Median of grid minus labelled beat, over labelled beats with a grid line within 120 ms. Positive is a late grid |
| 1st<70ms | Share of files whose first beat is within 70 ms of the first labelled beat |
| 1st ms | Median of first beat minus first labelled beat |
| acc1 / acc2 | Tempo within 4%; acc2 also accepts 1/3, 1/2, 2 and 3 times |
| key w / key = | mir_eval weighted key score (fifth 0.5, relative 0.3, parallel 0.2) and exact matches |

Ballroom has beat labels and no key. The library has TBPM and TKEY tags and no beat positions, so it scores tempo and key only.
