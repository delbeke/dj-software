//! Tracks whose tempo changes: a deck reads the beat under the playhead, and
//! beat sync keeps two decks together through a change.

use std::f64::consts::PI;

use dj_engine::{Audio, BeatGrid, Command, CueSlot, Division, Engine, Quantize, SyncMode, TempoMap};

const RATE: u32 = 48_000;
const SECONDS: u32 = 60;

fn tone() -> Audio {
    let frames = (0..RATE * SECONDS)
        .map(|i| {
            let value = (2.0 * PI * 220.0 * f64::from(i) / f64::from(RATE)).sin() as f32;
            [value, value]
        })
        .collect();
    Audio::from_frames(RATE, frames)
}

/// Runs of beats, each a count and a tempo, from the start of the track.
fn map(runs: &[(usize, f64)]) -> TempoMap {
    let (mut frame, mut number) = (0.0, 0);
    let mut beats = Vec::new();
    for &(count, bpm) in runs {
        for _ in 0..count {
            beats.push((number, frame));
            number += 1;
            frame += f64::from(RATE) * 60.0 / bpm;
        }
    }
    beats.push((number, frame));
    TempoMap::through(&beats).unwrap()
}

/// What the host does when a track lands on a deck.
fn load(engine: &mut Engine, deck: usize, bpm: f64, tempos: Option<TempoMap>) {
    let side = engine.deck_mut(deck).unwrap();
    side.load(tone());
    side.set_grid(Some(BeatGrid { bpm, origin: 0.0 }));
    side.set_tempos(tempos.map(Box::new));
    engine.loaded(deck);
}

/// 32 beats at 120 BPM and then 100 BPM. The change is at 16 seconds.
fn slower() -> Option<TempoMap> {
    Some(map(&[(32, 120.0), (60, 100.0)]))
}

const CHANGE: f64 = 16.0 * RATE as f64;

fn run(engine: &mut Engine, frames: usize) {
    let mut buffer = [[0.0f32; 2]; 256];
    let mut left = frames;
    while left > 0 {
        let count = left.min(256);
        engine.process(&mut buffer[..count]);
        left -= count;
    }
}

fn seconds(count: f64) -> usize {
    (count * f64::from(RATE)) as usize
}

fn tempo(engine: &Engine, deck: usize) -> f64 {
    engine.deck(deck).unwrap().tempo()
}

fn position(engine: &Engine, deck: usize) -> f64 {
    engine.deck(deck).unwrap().position_frames()
}

fn heard(engine: &Engine, deck: usize) -> f64 {
    engine.heard_bpm(deck).unwrap()
}

/// Distance between the nearest beats of two decks at the same tempo, on
/// beats counted from the maps and not from what the decks say.
fn apart(engine: &Engine, maps: [&TempoMap; 2]) -> f64 {
    let beat = |deck: usize| maps[deck].beat_at(position(engine, deck));
    let gap = (beat(1) - beat(0)).rem_euclid(1.0);
    gap.min(1.0 - gap)
}

fn same(left: f64, right: f64) -> bool {
    (left - right).abs() < 1e-9
}

/// Deck 0 plays, and deck 1 joins on the beat a moment later.
fn mixing(first: TempoMap, second: TempoMap) -> Engine {
    let mut engine = Engine::new(RATE);
    load(&mut engine, 0, 120.0, Some(first));
    load(&mut engine, 1, 120.0, Some(second));
    engine.apply(0, Command::Play);
    run(&mut engine, 31_000);
    engine.apply(1, Command::Play);
    run(&mut engine, 48_000);
    engine
}

#[test]
fn a_joined_track_keeps_the_tempo_of_the_mix_through_its_own_change() {
    let maps = [map(&[(110, 120.0)]), slower().unwrap()];
    let mut engine = mixing(maps[0].clone(), maps[1].clone());
    let mut before = position(&engine, 1);
    for _ in 0..seconds(20.0) / 256 {
        run(&mut engine, 256);
        let now = position(&engine, 1);
        assert!(now > before && now - before < 256.0 * 1.25, "no jump: {before} to {now}");
        before = now;
        assert!(same(tempo(&engine, 0), 1.0), "the deck that was there is left alone");
        assert!(apart(&engine, [&maps[0], &maps[1]]) < 0.01, "at {now}");
    }
    assert!(before > CHANGE);
    assert!(same(tempo(&engine, 1), 1.2));
    assert!((heard(&engine, 1) - 120.0).abs() < 1e-6);
    assert_eq!(engine.sync_mode(), SyncMode::On);
}

