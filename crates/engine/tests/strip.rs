//! What the settings strip asks of a deck: marks put by hand, a grid edited
//! while the deck plays, a tempo that glides, and a loop that starts itself.

mod solo;

use std::f64::consts::PI;

use dj_engine::{Audio, BeatGrid, Command, CueSlot, Engine, SyncMode};
use solo::Deck;

const RATE: u32 = 48_000;
/// One beat at 120 BPM.
const BEAT: f64 = 24_000.0;
const PAD: CueSlot = CueSlot::Hot(2);

fn tone(frequency: f64, seconds: u32) -> Audio {
    let frames = (0..seconds * RATE)
        .map(|i| {
            let value = (2.0 * PI * frequency * f64::from(i) / f64::from(RATE)).sin() as f32;
            [value, value]
        })
        .collect();
    Audio::from_frames(RATE, frames)
}

fn grid(bpm: f64, origin: f64) -> Option<BeatGrid> {
    Some(BeatGrid { bpm, origin })
}

fn deck() -> Deck {
    let mut deck = Deck::new();
    deck.load(tone(440.0, 20));
    deck.set_grid(grid(120.0, 0.0));
    deck
}

fn place(start: f64, end: Option<f64>, auto: bool) -> Command {
    Command::PlaceCue {
        slot: PAD,
        start,
        end,
        auto,
    }
}

/// Largest step between two samples. A 440 Hz sine at full scale steps by
/// 0.058 on its own, so anything well above that is a click.
fn roughest(output: &[[f32; 2]]) -> f32 {
    output
        .windows(2)
        .map(|pair| (pair[1][0] - pair[0][0]).abs())
        .fold(0.0, f32::max)
}

fn two_synced() -> Engine {
    let mut engine = Engine::new(RATE);
    for index in 0..2 {
        let deck = engine.deck_mut(index).unwrap();
        deck.load(tone(440.0, 30));
        deck.set_grid(grid(120.0, 0.0));
        deck.play();
    }
    // Off, and on again for deck 1.
    engine.apply(1, Command::Sync);
    engine.apply(1, Command::Sync);
    engine.process(&mut vec![[0.0; 2]; 4_096]);
    engine
}

#[test]
fn a_mark_goes_where_it_is_put_and_the_playhead_stays() {
    let mut deck = deck();
    deck.apply(Command::SetCueSnap(0.05));
    deck.seek_frames(5_000.0);
    deck.apply(place(BEAT + 100.5, None, false));
    assert_eq!(deck.cue(PAD), Some(BEAT + 100.5), "nothing snaps");
    deck.apply(place(BEAT, Some(BEAT * 3.0), true));
    assert_eq!(deck.pad(2).and_then(|pad| pad.end), Some(BEAT * 3.0));
    assert!(deck.pad(2).is_some_and(|pad| pad.auto));
    assert_eq!(deck.position_frames(), 5_000.0);
    assert!(deck.loop_region().is_none());

    for (start, end) in [(BEAT, Some(BEAT)), (f64::NAN, None), (1e9, None), (BEAT, Some(1e9))] {
        deck.apply(place(start, end, false));
    }
    assert_eq!(deck.cue(PAD), Some(BEAT), "a bad range changes nothing");
    assert_eq!(deck.pad(2).and_then(|pad| pad.end), Some(BEAT * 3.0));

    deck.apply(place(BEAT, None, true));
    assert!(deck.pad(2).and_then(|pad| pad.end).is_none() && !deck.pad(2).is_some_and(|pad| pad.auto));
    deck.apply(Command::ClearCue(PAD));
    assert!(deck.cue(PAD).is_none());
}

#[test]
fn an_auto_loop_starts_at_its_in_point_without_a_click() {
    for key_lock in [false, true] {
        let mut deck = deck();
        deck.set_key_lock(key_lock);
        deck.set_tempo(if key_lock { 1.03 } else { 1.0 });
        // The in point is off the sine's period, so a blend from the out
        // point would be heard.
        let (start, end) = (BEAT + 37.0, BEAT * 3.0 + 70.0);
        deck.apply(place(start, Some(end), true));
        deck.seek_frames(BEAT - 6_000.0);
        deck.play();
        let mut output = Vec::new();
        let mut chunk = [[0.0f32; 2]; 256];
        while deck.loop_region().is_none() {
            deck.process(&mut chunk, RATE);
            output.extend_from_slice(&chunk);
            assert!(output.len() < 48_000, "the loop never started");
        }
        assert_eq!(deck.loop_region(), Some((start, end)));
        assert!(deck.position_frames() - start < 300.0);
        for _ in 0..40 {
            deck.process(&mut chunk, RATE);
            output.extend_from_slice(&chunk);
        }
        let settled = if key_lock { 4_096 } else { 1 };
        let rough = roughest(&output[settled..]);
        assert!(rough < 0.09, "key lock {key_lock}: {rough}");
        let mut lap = vec![[0.0f32; 2]; (BEAT * 2.0) as usize];
        deck.process(&mut lap, RATE);
        assert!(deck.position_frames() < end, "it goes round");

        // Out of the loop it stays out, until the playhead comes by again.
        deck.apply(Command::ClearLoop);
        deck.process(&mut vec![[0.0f32; 2]; 24_000], RATE);
        assert!(deck.loop_region().is_none());
        deck.seek_frames(start);
        deck.process(&mut chunk, RATE);
        assert!(deck.loop_region().is_some(), "from the in point itself");
    }
}

