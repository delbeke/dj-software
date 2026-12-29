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
5. **Judge it by ear.** Done for 20 tracks, see [By ear](#by-ear), on the page of [phrases_mark.py](../../experiments/README.md#marks-by-ear). Count how many events are found and how many are false. Do not ask for more than 0.77 against anyone's labels.

### By ear

Pieter marked all 20 on 2026-12-29. Within one bar, on the four tracks that started empty, which are the fair test:

| | Block matching | rekordbox |
|---|---|---|
| Kick and bass leave (7 times) | 7 found, none false | 2 found, 7 false |
| Kick returns (7 times) | 7 found, none false | 0 found, 7 false |
| Full energy starts (4 times) | 4 found, 7 false | 2 found, 6 false |
| All changes (32) | 29 found, 39 false | 27 found, 29 false |

- **The breakdown is solved well enough to try on lights**, on this small set. On the other 16 tracks it finds 84% of the times the kick leaves and 86% of the returns, but those started from its own suggestions, so that number flatters it. Two of the 16 were left exactly as suggested.
- **It cuts too often.** With an empty track he marked 1.9 changes a minute, and with suggestions 4.2. An extra cut inside a part that goes on does no harm to lights that only follow the events above.
- **Full energy is not loudness.** On the empty tracks all four came straight after a breakdown or a build-up, and louder parts elsewhere were a groove to him. So it is the return of the kick, and not a level.
- **A build-up is a rise after a breakdown, and its start is the hard part.** Rule: the last part before the kick returns, after another part without a kick, where the highs or the level rise. The last one or two bars are left out when they go quiet, because a gap before the drop hides the slope. With the cuts placed by ear it names all 5 build-ups of the four tracks and no other part. With our own cuts it finds 3 of 5 with 2 false. A build-up is often the last 4 bars of a phrase of 8, and block matching does not cut there. A level threshold alone found 2 of 5.
- **The other 16 cannot judge build-ups yet.** The page never suggested that name, and 15 parts that rise into the kick are still called breakdown. These tests were tried once and their code is not kept.
- **A build-up is 4 bars or more**, by Pieter's definition. The short lift that announces a change is not one. In the 267 tracks of his Beatport list without rekordbox phrases, such a rise leads into the kick after 49% of the breakdowns of 8 bars or more, against 40% in the tracks marked first.
- **House is a little more regular, not fully.** On average 73% of a Beatport track's cuts sit on one 8-bar grid, against 65%. The time between the kick leaving and returning is a whole number of 4 bars about equally often, 45% and 49%. The Beatport grids are from our own analyser, which can blur this.
- **Lights may not need the start.** The return of the kick is known ahead, so they can build up over the last 4 bars before it, as strongly as the energy rises.
- rekordbox names parts of a song and does not say when the kick leaves. Its down and chorus are the nearest it has.
- Four tracks are few: one more miss changes the numbers a lot.

### House tracks

Pieter then marked 10 tracks taken by chance from his Beatport list, all from nothing: 149 changes. With the four above that makes 14 tracks for a fair test. Where the two sets disagree, this one counts more.

| 14 tracks that started empty | Found | False |
|---|---|---|
| Kick returns after a break of more than 2 bars (35) | 31 | 5 |
| Kick leaves for more than 2 bars (35) | 23 | 13 |
| Build-ups of 4 bars or more (22) | 15 | 2 |

- **Read the kick from the beats, not from the names of the parts.** On house, block matching found 61% of the returns after a longer break and the kick itself 89%. On the first four it was the other way round, 7 of 7 against 6 of 7.
- **A build-up is a straight rise in level and highs**, for 4 bars or more, ending at the kick or at the quiet gap before it. The build-up row left out one track at a time while the settings were chosen. Its start is less sure: within 4 bars for 10 of the 15.
- **A rise tells what the kick returns to.** After a rise it was full energy 13 times out of 18, without one 5 out of 25. This is a better sign than loudness, which called 39 places full energy in house where he marked 18.
- **Groove or full energy takes a second pass**, as Pieter suggested: first find the changes, then compare the blocks. Our level was already measured against the loudest part of the track, and that is not enough, because in five of the 14 tracks the loud blocks are all alike and he called none of them full energy. What works is how far a block stands out from the usual one of its track, with less asked of it after a rise. With our own cuts and one track left out each time, that is right for 89% of the time. A fixed level is right for 48%, and always saying groove for 83%. When it says full energy it is right for 69% of the time, against 25%, and it finds 60% of it.
- **The kick returns on the grid.** In house 83% of the returns are on an 8-bar line and 92% on a 4-bar line, so a return can be moved to that line, and the returns can tell where bar 1 is. Our analyser had bar 1 wrong in 2 of these 10.
- **Breaks of 1 or 2 bars need contrast, not a limit.** He marked 24. A rule that wants both the kick and the bass gone found 10, and all 14 it missed were in one track, where the bass drops from 1.0 to 0.3 while a click of the kick goes on. The eye sees that at once, because it compares with what is beside it. Looking for 1 or 2 bars where either of the two falls far below both sides finds 23, of which 21 to the beat. It names 14 more that he did not mark. In several of those the kick is just as clearly gone, so they are a choice and not a mistake of the measurement. The rule was made after seeing these marks.
- On the 16 tracks that started from suggestions the build-up rule finds 4 of 13 with 15 false. The page did not offer build-ups there, and they are party tracks and not house, so it is not clear which of the two is the cause.
- The limits for the kick were chosen on these same 14 tracks, so expect somewhat less on new ones.

### In the app

`crates/analyser/src/parts.rs` has these rules, and `parts` in `experiments/phrases.py` gives the same names on every beat of the 30 marked tracks. They read the stored picture and not the audio, which was tried first and is as good: the picture has the level and three bands 200 times a second, and that shows the kick. So a track needs about a millisecond and nothing is stored. With the kick read that way, its limit moved from 0.5 to 0.7 of its usual strength.

| What the app shows, found | 14 tracks that started empty | False |
|---|---|---|
| Kick returns after a break of more than 2 bars (35) | 32 | 6 |
| Kick leaves for more than 2 bars (35) | 28 | 10 |
| Breaks of 1 or 2 bars (24) | 24 | 18 not marked |
| Build-ups of 4 bars or more (22) | 18 | 3 |

- The limits were chosen on these same tracks, with 30 settings tried, so these numbers flatter it. The way to know is to look at other tracks.
- Groove against full energy is right for 89% of the time in house and 90% on the first four. On those four it finds only 16% of the full energy, against 41% from the audio.
- All six names together are right for 71% of the time in house and 57% on the 16 party tracks. Most of that is where an intro ends and an outro starts, and groove that he called full energy.
- A build-up also has to be under way before its last two bars. Otherwise two flat bars and a short lift pass as a rise of four. That dropped 3 false ones and 1 right one on the party tracks, and none in house.

A rise in loudness and kick finds 58% of the places where rekordbox starts a chorus, and 56% of what it finds is one. The marks by ear explain it: rekordbox's chorus is not the same thing as a drop.

Not worth it now: a large model, separated stems, or chords. On our tracks the notes and the sound added nothing.
