# Phrases

Finding where a track changes, and what each part is. The other chapters read two programs; this one reads papers. Searched on 2026-12-29. The numbers for our own tracks come from [experiments/phrases.py](../../experiments/README.md#phrases).

## The problem

- A place where a phrase starts is a matter of opinion. Two trained people marked the same 974 recordings for SALAMI, and their boundaries agree with F 0.77 within 3 seconds and 0.69 within half a second ([Smith 2011](https://archives.ismir.net/ismir2011/paper/000099.pdf), table 3). A detector that scores much higher has learned one person's habits.
- Names are worse. Verse and chorus come from pop. A pop model scores 15% on the names of dance tracks, mostly because it has no word for a drop ([EDMFormer 2026](https://arxiv.org/abs/2603.08759)).
- Dance music is easier in one way: things change on the first beat of a bar, mostly 8 or 16 bars after the last change ([CUE-DETR 2024](https://arxiv.org/abs/2407.06823), from 21,000 cue points of four DJs).

## What scores what

F for boundaries, as each paper reports it. The sets differ, so only compare within a row's set.

| Method | Set | 0.5 s | 3 s | Learns from |
|---|---|---|---|---|
| Two people | SALAMI, all genres | 0.69 | 0.77 | |
| SongFormer | Harmonix, pop | 0.70 | 0.78 | Labelled songs, on two large models |
| All-In-One | Harmonix, pop | 0.60 to 0.66 | 0.73 | Labelled songs, on separated stems |
| [Block matching](https://arxiv.org/abs/2603.27218), plain spectrum | Harmonix, pop | 0.48 | 0.69 | Nothing |
| EDMFormer | 98 dance tracks, 10 to test | 0.62 | 0.64 | 88 labelled dance tracks |

On our 119 tracks, against rekordbox, within one bar (about 2 seconds): block matching 0.67, a model that learned from the other tracks 0.70, a cut every 32 beats 0.52. Three quite different sets of features all stop near 0.7. That is what a limit in the labels looks like, though it does not prove one.

## Methods

**Block matching** ([Marmoret 2023](https://arxiv.org/abs/2311.18604)). Describe each bar by its spectrum, with the beats in it kept apart. Compare every bar with every other. A phrase is a run of bars that are alike, so a set of cuts is scored by how alike the bars between them are, minus a penalty for odd lengths: none for 8 bars, a quarter for other multiples of 4, a half for even, one for odd. Dynamic programming finds the best set. It was the best of three such methods in 33 of 36 tests of the 2026 comparison. It has no training and few settings.

**Novelty on the 8-bar grid** ([Vande Veire 2018](https://doi.org/10.1186/s13636-018-0134-8), drum and bass). Find where timbre and loudness both change, keep the peaks on a downbeat, and pick the one offset of the 8-bar grid that explains most of them. A part louder than the track's mean is "high", the rest is "low". The grid was right on 94% of 220 tracks that were kept aside.

**Two signals** ([Zehren 2024](https://doi.org/10.3390/signals5040036)). For places where a DJ would switch tracks, a sudden change in loudness and in the number of kicks is enough: 89% of the places were right, against 86 to 93% for three trained models with many more features. It was built to find a few good places and misses most of the others.

**Large models.** SongFormer and EDMFormer sit on MuQ and MusicFM. All-In-One is small (300,000 numbers), but it first separates the track into stems, and takes 9 to 12 seconds per song on a data centre GPU.

## What we may use

| | Code | Model or data |
|---|---|---|
| Block matching (`autosimilarity_segmentation`) | BSD-3 | None needed |
| Automix (Zehren) | MIT | Its data set M-DJCUE is GPL-3 |
| All-In-One | MIT | Published with the code, no separate terms found |
| CUE-DETR, EDM-CUE | MIT | MIT: cue points and grids of 4,710 tracks, no audio |
| SongFormer | CC BY 4.0 | Needs MuQ, whose weights are CC BY-NC: not in a release |
| EDMFormer, EDM-98 | No licence found | No download with a licence found |
| ADTOF, which finds drum hits | CC BY-NC-SA | Not in a release |
| LinkSeg | No licence file | Not usable |

Paraphrase the GPL ones, as with Mixxx.

## What we should do

1. **Aim at events, not names.** Lights need to know when the track is at full energy, when the kick and the bass leave, when they return, and how long until the next change. rekordbox's names stay as they are for tracks that have them.
2. **Cut with block matching, on bars, in Rust.** It learned nothing from rekordbox, so there is no question about its terms, and it is within 0.03 of the model that did.
3. **Describe each part by what is in it**: loudness against the track, kick, and bass. "Louder than the mean" alone agrees with chorus or not for 76% of the time, against 82% for the trained model.
4. **Get bar 1 right first.** All of this counts bars. The analyser puts beat 1 right in about three tracks out of four ([roadmap](../roadmap.md#later)), and these tests used rekordbox's grids. Where the 8-bar pattern falls can help to find bar 1 as well.
5. **Judge it by ear.** About 20 tracks, with every breakdown, drop, and change marked by Pieter, on the page of [phrases_mark.py](../../experiments/README.md#marks-by-ear). Count how many events are found and how many are false. Do not ask for more than 0.77 against anyone's labels.

A rise in loudness and kick finds 58% of the places where rekordbox starts a chorus, and 56% of what it finds is one. So a drop is not solved by the rule above, and rekordbox's chorus is not the same thing as a drop. Only labels by ear can tell how much of that is the rule.

Not worth it now: a large model, separated stems, or chords. On our tracks the notes and the sound added nothing.