#[test]
fn a_joined_track_goes_along_when_the_one_that_was_there_changes() {
    let maps = [slower().unwrap(), map(&[(110, 120.0)])];
    let mut engine = mixing(maps[0].clone(), maps[1].clone());
    for _ in 0..seconds(20.0) / 256 {
        run(&mut engine, 256);
        assert!(same(tempo(&engine, 0), 1.0));
        assert!(apart(&engine, [&maps[0], &maps[1]]) < 0.01, "at {}", position(&engine, 0));
    }
    assert!(position(&engine, 0) > CHANGE);
    assert!(same(tempo(&engine, 1), 100.0 / 120.0));
    assert!((heard(&engine, 0) - 100.0).abs() < 1e-6);
}

#[test]
fn semi_goes_along_and_keeps_the_offset_and_off_does_nothing() {
    let maps = [slower().unwrap(), map(&[(110, 120.0)])];
    let mut engine = mixing(maps[0].clone(), maps[1].clone());
    engine.apply(1, Command::Nudge(0.04));
    run(&mut engine, 48_000);
    engine.apply(1, Command::Nudge(0.0));
    engine.apply(1, Command::NudgeRelease);
    assert_eq!(engine.sync_mode(), SyncMode::Semi);
    run(&mut engine, 4_800);
    let offset = apart(&engine, [&maps[0], &maps[1]]);
    assert!(offset > 0.05, "{offset}");
    run(&mut engine, seconds(16.0));
    assert!(same(tempo(&engine, 1), 100.0 / 120.0));
    assert!((apart(&engine, [&maps[0], &maps[1]]) - offset).abs() < 0.002);

    let mut engine = mixing(maps[0].clone(), maps[1].clone());
    engine.apply(1, Command::Sync);
    run(&mut engine, seconds(18.0));
    assert_eq!(engine.sync_mode(), SyncMode::Off);
    assert!(same(tempo(&engine, 0), 1.0) && same(tempo(&engine, 1), 1.0));
    assert!((heard(&engine, 0) - 100.0).abs() < 1e-6, "the BPM shown is the one that is heard");
}

#[test]
fn a_paused_deck_waits_at_the_new_tempo_and_starts_on_the_beat() {
    let maps = [slower().unwrap(), map(&[(110, 120.0)])];
    let mut engine = Engine::new(RATE);
    load(&mut engine, 0, 120.0, Some(maps[0].clone()));
    load(&mut engine, 1, 120.0, None);
    engine.apply(0, Command::Play);
    run(&mut engine, seconds(17.3));
    assert!(same(tempo(&engine, 0), 1.0), "a paused deck does not hold back one that plays");
    assert!(same(tempo(&engine, 1), 100.0 / 120.0));
    engine.apply(1, Command::Play);
    run(&mut engine, seconds(2.0));
    assert!(engine.deck(1).unwrap().is_playing());
    assert!(apart(&engine, [&maps[0], &maps[1]]) < 0.003);
}

#[test]
fn a_drifting_drummer_is_held_on_a_steady_beat() {
    let runs: Vec<(usize, f64)> = (0..28)
        .map(|bar| (4, 120.0 * (1.0 + 0.025 * (f64::from(bar) / 3.0).sin())))
        .collect();
    let maps = [map(&[(110, 120.0)]), map(&runs)];
    let mut engine = mixing(maps[0].clone(), maps[1].clone());
    let mut worst = 0.0f64;
    for _ in 0..seconds(45.0) / 256 {
        run(&mut engine, 256);
        worst = worst.max(apart(&engine, [&maps[0], &maps[1]]));
    }
    // The bend leaves a hundredth of a beat alone, and a stretch may be 0.008
    // beside the beats it was made from. Together that is 9 ms.
    assert!(worst < 0.018, "{worst} of a beat away");
    assert!(same(tempo(&engine, 0), 1.0));
}

#[test]
fn half_time_is_chosen_again_when_the_tempo_doubles() {
    let mut engine = Engine::new(RATE);
    load(&mut engine, 0, 90.0, Some(map(&[(16, 90.0), (100, 170.0)])));
    load(&mut engine, 1, 90.0, None);
    engine.apply(0, Command::Play);
    run(&mut engine, seconds(2.0));
    engine.apply(1, Command::Play);
    run(&mut engine, seconds(14.0));
    assert!((heard(&engine, 0) - 170.0).abs() < 1e-6);
    assert!((heard(&engine, 1) - 85.0).abs() < 1e-6, "not played at nearly twice its speed");
    assert_eq!(engine.sync_mode(), SyncMode::On);
}

