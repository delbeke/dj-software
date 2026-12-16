//! Beat sync as the DJ sees it: one button, three modes, and the master deck.

use std::f64::consts::PI;

use dj_engine::{Audio, BeatGrid, Command, CueSlot, Engine, Quantize, SyncMode};

const RATE: u32 = 48_000;

fn tone() -> Audio {
    let frames = (0..RATE * 60)
        .map(|i| {
            let value = (2.0 * PI * 220.0 * f64::from(i) / f64::from(RATE)).sin() as f32;
            [value, value]
        })
        .collect();
    Audio::from_frames(RATE, frames)
}

/// What the host does when a track lands on a deck.
fn load(engine: &mut Engine, deck: usize, bpm: f64) {
    let side = engine.deck_mut(deck).unwrap();
    side.load(tone());
    side.set_grid((bpm > 0.0).then_some(BeatGrid { bpm, origin: 0.0 }));
    engine.loaded(deck);
}

fn pair(first: f64, second: f64) -> Engine {
    let mut engine = Engine::new(RATE);
    load(&mut engine, 0, first);
    load(&mut engine, 1, second);
    engine
}

/// Deck 0 plays and deck 1 joins later, so the press is not on a beat.
fn mixing(first: f64, second: f64) -> Engine {
    let mut engine = pair(first, second);
    engine.apply(0, Command::Play);
    run(&mut engine, 31_000);
    engine.apply(1, Command::Play);
    run(&mut engine, 48_000);
    assert!(engine.deck(1).unwrap().is_playing());
    engine
}

fn run(engine: &mut Engine, frames: usize) {
    let mut buffer = [[0.0f32; 2]; 256];
    let mut left = frames;
    while left > 0 {
        let count = left.min(256);
        engine.process(&mut buffer[..count]);
        left -= count;
    }
}

fn tempo(engine: &Engine, deck: usize) -> f64 {
    engine.deck(deck).unwrap().tempo()
}

fn position(engine: &Engine, deck: usize) -> f64 {
    engine.deck(deck).unwrap().position_frames()
}

/// Beats since the start of the track.
fn beats(engine: &Engine, deck: usize) -> f64 {
    let bpm = engine.deck(deck).unwrap().grid().unwrap().bpm;
    position(engine, deck) * bpm / 60.0 / f64::from(RATE)
}

/// Distance between the nearest beats of two decks at the same tempo.
fn apart(engine: &Engine) -> f64 {
    let gap = (beats(engine, 1) - beats(engine, 0)).rem_euclid(1.0);
    gap.min(1.0 - gap)
}

fn same(left: f64, right: f64) -> bool {
    (left - right).abs() < 1e-9
}

#[test]
fn sync_is_on_at_the_start_and_one_press_turns_it_off_for_both() {
    for pressed in [0, 1] {
        let mut engine = mixing(120.0, 126.0);
        assert_eq!(engine.sync_mode(), SyncMode::On);
        engine.apply(pressed, Command::Sync);
        assert_eq!(engine.sync_mode(), SyncMode::Off);
        assert!(same(tempo(&engine, 0), 1.0));
        assert!(same(tempo(&engine, 1), 120.0 / 126.0), "the tempo stays");
        engine.apply(0, Command::SetTempo(1.04));
        assert!(same(tempo(&engine, 1), 120.0 / 126.0), "nothing follows");
    }
}

#[test]
fn a_loaded_track_takes_the_tempo_of_the_one_that_plays() {
    let mut engine = pair(120.0, 0.0);
    engine.apply(0, Command::SetTempo(1.05));
    engine.apply(0, Command::Play);
    run(&mut engine, 10_000);
    for (bpm, want) in [(126.0, 126.0 / 126.0), (100.0, 126.0 / 100.0), (63.0, 1.0)] {
        load(&mut engine, 1, bpm);
        assert!(same(tempo(&engine, 1), want), "{bpm} at {}", tempo(&engine, 1));
        assert!(same(tempo(&engine, 0), 1.05), "the playing deck is left alone");
    }
}