#[test]
fn a_scratch_across_the_in_point_does_not_start_an_auto_loop() {
    let mut deck = deck();
    deck.apply(place(BEAT, Some(BEAT * 2.0), true));
    deck.seek_frames(BEAT - 50.0);
    deck.play();
    deck.apply(Command::Scratch(2.0));
    deck.process(&mut vec![[0.0f32; 2]; 256], RATE);
    assert!(deck.position_frames() > BEAT);
    assert!(deck.loop_region().is_none());
}

#[test]
fn a_pad_whose_loop_is_on_takes_a_new_length_at_once() {
    let mut deck = deck();
    deck.apply(place(BEAT, Some(BEAT * 5.0), false));
    deck.play();
    deck.apply(Command::SetQuantize(dj_engine::Quantize {
        cue_jump: false,
        ..Default::default()
    }));
    deck.apply(Command::JumpCue(PAD));
    let at = deck.position_frames();
    deck.apply(place(BEAT, Some(BEAT * 3.0), false));
    assert_eq!(deck.loop_region(), Some((BEAT, BEAT * 3.0)));
    assert_eq!(deck.position_frames(), at);
    deck.apply(place(BEAT * 2.0, Some(BEAT * 4.0), false));
    assert_eq!(
        deck.loop_region(),
        Some((BEAT, BEAT * 3.0)),
        "a new in point waits for the next start"
    );
}

#[test]
fn a_glide_arrives_over_its_beats_and_the_fader_ends_it() {
    let mut engine = two_synced();
    engine.apply(1, Command::GlideTempo { to: 1.06, beats: 4.0 });
    let deck = engine.deck(1).unwrap();
    assert!(deck.is_gliding());
    let mut buffer = vec![[0.0; 2]; 48_000];
    let before = deck.tempo_moves();
    engine.process(&mut buffer);
    let half = engine.deck(1).unwrap().tempo();
    assert!((1.025..1.035).contains(&half), "half way at {half}");
    assert!(engine.deck(1).unwrap().tempo_moves() > before);
    engine.process(&mut buffer);
    let deck = engine.deck(1).unwrap();
    assert_eq!(deck.tempo(), 1.06);
    assert!(!deck.is_gliding());

    engine.apply(1, Command::GlideTempo { to: 1.0, beats: 4.0 });
    engine.process(&mut buffer[..4_800]);
    let moves = engine.deck(1).unwrap().tempo_moves();
    engine.apply(1, Command::SetTempo(1.02));
    engine.process(&mut buffer[..4_800]);
    let deck = engine.deck(1).unwrap();
    assert_eq!((deck.tempo(), deck.is_gliding()), (1.02, false), "the fader takes it");
    assert_eq!(deck.tempo_moves(), moves, "the fader is not a move away from it");

    engine.apply(0, Command::Pause);
    engine.apply(1, Command::Pause);
    engine.apply(1, Command::GlideTempo { to: 1.0, beats: 16.0 });
    assert_eq!(engine.deck(1).unwrap().tempo(), 1.0, "paused, it is at once");
}

#[test]
fn moving_the_grid_does_not_bend_a_synced_deck() {
    for edited in [0, 1] {
        let mut engine = two_synced();
        engine.apply(edited, Command::SetGrid(grid(120.0, 6_000.0)));
        let mut buffer = vec![[0.0; 2]; 512];
        for _ in 0..100 {
            engine.process(&mut buffer);
            let heard = engine.deck(1).unwrap().playback_tempo();
            assert!((heard - 1.0).abs() < 1e-9, "deck {edited}: bent to {heard}");
        }
        assert_eq!(engine.sync_mode(), SyncMode::On);
        // Sync off and on again is how the new grid is lined up.
        let before = engine.deck(1).unwrap().position_frames();
        engine.apply(1, Command::Sync);
        engine.apply(1, Command::Sync);
        let moved = (engine.deck(1).unwrap().position_frames() - before).abs();
        assert!((moved - 6_000.0).abs() < 1.0, "moved {moved}");
    }
}

#[test]
fn a_corrected_bpm_matches_again_and_a_different_one_lets_go() {
    let mut engine = two_synced();
    engine.apply(1, Command::SetGrid(grid(121.0, 0.0)));
    let deck = engine.deck(1).unwrap();
    assert!((deck.tempo() - 120.0 / 121.0).abs() < 1e-9);
    assert_eq!(engine.sync_mode(), SyncMode::On);
    let matched = deck.tempo();
    let mut buffer = vec![[0.0; 2]; 512];
    for _ in 0..200 {
        engine.process(&mut buffer);
        let heard = engine.deck(1).unwrap().playback_tempo();
        assert!((heard - matched).abs() < 1e-6, "bent to {heard}");
    }
    engine.apply(1, Command::SetGrid(grid(242.0, 0.0)));
    assert_eq!(engine.sync_mode(), SyncMode::On, "double is the same tempo");
    assert!((engine.deck(1).unwrap().tempo() - matched).abs() < 1e-9);
    engine.apply(1, Command::SetGrid(grid(150.0, 0.0)));
    let deck = engine.deck(1).unwrap();
    assert_eq!(engine.sync_mode(), SyncMode::Off);
    assert!((deck.tempo() - matched).abs() < 1e-9, "the speed stays");
}