#[test]
fn a_hot_cue_in_another_tempo_lands_on_the_beat_and_adapts_its_own_deck() {
    // The one that jumps was there first, so the other one follows it.
    let maps = [slower().unwrap(), map(&[(110, 120.0)])];
    let mut engine = mixing(maps[0].clone(), maps[1].clone());
    let cue = CHANGE + 8.0 * 28_800.0;
    engine.deck_mut(0).unwrap().restore_cue(CueSlot::Hot(0), cue);
    let there = position(&engine, 1);
    engine.apply(0, Command::JumpCue(CueSlot::Hot(0)));
    run(&mut engine, seconds(1.0));
    assert!(position(&engine, 0) > cue - 28_800.0);
    assert!(same(tempo(&engine, 0), 1.2));
    assert!(same(tempo(&engine, 1), 1.0));
    assert!((position(&engine, 1) - there - f64::from(RATE)).abs() < 600.0, "not moved");
    assert!(apart(&engine, [&maps[0], &maps[1]]) < 0.01);
}

#[test]
fn loops_and_jumps_count_the_beats_of_both_tempos() {
    let mut engine = Engine::new(RATE);
    load(&mut engine, 0, 120.0, slower());
    engine.apply(0, Command::SeekFrames(CHANGE - 48_000.0));
    engine.apply(0, Command::BeatLoop(4.0));
    let deck = engine.deck(0).unwrap();
    // Two beats at 120 BPM and two at 100.
    let (start, end) = deck.loop_region().unwrap();
    assert!((start - (CHANGE - 48_000.0)).abs() < 1e-3);
    assert!((end - (CHANGE + 57_600.0)).abs() < 1e-3);
    assert!((deck.loop_beats().unwrap() - 4.0).abs() < 1e-6);
    engine.apply(0, Command::ClearLoop);
    engine.apply(0, Command::BeatJump(6.0));
    assert!((position(&engine, 0) - (CHANGE + 4.0 * 28_800.0)).abs() < 1e-3);
    assert!((heard(&engine, 0) - 100.0).abs() < 1e-6, "also while the deck is paused");
    engine.apply(0, Command::BeatJump(-6.0));
    assert!((position(&engine, 0) - (CHANGE - 48_000.0)).abs() < 1e-3);
}

#[test]
fn quantize_waits_for_the_beat_of_the_tempo_it_is_in() {
    let mut engine = Engine::new(RATE);
    engine.set_quantize(Quantize { division: Division::Beat, ..Quantize::default() });
    load(&mut engine, 0, 120.0, slower());
    let beat = CHANGE + 3.0 * 28_800.0;
    engine.deck_mut(0).unwrap().restore_cue(CueSlot::Hot(0), 0.0);
    engine.apply(0, Command::SeekFrames(beat - 5_000.0));
    engine.apply(0, Command::Play);
    engine.apply(0, Command::JumpCue(CueSlot::Hot(0)));
    run(&mut engine, 4_900);
    assert!(position(&engine, 0) > beat - 200.0, "it waits");
    run(&mut engine, 200);
    assert!((position(&engine, 0) - 100.0).abs() < 2.0, "and goes on the beat");
}

#[test]
fn a_grid_by_hand_takes_over_until_it_is_undone() {
    let mut engine = Engine::new(RATE);
    load(&mut engine, 0, 120.0, slower());
    engine.apply(0, Command::SeekFrames(CHANGE + 10.0));
    assert!(engine.deck(0).unwrap().is_flexible());
    engine.apply(0, Command::SetGrid(Some(BeatGrid { bpm: 110.0, origin: 5.0 })));
    let deck = engine.deck(0).unwrap();
    assert!(!deck.is_flexible());
    assert_eq!(deck.grid(), Some(BeatGrid { bpm: 110.0, origin: 5.0 }));
    engine.apply(0, Command::FollowTempos);
    assert!(engine.deck(0).unwrap().is_flexible());
    assert!((heard(&engine, 0) - 100.0).abs() < 1e-6);
    // The next track has one tempo, and the map of this one is handed back.
    let side = engine.deck_mut(0).unwrap();
    assert!(side.set_tempos(None).is_some());
    engine.apply(0, Command::FollowTempos);
    assert!(!engine.deck(0).unwrap().is_flexible());
}