#[test]
fn a_start_before_the_beat_waits_and_one_after_it_starts_at_once() {
    let beat = 24_000.0;
    for (pressed_at, waits) in [(18_000usize, true), (30_000, false)] {
        let mut engine = pair(120.0, 120.0);
        engine.apply(0, Command::Play);
        run(&mut engine, pressed_at);
        engine.apply(1, Command::Play);
        assert_eq!(engine.deck(1).unwrap().is_playing(), !waits);
        if !waits {
            assert!((position(&engine, 1) - 6_000.0).abs() < 1.0, "on into the track");
        }
        run(&mut engine, beat as usize);
        assert!(engine.deck(1).unwrap().is_playing());
        assert!(apart(&engine) < 0.001, "apart {}", apart(&engine));
    }
}

#[test]
fn a_start_finds_the_beat_with_quantize_off_and_from_between_two_beats() {
    let mut engine = pair(120.0, 120.0);
    engine.set_quantize(Quantize {
        play_start: false,
        ..Quantize::default()
    });
    engine.apply(0, Command::Play);
    run(&mut engine, 7_000);
    engine.deck_mut(1).unwrap().seek_frames(12_000.0);
    engine.apply(1, Command::Play);
    run(&mut engine, 24_000);
    assert!(apart(&engine) < 0.001, "apart {}", apart(&engine));
    assert_eq!(engine.sync_mode(), SyncMode::On);
}

#[test]
fn a_waiting_start_does_not_hang_on_a_loop_of_the_other_deck() {
    let mut engine = pair(120.0, 120.0);
    engine.apply(0, Command::Play);
    engine.apply(0, Command::BeatLoop(1.0));
    run(&mut engine, 18_000);
    engine.apply(1, Command::Play);
    assert!(!engine.deck(1).unwrap().is_playing());
    run(&mut engine, 7_000);
    assert!(engine.deck(1).unwrap().is_playing());
    assert!(apart(&engine) < 0.001);
}

#[test]
fn a_half_time_deck_is_not_pulled_around_by_every_other_beat() {
    let mut engine = mixing(140.0, 70.0);
    assert!(same(tempo(&engine, 1), 1.0));
    for _ in 0..400 {
        run(&mut engine, 256);
        let heard = engine.deck(1).unwrap().playback_tempo();
        assert!(same(heard, 1.0), "bent to {heard}");
    }
    assert_eq!(engine.sync_mode(), SyncMode::On);
}

#[test]
fn a_pitch_bend_on_either_deck_makes_sync_semi_and_the_phase_stays() {
    for bent in [0, 1] {
        for command in [Command::Nudge(0.04), Command::Jog(0.04)] {
            let mut engine = mixing(120.0, 120.0);
            for _ in 0..60 {
                engine.apply(bent, command);
                run(&mut engine, 512);
            }
            engine.apply(bent, Command::NudgeRelease);
            run(&mut engine, 48_000);
            assert_eq!(engine.sync_mode(), SyncMode::Semi, "{command:?}");
            let kept = apart(&engine);
            assert!(kept > 0.02);
            run(&mut engine, 96_000);
            assert!((apart(&engine) - kept).abs() < 1e-6, "sync pulled it back");
        }
    }
}

#[test]
fn a_brush_of_the_wheel_leaves_sync_on() {
    let mut engine = mixing(120.0, 120.0);
    engine.apply(1, Command::Jog(0.02));
    run(&mut engine, 48_000);
    assert_eq!(engine.sync_mode(), SyncMode::On);
    assert!(apart(&engine) < 0.011);
}

#[test]
fn a_bend_with_one_deck_playing_leaves_sync_on() {
    let mut engine = pair(120.0, 120.0);
    engine.apply(0, Command::Play);
    engine.apply(0, Command::Nudge(0.1));
    run(&mut engine, 48_000);
    engine.apply(1, Command::Jog(0.5));
    run(&mut engine, 4_800);
    assert_eq!(engine.sync_mode(), SyncMode::On);
}

fn semi() -> Engine {
    let mut engine = mixing(120.0, 126.0);
    engine.apply(1, Command::Nudge(0.05));
    run(&mut engine, 24_000);
    engine.apply(1, Command::NudgeRelease);
    assert_eq!(engine.sync_mode(), SyncMode::Semi);
    engine
}

