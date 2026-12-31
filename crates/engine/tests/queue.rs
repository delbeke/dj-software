//! One track after another: a deck that waits for the end of the other.

use std::f64::consts::PI;

use dj_engine::{Audio, BeatGrid, Command, CueSlot, Engine, Pad, SyncMode};

const RATE: u32 = 48_000;

fn level(value: f32, sample_rate: u32, frames: usize) -> Audio {
    Audio::from_frames(sample_rate, vec![[value, value]; frames])
}

fn sine(frequency: f64, frames: usize) -> Audio {
    let frames = (0..frames)
        .map(|i| {
            let value = (2.0 * PI * frequency * i as f64 / f64::from(RATE)).sin() as f32;
            [value, value]
        })
        .collect();
    Audio::from_frames(RATE, frames)
}

/// Both decks loaded and the first one playing, with the crossfader out of the way.
fn pair(first: Audio, second: Audio) -> Engine {
    let mut engine = Engine::new(RATE);
    engine.deck_mut(0).unwrap().load(first);
    engine.deck_mut(1).unwrap().load(second);
    engine.deck_mut(0).unwrap().play();
    engine
}

fn queued(first: Audio, second: Audio) -> Engine {
    let mut engine = pair(first, second);
    engine.apply(1, Command::QueueAtEnd);
    assert_eq!(engine.queued_deck(), Some(1));
    engine
}

fn run(engine: &mut Engine, frames: usize, buffer: usize) -> Vec<f32> {
    let mut out = vec![[0.0; 2]; frames];
    for part in out.chunks_mut(buffer) {
        engine.process(part);
    }
    out.iter().map(|frame| frame[0]).collect()
}

fn playing(engine: &Engine) -> [bool; 2] {
    [0, 1].map(|deck| engine.deck(deck).unwrap().is_playing())
}

#[test]
fn the_next_track_starts_on_the_sample_where_the_last_one_ends() {
    for buffer in [64, 250, 256, 480, 3_000] {
        let mut engine = queued(level(0.5, RATE, 10_007), level(0.25, RATE, 48_000));
        let out = run(&mut engine, 12_000, buffer);
        let centre = std::f32::consts::FRAC_1_SQRT_2;
        for (at, got) in out.iter().enumerate() {
            let want = centre * if at < 10_007 { 0.5 } else { 0.25 };
            assert!((got - want).abs() < 1e-3, "{buffer}: frame {at} is {got}, not {want}");
        }
        assert_eq!(playing(&engine), [false, true]);
        assert_eq!(engine.queued_deck(), None);
    }
}

#[test]
fn another_rate_and_tempo_leave_no_gap_either() {
    let mut engine = queued(level(0.5, 44_100, 9_001), level(0.25, RATE, 48_000));
    // With sync on the other deck would take the tempo as well.
    engine.turn_sync_off();
    engine.apply(0, Command::SetTempo(1.04));
    let ends = (9_001.0 / (1.04 * 44_100.0 / f64::from(RATE))).ceil();
    run(&mut engine, 12_000, 256);
    let at = engine.deck(1).unwrap().position_frames();
    assert!((at - (12_000.0 - ends)).abs() <= 1.0, "{at}");
}

#[test]
fn it_starts_where_it_stands_and_not_at_its_main_cue() {
    let mut engine = pair(level(0.5, RATE, 5_000), level(0.25, RATE, 48_000));
    let next = engine.deck_mut(1).unwrap();
    next.restore_cue(CueSlot::Main, 20_000.0);
    next.seek_frames(300.0);
    engine.apply(1, Command::QueueAtEnd);
    run(&mut engine, 6_000, 256);
    let next = engine.deck(1).unwrap();
    assert_eq!(next.position_frames(), 1_300.0);
    assert_eq!(next.cue(CueSlot::Main), Some(20_000.0));
}

#[test]
fn it_waits_for_no_beat_takes_no_tempo_and_turns_sync_off() {
    let mut engine = pair(level(0.5, RATE, 5_000), level(0.25, RATE, 48_000));
    for (deck, bpm) in [(0, 120.0), (1, 126.0)] {
        engine
            .deck_mut(deck)
            .unwrap()
            .set_grid(Some(BeatGrid { bpm, origin: 700.0 }));
    }
    assert_eq!(engine.sync_mode(), SyncMode::On);
    engine.apply(1, Command::QueueAtEnd);
    run(&mut engine, 6_000, 256);
    assert_eq!(engine.sync_mode(), SyncMode::Off);
    let next = engine.deck(1).unwrap();
    assert_eq!(next.tempo(), 1.0);
    assert_eq!(next.position_frames(), 1_000.0);
}

#[test]
fn a_deck_queued_after_the_end_still_starts() {
    let mut engine = pair(level(0.5, RATE, 1_000), level(0.25, RATE, 48_000));
    run(&mut engine, 2_000, 256);
    assert_eq!(playing(&engine), [false, false]);
    engine.apply(1, Command::QueueAtEnd);
    run(&mut engine, 256, 256);
    assert_eq!(playing(&engine), [false, true]);
}