#[test]
fn semi_goes_off_with_a_press_and_back_on_with_the_next_track() {
    let mut engine = semi();
    engine.apply(0, Command::Sync);
    assert_eq!(engine.sync_mode(), SyncMode::Off);
    load(&mut engine, 1, 130.0);
    assert_eq!(engine.sync_mode(), SyncMode::Off, "off is the DJ's choice");

    let mut engine = semi();
    load(&mut engine, 1, 130.0);
    assert_eq!(engine.sync_mode(), SyncMode::On);
    assert!(same(tempo(&engine, 1), 120.0 / 130.0));
    assert!(same(tempo(&engine, 0), 1.0));
}

#[test]
fn a_tempo_change_on_either_deck_moves_both_in_on_and_semi() {
    for mut engine in [mixing(120.0, 126.0), semi()] {
        let mode = engine.sync_mode();
        let apart_before = beats(&engine, 1) - beats(&engine, 0);
        engine.apply(0, Command::SetTempo(1.05));
        assert!(same(tempo(&engine, 1), 1.0));
        let moves = engine.deck(1).unwrap().tempo_moves();
        engine.apply(1, Command::SetTempo(0.98));
        assert!(same(tempo(&engine, 0), 126.0 * 0.98 / 120.0));
        assert_eq!(engine.deck(1).unwrap().tempo_moves(), moves, "its own fader");
        run(&mut engine, 96_000);
        let apart_after = beats(&engine, 1) - beats(&engine, 0);
        assert!((apart_after - apart_before).abs() < 0.001);
        assert_eq!(engine.sync_mode(), mode);
    }
}

#[test]
fn a_fader_at_standstill_and_back_keeps_the_decks_linked() {
    let mut engine = mixing(140.0, 70.0);
    engine.apply(1, Command::SetTempo(0.0));
    run(&mut engine, 1_000);
    assert!(same(tempo(&engine, 0), 0.0));
    engine.apply(1, Command::SetTempo(1.1));
    assert!(same(tempo(&engine, 0), 1.1));
}

#[test]
fn a_glide_takes_both_decks_along_and_never_jumps_the_one_that_plays() {
    // Asked of the deck that plays, then of the paused one.
    for (asked, to, arrives) in [(0, 1.05, 1.05), (1, 1.0, 1.05)] {
        let mut engine = pair(120.0, 126.0);
        engine.apply(0, Command::Play);
        run(&mut engine, 1_000);
        engine.apply(asked, Command::GlideTempo { to, beats: 4.0 });
        run(&mut engine, 48_000);
        let half = tempo(&engine, 0);
        assert!((1.02..1.03).contains(&half), "half way at {half}");
        run(&mut engine, 60_000);
        assert!(same(tempo(&engine, 0), arrives));
        assert!(same(tempo(&engine, 1), 120.0 * arrives / 126.0));
        assert_eq!(engine.sync_mode(), SyncMode::On);
    }
}

#[test]
fn turning_sync_on_moves_the_deck_whose_button_it_is() {
    for pressed in [0, 1] {
        let mut engine = mixing(120.0, 126.0);
        engine.apply(pressed, Command::Sync);
        engine.apply(0, Command::SetTempo(1.0));
        engine.apply(1, Command::SetTempo(1.0));
        run(&mut engine, 30_000);
        let other = 1 - pressed;
        engine.set_master(Some(pressed));
        let stays = position(&engine, other);
        engine.apply(pressed, Command::Sync);
        assert_eq!(engine.sync_mode(), SyncMode::On);
        assert!(same(tempo(&engine, other), 1.0), "deck {other} is left alone");
        assert_eq!(position(&engine, other), stays);
        assert!(!same(tempo(&engine, pressed), 1.0));
        assert!(apart(&engine) < 0.001, "apart {}", apart(&engine));
    }
}

#[test]
fn turning_sync_on_next_to_a_paused_deck_does_not_jump() {
    let mut engine = pair(120.0, 126.0);
    engine.apply(0, Command::Sync);
    engine.apply(1, Command::SetTempo(1.0));
    engine.apply(0, Command::Play);
    run(&mut engine, 10_000);
    let at = position(&engine, 0);
    engine.apply(0, Command::Sync);
    assert_eq!(position(&engine, 0), at);
    assert!(same(tempo(&engine, 0), 1.05), "it takes the paused tempo");
    assert!(same(tempo(&engine, 1), 1.0));
}

#[test]
fn a_start_at_the_same_tempo_with_sync_off_is_semi() {
    // A double press links the tempos, and the start needs no beat.
    for (second, after) in [(126.0, 120.0 * 1.02 / 126.0), (60.0, 1.02)] {
        let mut engine = pair(120.0, second);
        engine.apply(1, Command::Sync);
        engine.apply(0, Command::Play);
        run(&mut engine, 30_000);
        engine.apply(1, Command::Play);
        assert_eq!(engine.sync_mode(), SyncMode::Semi);
        assert_eq!(position(&engine, 1), 0.0, "it starts where it was");
        engine.apply(0, Command::SetTempo(1.02));
        assert!(same(tempo(&engine, 1), after));
    }
    let mut engine = pair(120.0, 126.0);
    engine.apply(1, Command::Sync);
    engine.apply(1, Command::SetTempo(1.0));
    engine.apply(0, Command::Play);
    run(&mut engine, 30_000);
    engine.apply(1, Command::Play);
    assert_eq!(engine.sync_mode(), SyncMode::Off, "another tempo stays free");
}

#[test]
fn a_scratch_ends_on_the_beat_and_leaves_sync_on() {
    let mut engine = mixing(120.0, 120.0);
    engine.apply(1, Command::Scratch(-1.5));
    run(&mut engine, 3_000);
    engine.apply(1, Command::ScratchRelease);
    assert!(apart(&engine) < 0.001, "apart {}", apart(&engine));
    assert_eq!(engine.sync_mode(), SyncMode::On);
}

#[test]
fn a_hot_cue_lands_on_the_beat_early_or_late() {
    for pressed_at in [0.2, 0.7] {
        let mut engine = mixing(120.0, 120.0);
        let pad = CueSlot::Hot(0);
        engine.deck_mut(1).unwrap().restore_cue(pad, 240_000.0);
        let phase = beats(&engine, 0).rem_euclid(1.0);
        run(&mut engine, ((1.0 + pressed_at - phase) * 24_000.0) as usize);
        engine.apply(1, Command::JumpCue(pad));
        run(&mut engine, 24_000);
        assert!(beats(&engine, 1) > 10.0, "it jumped");
        assert!(apart(&engine) < 0.001, "pressed at {pressed_at}: {}", apart(&engine));
    }
}

#[test]
fn the_cue_button_stops_exactly_on_the_cue() {
    let mut engine = mixing(120.0, 120.0);
    engine
        .deck_mut(1)
        .unwrap()
        .restore_cue(CueSlot::Main, 5_000.0);
    engine.apply(1, Command::CuePress);
    run(&mut engine, 24_000);
    assert!(!engine.deck(1).unwrap().is_playing());
    assert_eq!(position(&engine, 1), 5_000.0);
}

#[test]
fn a_cue_hold_is_not_bent_and_play_during_it_finds_the_beat() {
    let mut engine = pair(120.0, 120.0);
    engine.apply(0, Command::Play);
    run(&mut engine, 8_000);
    engine.deck_mut(1).unwrap().restore_cue(CueSlot::Main, 0.0);
    engine.apply(1, Command::CuePress);
    run(&mut engine, 5_120);
    assert!((position(&engine, 1) - 5_120.0).abs() < 1.0, "as recorded");
    engine.apply(1, Command::Play);
    assert!(apart(&engine) < 0.001);
    engine.apply(1, Command::CueRelease);
    assert!(engine.deck(1).unwrap().is_playing());
}