#[test]
fn a_pause_and_a_loop_make_it_wait_longer() {
    let mut engine = queued(level(0.5, RATE, 5_000), level(0.25, RATE, 48_000));
    run(&mut engine, 1_000, 256);
    engine.apply(0, Command::Pause);
    run(&mut engine, 9_000, 256);
    assert_eq!(playing(&engine), [false, false]);
    engine.apply(0, Command::Play);
    engine.deck_mut(0).unwrap().set_loop(1_000.0, 3_000.0);
    run(&mut engine, 9_000, 256);
    assert_eq!(playing(&engine), [true, false]);
    engine.apply(0, Command::ClearLoop);
    run(&mut engine, 5_000, 256);
    assert_eq!(playing(&engine), [false, true]);
}

#[test]
fn a_hand_on_either_deck_drops_it() {
    let fresh = || queued(level(0.5, RATE, 5_000), level(0.25, RATE, 48_000));

    let mut engine = fresh();
    engine.apply(0, Command::ClearQueue);
    run(&mut engine, 6_000, 256);
    assert_eq!(playing(&engine), [false, false], "cleared");

    for deck in 0..2 {
        let mut engine = fresh();
        engine.deck_mut(deck).unwrap().load(level(0.1, RATE, 400));
        engine.loaded(deck);
        assert_eq!(engine.queued_deck(), None, "another track on deck {deck}");
    }

    let mut engine = fresh();
    engine.deck_mut(1).unwrap().play();
    run(&mut engine, 256, 256);
    assert_eq!(engine.queued_deck(), None, "started by hand");
    engine.apply(1, Command::QueueAtEnd);
    assert_eq!(engine.queued_deck(), None, "a deck that plays does not wait");
}

#[test]
fn a_skip_fades_the_old_track_out_and_starts_the_next_at_once() {
    let mut engine = queued(sine(220.0, 96_000), level(0.0, RATE, 96_000));
    run(&mut engine, 10_000, 256);
    engine.apply(0, Command::FadeOut(0.5));
    let out = run(&mut engine, 30_000, 256);
    assert_eq!(engine.deck(1).unwrap().position_frames(), 30_000.0);
    let steepest = 2.0 * (PI * 220.0 / f64::from(RATE)).sin() as f32;
    let step = out.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
    assert!(step <= steepest, "{step} is a click");
    let peak = |part: &[f32]| part.iter().fold(0.0f32, |top, s| top.max(s.abs()));
    assert!(peak(&out[..500]) > 0.65);
    assert!((0.3..0.4).contains(&peak(&out[11_800..12_200])), "half way");
    assert_eq!(peak(&out[24_000..]), 0.0);
    assert_eq!(playing(&engine), [false, true]);

    // The fade is over with the track: the next start is at full level.
    engine.apply(0, Command::Play);
    assert!(peak(&run(&mut engine, 1_000, 256)) > 0.65);
}

#[test]
fn a_skip_works_while_the_old_track_is_paused() {
    let mut engine = queued(level(0.5, RATE, 48_000), level(0.25, RATE, 48_000));
    engine.apply(0, Command::Pause);
    engine.apply(0, Command::FadeOut(0.5));
    run(&mut engine, 256, 256);
    assert_eq!(playing(&engine), [false, true]);
}

#[test]
fn a_track_that_ends_while_it_fades_leaves_no_fade_behind() {
    let mut engine = pair(level(0.5, RATE, 2_000), level(0.0, RATE, 48_000));
    engine.apply(0, Command::FadeOut(0.5));
    run(&mut engine, 3_000, 256);
    engine.apply(0, Command::SeekFrames(0.0));
    engine.apply(0, Command::Play);
    let out = run(&mut engine, 1_000, 256);
    assert!(out.iter().all(|s| *s > 0.35), "{:?}", &out[..4]);
    assert!(engine.deck(0).unwrap().is_playing());
}

#[test]
fn a_track_can_pass_its_auto_loops_and_keep_them() {
    let mut engine = pair(level(0.5, RATE, 48_000), level(0.0, RATE, 100));
    let pad = Pad {
        auto: true,
        ..Pad::hot_loop(2_000.0, 4_000.0)
    };
    let deck = engine.deck_mut(0).unwrap();
    deck.set_pad(0, pad);
    deck.set_auto_loops(false);
    run(&mut engine, 10_000, 256);
    let deck = engine.deck_mut(0).unwrap();
    assert_eq!(deck.position_frames(), 10_000.0);
    assert_eq!(deck.pad(0), Some(pad));

    // Another track has them on again.
    deck.load(level(0.5, RATE, 48_000));
    deck.play();
    run(&mut engine, 10_000, 256);
    assert_eq!(engine.deck(0).unwrap().loop_region(), Some((2_000.0, 4_000.0)));
}