#[test]
fn a_grid_that_arrives_while_both_play_moves_nothing() {
    for (bpm, mode) in [(120.0, SyncMode::Semi), (126.0, SyncMode::Off)] {
        let mut engine = mixing(120.0, 0.0);
        assert_eq!(engine.sync_mode(), SyncMode::On);
        let at = position(&engine, 1);
        engine.apply(1, Command::SetGrid(Some(BeatGrid { bpm, origin: 0.0 })));
        assert_eq!(position(&engine, 1), at);
        assert!(same(tempo(&engine, 1), 1.0));
        assert_eq!(engine.sync_mode(), mode);
    }
}

#[test]
fn the_master_is_the_deck_that_leads_the_mix() {
    let mut engine = pair(120.0, 120.0);
    run(&mut engine, 256);
    assert_eq!(engine.master(), None);
    engine.apply(1, Command::Play);
    run(&mut engine, 256);
    assert_eq!(engine.master(), Some(1), "the only one that plays");

    engine.apply(0, Command::SetGain(0.0));
    engine.apply(0, Command::Play);
    run(&mut engine, 30_000);
    assert_eq!(engine.master(), Some(1));
    engine.apply(0, Command::SetGain(1.0));
    run(&mut engine, 256);
    assert_eq!(engine.master(), Some(1), "as loud is not louder");
    engine.apply(1, Command::SetGain(0.9));
    run(&mut engine, 256);
    assert_eq!(engine.master(), Some(1), "a little is not clearly");
    engine.apply(1, Command::SetGain(0.6));
    run(&mut engine, 256);
    assert_eq!(engine.master(), Some(0));
    engine.apply(1, Command::SetGain(1.0));
    run(&mut engine, 256);
    assert_eq!(engine.master(), Some(0), "it does not flip back");
    engine.apply(0, Command::SetCrossfader(1.0));
    run(&mut engine, 256);
    assert_eq!(engine.master(), Some(1), "the crossfader counts");

    engine.apply(1, Command::Pause);
    run(&mut engine, 256);
    assert_eq!(engine.master(), Some(0), "silent, but the only one");
    engine.apply(0, Command::Pause);
    run(&mut engine, 256);
    assert_eq!(engine.master(), Some(0), "the last one stays");
}

#[test]
fn choosing_the_master_changes_it_and_does_not_lock_it() {
    let mut engine = mixing(120.0, 120.0);
    let master_after = |engine: &mut Engine, deck: usize, command: Command| {
        engine.apply(deck, command);
        run(engine, 1_000);
        engine.master()
    };
    assert_eq!(engine.master(), Some(0));
    assert_eq!(master_after(&mut engine, 1, Command::SetMaster), Some(1));
    assert_eq!(
        master_after(&mut engine, 1, Command::SetGain(0.5)),
        Some(0),
        "the other one becomes clearly louder"
    );

    // Deck 0 is louder already, so it does not take the master straight back.
    assert_eq!(master_after(&mut engine, 1, Command::SetMaster), Some(1));
    assert_eq!(master_after(&mut engine, 1, Command::SetGain(0.3)), Some(1));
    assert_eq!(master_after(&mut engine, 1, Command::SetGain(1.0)), Some(1));
    assert_eq!(
        master_after(&mut engine, 1, Command::SetGain(0.3)),
        Some(0),
        "louder again after they were level"
    );

    assert_eq!(master_after(&mut engine, 1, Command::SetMaster), Some(1));
    assert_eq!(
        master_after(&mut engine, 1, Command::Pause),
        Some(0),
        "the chosen deck stops"
    );
}

#[test]
fn a_paused_deck_chosen_as_master_keeps_it_until_it_has_played() {
    let mut engine = pair(120.0, 120.0);
    engine.apply(0, Command::Play);
    run(&mut engine, 1_000);
    engine.apply(1, Command::SetMaster);
    run(&mut engine, 1_000);
    assert_eq!(engine.master(), Some(1));
    engine.apply(1, Command::Play);
    run(&mut engine, 48_000);
    assert_eq!(engine.master(), Some(1));
    engine.apply(1, Command::Pause);
    run(&mut engine, 256);
    assert_eq!(engine.master(), Some(0));

    engine.apply(1, Command::SetMaster);
    run(&mut engine, 256);
    load(&mut engine, 1, 124.0);
    run(&mut engine, 256);
    assert_eq!(engine.master(), Some(0), "another track ends the choice");
}
