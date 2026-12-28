//! Two decks, heard from the outside: a buffer in, a buffer out.

mod solo;

use std::f64::consts::PI;

use dj_engine::{phase_error, Audio, BeatGrid, Command, CueSlot, Engine, Playhead, SyncMode, Pad};
use solo::Deck;

fn tone(frequency: f64, sample_rate: u32, frames: u32) -> Audio {
    let mut samples = Vec::with_capacity(frames as usize);
    for i in 0..frames {
        let value = (2.0 * PI * frequency * i as f64 / sample_rate as f64).sin() as f32;
        samples.push([value, value]);
    }
    Audio::from_frames(sample_rate, samples)
}

fn silence(sample_rate: u32, frames: u32) -> Audio {
    Audio::from_frames(sample_rate, vec![[0.0, 0.0]; frames as usize])
}

fn grid(bpm: f64) -> BeatGrid {
    BeatGrid { bpm, origin: 0.0 }
}

#[test]
fn a_channel_fader_at_zero_silences_that_deck() {
    let rate = 48_000;
    let mut engine = Engine::new(rate);
    engine.deck_mut(0).unwrap().load(tone(440.0, rate, rate));
    engine.deck_mut(0).unwrap().play();
    engine.set_crossfader(0.0);
    engine.apply(0, Command::SetGain(0.0));

    // The fader glides to zero in 10 ms.
    engine.process(&mut vec![[0.0; 2]; 480]);
    let mut output = vec![[0.0; 2]; 200];
    engine.process(&mut output);
    assert!(output.iter().all(|frame| *frame == [0.0, 0.0]));
    assert_eq!(engine.gain(0), 0.0);
}

#[test]
fn the_crossfader_pans_between_the_two_decks() {
    let rate = 48_000;
    let mut engine = Engine::new(rate);
    let source = tone(440.0, rate, rate);
    engine.deck_mut(0).unwrap().load(source.clone());
    engine.deck_mut(1).unwrap().load(silence(rate, rate));
    engine.deck_mut(0).unwrap().play();
    engine.deck_mut(1).unwrap().play();

    engine.set_crossfader(0.0);
    let mut left = vec![[0.0; 2]; 1_000];
    engine.process(&mut left);
    for (got, want) in left.iter().zip(source.frames.iter()) {
        assert!((got[0] - want[0]).abs() < 1e-4, "{got:?} != {want:?}");
    }

    engine.set_crossfader(1.0);
    let mut right = vec![[0.0; 2]; 1_000];
    engine.process(&mut right);
    assert!(right
        .iter()
        .all(|frame| frame[0].abs() < 1e-5 && frame[1].abs() < 1e-5));

    engine.set_crossfader(0.5);
    let mut centre = vec![[0.0; 2]; 200];
    engine.process(&mut centre);
    let expect = (PI as f32 / 4.0).cos();
    let at = engine.deck(0).unwrap().position_frames() as usize - 200;
    for (index, frame) in centre.iter().enumerate() {
        let want = source.frames[at + index][0] * expect;
        assert!((frame[0] - want).abs() < 1e-4, "centre mix");
    }
}

#[test]
fn a_cue_stores_the_playhead_and_a_late_press_waits() {
    let rate = 48_000;
    let mut deck = Deck::new();
    deck.load(tone(440.0, rate, rate * 2));
    deck.set_grid(Some(grid(120.0)));

    deck.seek_frames(1_234.0);
    deck.apply(Command::ToggleCue(CueSlot::Main));
    assert_eq!(deck.cue(CueSlot::Main), Some(1_234.0));

    deck.seek_frames(100.0);
    deck.apply(Command::ToggleCue(CueSlot::Hot(0)));
    deck.seek_frames(18_000.0);
    deck.play();
    deck.apply(Command::JumpCue(CueSlot::Hot(0)));
    assert!(
        (deck.position_frames() - 18_000.0).abs() < 1e-6,
        "a press in the second half must not seek yet"
    );

    let mut early = vec![[0.0; 2]; 3_000];
    deck.process(&mut early, rate);
    assert!(
        (deck.position_frames() - 21_000.0).abs() < 1.0,
        "audio should keep running, position {}",
        deck.position_frames()
    );

    let mut rest = vec![[0.0; 2]; 3_001];
    deck.process(&mut rest, rate);
    assert!(
        (deck.position_frames() - 101.0).abs() < 2.0,
        "the cue should land on the beat, position {}",
        deck.position_frames()
    );
    assert!(deck.is_playing(), "a hot cue keeps the deck playing");
}

#[test]
fn the_cue_button_returns_and_pauses_when_the_jump_lands() {
    let rate = 48_000;
    let mut deck = Deck::new();
    deck.load(tone(440.0, rate, rate * 2));
    deck.set_grid(Some(grid(120.0)));
    deck.seek_frames(1_234.0);
    deck.apply(Command::ToggleCue(CueSlot::Main));

    deck.seek_frames(1_000.0);
    deck.play();
    deck.apply(Command::ReturnToCue);
    assert!(
        (deck.position_frames() - 1_234.0).abs() < 1e-6,
        "an early press returns at once"
    );
    assert!(!deck.is_playing(), "an early press pauses on the cue");

    deck.seek_frames(18_000.0);
    deck.play();
    deck.apply(Command::ReturnToCue);
    assert!(
        (deck.position_frames() - 18_000.0).abs() < 1e-6,
        "a press in the second half must not seek yet"
    );
    assert!(deck.is_playing(), "the rest of the division still plays");

    let mut early = vec![[0.0; 2]; 3_000];
    deck.process(&mut early, rate);
    assert!(deck.is_playing());

    let mut rest = vec![[0.0; 2]; 3_001];
    deck.process(&mut rest, rate);
    assert!(
        (deck.position_frames() - 1_234.0).abs() < 2.0,
        "the cue should land, position {}",
        deck.position_frames()
    );
    assert!(!deck.is_playing(), "the deck pauses once the cue lands");
}

#[test]
fn a_pad_press_stores_an_empty_pad_and_jumps_to_a_set_one() {
    let rate = 48_000;
    let pad = CueSlot::Hot(3);
    let mut engine = Engine::new(rate);
    engine.deck_mut(0).unwrap().load(tone(440.0, rate, rate * 2));
    engine.deck_mut(0).unwrap().set_grid(Some(grid(120.0)));

    engine.apply(0, Command::SeekFrames(1_234.0));
    engine.apply(0, Command::PressCue(pad));
    assert_eq!(engine.deck(0).unwrap().cue(pad), Some(1_234.0));

    engine.apply(0, Command::SeekFrames(30_000.0));
    engine.apply(0, Command::PressCue(pad));
    let deck = engine.deck(0).unwrap();
    assert_eq!(deck.cue(pad), Some(1_234.0), "a set pad keeps its cue");
    assert_eq!(deck.position_frames(), 1_234.0);

    // Clearing works on a set pad and leaves an empty one empty.
    engine.apply(0, Command::ClearCue(pad));
    engine.apply(0, Command::ClearCue(pad));
    assert_eq!(engine.deck(0).unwrap().cue(pad), None);
}

#[test]
fn clearing_a_pad_drops_a_late_press_that_still_waits() {
    let rate = 48_000;
    let pad = CueSlot::Hot(0);
    for clear in [false, true] {
        let mut engine = Engine::new(rate);
        engine.deck_mut(0).unwrap().load(tone(440.0, rate, rate * 2));
        engine.deck_mut(0).unwrap().set_grid(Some(grid(120.0)));
        let mut quantize = engine.deck(0).unwrap().quantize();
        quantize.cue_set = true;
        engine.apply(0, Command::SetQuantize(quantize));
        engine.apply(0, Command::SeekFrames(18_000.0));
        engine.apply(0, Command::Play);
        engine.apply(0, Command::PressCue(pad));
        assert_eq!(engine.deck(0).unwrap().cue(pad), None, "it waits for the beat");
        if clear {
            engine.apply(0, Command::ClearCue(pad));
        }
        engine.process(&mut vec![[0.0; 2]; 8_000]);
        assert_eq!(engine.deck(0).unwrap().cue(pad).is_none(), clear);
    }
}

#[test]
fn a_memory_cue_sets_clears_and_jumps() {
    let rate = 48_000;
    let mut deck = Deck::new();
    deck.load(tone(440.0, rate, rate * 2));
    deck.set_grid(Some(grid(120.0)));

    deck.seek_frames(1_234.0);
    deck.apply(Command::ToggleCue(CueSlot::Memory(0)));
    assert_eq!(deck.cue(CueSlot::Memory(0)), Some(1_234.0));

    deck.seek_frames(4_000.0);
    deck.apply(Command::ToggleCue(CueSlot::Memory(1)));
    assert_eq!(deck.cue(CueSlot::Memory(1)), Some(4_000.0));
    deck.apply(Command::ToggleCue(CueSlot::Memory(
        dj_engine::MEMORY_CUES as u8,
    )));
    assert_eq!(deck.cue(CueSlot::Memory(0)), Some(1_234.0));
    assert_eq!(deck.cue(CueSlot::Memory(1)), Some(4_000.0));

    deck.apply(Command::ClearCue(CueSlot::Memory(0)));
    assert_eq!(deck.cue(CueSlot::Memory(0)), None);
    assert_eq!(deck.cue(CueSlot::Memory(1)), Some(4_000.0));
    deck.seek_frames(500.0);
    deck.apply(Command::JumpCue(CueSlot::Memory(0)));
    assert!(
        (deck.position_frames() - 500.0).abs() < 1e-6,
        "an empty memory cue does not jump"
    );

    deck.seek_frames(18_000.0);
    deck.play();
    deck.apply(Command::JumpCue(CueSlot::Memory(1)));
    assert!(
        (deck.position_frames() - 18_000.0).abs() < 1e-6,
        "a press in the second half must not seek yet"
    );
    let mut early = vec![[0.0; 2]; 3_000];
    deck.process(&mut early, rate);
    assert!(
        (deck.position_frames() - 21_000.0).abs() < 1.0,
        "audio should keep running, position {}",
        deck.position_frames()
    );
    let mut rest = vec![[0.0; 2]; 3_001];
    deck.process(&mut rest, rate);
    assert!(
        (deck.position_frames() - 4_001.0).abs() < 2.0,
        "the memory cue should land on its frame, position {}",
        deck.position_frames()
    );
}

#[test]
fn a_late_cue_set_stores_the_playhead_at_the_beat() {
    let rate = 48_000;
    let mut deck = Deck::new();
    deck.load(tone(440.0, rate, rate * 2));
    deck.set_grid(Some(grid(120.0)));
    deck.seek_frames(18_000.0);
    deck.play();

    deck.apply(Command::ToggleCue(CueSlot::Hot(2)));
    assert_eq!(deck.cue(CueSlot::Hot(2)), None, "a late press waits");
    let mut out = vec![[0.0; 2]; 7_000];
    deck.process(&mut out, rate);
    let stored = deck.cue(CueSlot::Hot(2)).expect("cue stored at the beat");
    assert!((stored - 24_000.0).abs() < 1.0, "stored at {stored}");
}

#[test]
fn a_beat_jump_moves_by_whole_beats_and_a_late_press_waits() {
    let rate = 48_000;
    let beat = 24_000.0;
    let mut deck = Deck::new();
    deck.load(tone(440.0, rate, rate * 10));
    deck.set_grid(Some(grid(120.0)));
    deck.seek_frames(1_000.0);
    deck.apply(Command::BeatJump(4.0));
    assert!((deck.position_frames() - (1_000.0 + 4.0 * beat)).abs() < 1e-6);
    deck.apply(Command::BeatJump(-2.0));
    assert!((deck.position_frames() - (1_000.0 + 2.0 * beat)).abs() < 1e-6);

    deck.seek_frames(18_000.0);
    deck.play();
    deck.apply(Command::BeatJump(1.0));
    assert!((deck.position_frames() - 18_000.0).abs() < 1e-6);
    let mut out = vec![[0.0; 2]; 7_000];
    deck.process(&mut out, rate);
    // Lands at the beat (24 000) plus one beat, then plays on 1 000 frames.
    assert!(
        (deck.position_frames() - 49_000.0).abs() < 2.0,
        "position {}",
        deck.position_frames()
    );
}

#[test]
fn quantized_loop_in_and_out_snap_to_a_beat_within_the_cue_snap() {
    let rate = 48_000;
    let mut deck = Deck::new();
    deck.load(tone(440.0, rate, rate * 4));
    deck.set_grid(Some(grid(120.0)));
    deck.apply(Command::SetCueSnap(0.05));
    deck.seek_frames(23_000.0);
    deck.apply(Command::LoopIn);
    assert_eq!(deck.position_frames(), 23_000.0, "loop in does not move the playhead");
    deck.seek_frames(49_000.0);
    deck.apply(Command::LoopOut);
    assert_eq!(deck.loop_region(), Some((24_000.0, 48_000.0)));
    // The out point landed 1 000 frames behind the playhead. It goes round
    // as a lap would, not back to the in point.
    assert!(
        (deck.position_frames() - 25_000.0).abs() < 1e-6,
        "position {}",
        deck.position_frames()
    );
}

#[test]
fn a_loop_point_far_from_a_beat_stays_where_it_was_pressed() {
    let rate = 48_000;
    let mut deck = Deck::new();
    deck.load(tone(440.0, rate, rate * 4));
    deck.set_grid(Some(grid(120.0)));
    deck.apply(Command::SetCueSnap(0.05));
    deck.seek_frames(30_000.0);
    deck.apply(Command::LoopIn);
    deck.seek_frames(66_000.0);
    deck.apply(Command::LoopOut);
    assert_eq!(deck.loop_region(), Some((30_000.0, 66_000.0)));
    assert_eq!(deck.position_frames(), 30_000.0);
}

#[test]
fn a_loop_out_ahead_of_the_playhead_lets_it_play_on() {
    let rate = 48_000;
    let mut deck = Deck::new();
    deck.load(tone(440.0, rate, rate * 4));
    deck.set_grid(Some(grid(120.0)));
    deck.apply(Command::SetCueSnap(0.05));
    deck.seek_frames(24_000.0);
    deck.apply(Command::LoopIn);
    deck.seek_frames(47_000.0);
    deck.apply(Command::LoopOut);
    assert_eq!(deck.loop_region(), Some((24_000.0, 48_000.0)));
    assert_eq!(deck.position_frames(), 47_000.0);
}

#[test]
fn a_beat_loop_starts_at_or_before_the_playhead_and_does_not_move_it() {
    let rate = 48_000;
    for (at, start) in [(35_000.0, 24_000.0), (47_900.0, 24_000.0), (48_000.0, 48_000.0)] {
        let mut deck = Deck::new();
        deck.load(tone(440.0, rate, rate * 8));
        deck.set_grid(Some(grid(120.0)));
        deck.seek_frames(at);
        deck.apply(Command::BeatLoop(4.0));
        assert_eq!(deck.loop_region(), Some((start, start + 96_000.0)), "at {at}");
        assert_eq!(deck.position_frames(), at, "at {at}");
    }
}

#[test]
fn a_hot_loop_pad_sent_through_the_engine_turns_the_loop_on() {
    let rate = 48_000;
    let mut engine = Engine::new(rate);
    let deck = engine.deck_mut(0).unwrap();
    deck.load(tone(440.0, rate, rate * 8));
    deck.set_grid(Some(grid(120.0)));
    deck.set_pad(0, Pad::hot_loop(48_000.0, 96_000.0));
    deck.seek_frames(200_000.0);
    deck.play();
    // On a beat, so quantize does not wait.
    engine.apply(0, Command::SeekFrames(192_000.0));
    engine.apply(0, Command::JumpCue(CueSlot::Hot(0)));
    let deck = engine.deck(0).unwrap();
    assert_eq!(deck.loop_region(), Some((48_000.0, 96_000.0)));
    assert_eq!(deck.position_frames(), 48_000.0);
    let mut out = vec![[0.0; 2]; 60_000];
    engine.process(&mut out);
    let position = engine.deck(0).unwrap().position_frames();
    assert!((48_000.0..96_000.0).contains(&position), "position {position}");

    // Out of the loop and back in with the same pad.
    engine.apply(0, Command::ClearLoop);
    engine.apply(0, Command::SeekFrames(240_000.0));
    engine.apply(0, Command::JumpCue(CueSlot::Hot(0)));
    assert_eq!(engine.deck(0).unwrap().loop_region(), Some((48_000.0, 96_000.0)));
}

#[test]
fn a_loop_in_waits_for_its_loop_out_then_becomes_the_loop_start() {
    let rate = 48_000;
    let mut deck = Deck::new();
    deck.load(tone(440.0, rate, rate * 4));
    deck.set_grid(Some(grid(120.0)));
    assert_eq!(deck.pending_loop_in(), None);
    deck.apply(Command::SetCueSnap(0.05));
    deck.seek_frames(23_000.0);
    deck.apply(Command::LoopIn);
    assert_eq!(deck.pending_loop_in(), Some(24_000.0));
    assert_eq!(deck.loop_region(), None);
    deck.seek_frames(49_000.0);
    deck.apply(Command::LoopOut);
    assert_eq!(deck.pending_loop_in(), None);
    assert_eq!(deck.loop_region(), Some((24_000.0, 48_000.0)));
    deck.apply(Command::ClearLoop);
    assert_eq!(deck.pending_loop_in(), None);
    assert_eq!(deck.loop_region(), None);
}

#[test]
fn a_pad_set_during_a_loop_holds_the_loop_and_calls_it_back() {
    let rate = 48_000;
    let mut deck = Deck::new();
    deck.load(tone(440.0, rate, rate * 8));
    deck.set_grid(Some(grid(120.0)));
    deck.seek_frames(24_000.0);
    deck.apply(Command::LoopIn);
    deck.seek_frames(72_000.0);
    deck.apply(Command::LoopOut);
    deck.apply(Command::ToggleCue(CueSlot::Hot(2)));
    assert_eq!(deck.cue(CueSlot::Hot(2)), Some(24_000.0));
    assert_eq!(deck.pad(2).and_then(|pad| pad.end), Some(72_000.0));

    deck.apply(Command::ClearLoop);
    deck.seek_frames(150_000.0);
    deck.play();
    deck.apply(Command::JumpCue(CueSlot::Hot(2)));
    assert_eq!(deck.loop_region(), Some((24_000.0, 72_000.0)));
    assert!((deck.position_frames() - 24_000.0).abs() < 1e-6);

    // Played past the out point, the read wraps inside the called loop.
    let mut out = vec![[0.0; 2]; 60_000];
    deck.process(&mut out, rate);
    let position = deck.position_frames();
    assert!(
        (24_000.0..72_000.0).contains(&position),
        "position {position}"
    );
}

#[test]
fn a_hot_loop_called_inside_another_loop_replaces_it() {
    let rate = 48_000;
    let mut deck = Deck::new();
    deck.load(tone(440.0, rate, rate * 8));
    deck.set_pad(0, Pad::hot_loop(96_000.0, 120_000.0));
    assert!(deck.set_loop(0.0, 48_000.0));
    deck.seek_frames(10_000.0);
    deck.apply(Command::JumpCue(CueSlot::Hot(0)));
    assert_eq!(deck.loop_region(), Some((96_000.0, 120_000.0)));
    assert_eq!(deck.position_frames(), 96_000.0);
}

#[test]
fn a_pad_set_with_no_loop_is_a_plain_cue_and_clearing_drops_the_loop_end() {
    let rate = 48_000;
    let mut deck = Deck::new();
    deck.load(tone(440.0, rate, rate * 4));
    deck.set_pad(1, Pad::hot_loop(1_000.0, 2_000.0));
    deck.set_pad(1, Pad::hot_loop(3_000.0, 3_000.0));
    assert_eq!(deck.pad(1), Some(Pad::cue(3_000.0)), "a backward range is a cue");
    deck.set_pad(1, Pad::cue(f64::NAN));
    assert_eq!(deck.pad(1), Some(Pad::cue(3_000.0)), "no frame, no change");
    deck.set_pad(1, Pad::hot_loop(1_000.0, 2_000.0));
    deck.apply(Command::ToggleCue(CueSlot::Hot(1)));
    assert_eq!(deck.cue(CueSlot::Hot(1)), None);
    assert_eq!(deck.pad(1).and_then(|pad| pad.end), None);

    deck.seek_frames(5_000.0);
    deck.apply(Command::ToggleCue(CueSlot::Hot(1)));
    assert_eq!(deck.cue(CueSlot::Hot(1)), Some(5_000.0));
    assert_eq!(deck.pad(1).and_then(|pad| pad.end), None);
    deck.apply(Command::JumpCue(CueSlot::Hot(1)));
    assert_eq!(deck.loop_region(), None);
}

#[test]
fn a_pad_set_during_a_roll_is_a_plain_cue() {
    let rate = 48_000;
    let mut deck = Deck::new();
    deck.load(tone(440.0, rate, rate * 4));
    deck.set_grid(Some(grid(120.0)));
    deck.seek_frames(48_000.0);
    deck.play();
    deck.apply(Command::LoopRoll(1.0));
    assert!(deck.is_rolling());
    deck.apply(Command::ToggleCue(CueSlot::Hot(4)));
    assert_eq!(deck.pad(4).and_then(|pad| pad.end), None);
    assert!(deck.cue(CueSlot::Hot(4)).is_some());
}

#[test]
fn playback_stops_at_the_end_of_the_track() {
    let rate = 48_000;
    let mut deck = Deck::new();
    deck.load(tone(440.0, rate, 1_000));
    deck.play();
    let mut out = vec![[0.0; 2]; 2_000];
    deck.process(&mut out, rate);
    assert!(!deck.is_playing());
    assert_eq!(deck.position_frames(), 1_000.0);
    assert!(out[1_500..].iter().all(|frame| *frame == [0.0, 0.0]));
}

#[test]
fn a_loop_roll_returns_to_the_unheard_playhead() {
    let rate = 48_000u32;
    let beat = rate as f64 * 60.0 / 120.0;
    let mut deck = Deck::new();
    deck.load(tone(440.0, rate, rate * 4));
    deck.set_grid(Some(grid(120.0)));
    deck.play();
    deck.apply(Command::LoopRoll(1.0));
    assert!(deck.is_rolling());
    assert!(deck.loop_region().is_some());

    let mut out = vec![[0.0; 2]; (beat * 2.0) as usize];
    deck.process(&mut out, rate);
    deck.apply(Command::LoopRollRelease);
    assert!(!deck.is_rolling());
    assert!(
        deck.loop_region().is_none(),
        "the roll must not leave its loop behind"
    );
    assert!(
        (deck.position_frames() - beat * 2.0).abs() < 2.0,
        "position {}",
        deck.position_frames()
    );
}

/// Four seconds at 120 BPM, playing from one beat in, with a two-beat loop on.
fn looping() -> (Deck, (f64, f64)) {
    let rate = 48_000u32;
    let mut deck = Deck::new();
    deck.load(tone(440.0, rate, rate * 4));
    deck.set_grid(Some(grid(120.0)));
    deck.seek_frames(24_000.0);
    deck.play();
    deck.apply(Command::BeatLoop(2.0));
    let before = deck.loop_region().unwrap();
    (deck, before)
}

#[test]
fn a_seek_ends_a_held_roll_and_leaves_no_roll_loop() {
    // Inside the roll, outside it but inside the loop, and outside both.
    for (target, kept) in [(26_000.0, true), (60_000.0, true), (150_000.0, false)] {
        let (mut deck, before) = looping();
        deck.apply(Command::LoopRoll(0.5));
        assert_ne!(deck.loop_region(), Some(before));
        deck.apply(Command::SeekFrames(target));
        for _ in 0..2 {
            assert!(!deck.is_rolling());
            assert_eq!(deck.slip_position(), None);
            assert_eq!(deck.loop_region(), kept.then_some(before), "{target}");
            assert_eq!(deck.stored_loop(), kept.then_some(before), "{target}");
            assert_eq!(deck.position_frames(), target);
            deck.apply(Command::LoopRollRelease);
        }
    }
}

#[test]
fn the_cue_button_coming_up_ends_a_held_roll() {
    let rate = 48_000u32;
    let mut deck = Deck::new();
    deck.load(tone(440.0, rate, rate * 4));
    deck.set_grid(Some(grid(120.0)));
    deck.restore_cue(CueSlot::Main, 24_000.0);
    deck.seek_frames(24_000.0);
    deck.apply(Command::CuePress);
    deck.apply(Command::LoopRoll(1.0));
    assert!(deck.is_rolling());
    deck.apply(Command::CueRelease);
    deck.apply(Command::LoopRollRelease);
    assert_eq!((deck.loop_region(), deck.stored_loop()), (None, None));
    assert_eq!(deck.position_frames(), 24_000.0);
}

#[test]
fn a_roll_that_does_not_fit_changes_nothing() {
    let (mut deck, before) = looping();
    deck.apply(Command::LoopRoll(64.0));
    for _ in 0..2 {
        assert!(!deck.is_rolling());
        assert_eq!(deck.slip_position(), None);
        assert_eq!(deck.loop_region(), Some(before));
        assert_eq!(deck.position_frames(), 24_000.0);
        deck.apply(Command::LoopRollRelease);
    }
    // While another roll is held, that one goes on.
    deck.apply(Command::LoopRoll(0.5));
    let held = deck.loop_region();
    deck.apply(Command::LoopRoll(64.0));
    assert!(deck.is_rolling());
    assert_eq!(deck.loop_region(), held);
    deck.apply(Command::LoopRollRelease);
    assert_eq!(deck.loop_region(), Some(before));
}

#[test]
fn a_second_roll_pad_keeps_the_first_return_point() {
    let rate = 48_000u32;
    let beat = rate as f64 * 60.0 / 120.0;
    let mut deck = Deck::new();
    deck.load(tone(440.0, rate, rate * 8));
    deck.set_grid(Some(grid(120.0)));
    deck.play();
    deck.apply(Command::LoopRoll(1.0));
    let mut out = vec![[0.0; 2]; beat as usize];
    deck.process(&mut out, rate);

    deck.apply(Command::LoopRoll(0.5));
    deck.process(&mut out, rate);
    deck.apply(Command::LoopRollRelease);
    assert!(
        deck.loop_region().is_none(),
        "the first roll's loop was left enabled"
    );
    assert!(
        (deck.position_frames() - beat * 2.0).abs() < 2.0,
        "the deck should be where it would have been, position {}",
        deck.position_frames()
    );
}

#[test]
fn a_beat_loop_keeps_its_length_and_a_roll_cannot_undo_it() {
    let rate = 48_000u32;
    let beat = rate as f64 * 60.0 / 120.0;
    let mut deck = Deck::new();
    deck.load(tone(440.0, rate, rate * 8));
    deck.set_grid(Some(grid(120.0)));
    // Just after beat 2, so the start snaps back to that beat.
    deck.seek_frames(beat * 2.0 + 1_000.0);
    deck.apply(Command::BeatLoop(4.0));
    let (start, end) = deck.loop_region().expect("four beats latch");
    assert!((start - beat * 2.0).abs() < 1e-6, "start {start}");
    assert!((end - beat * 6.0).abs() < 1e-6, "end {end}");
    assert!(
        (deck.position_frames() - (beat * 2.0 + 1_000.0)).abs() < 1e-6,
        "the playhead was already inside the loop"
    );
    assert!(!deck.is_rolling());

    deck.apply(Command::BeatLoop(0.0));
    deck.apply(Command::BeatLoop(-2.0));
    deck.apply(Command::BeatLoop(f64::NAN));
    assert_eq!(deck.loop_region(), Some((start, end)));

    let mut bare = Deck::new();
    bare.load(tone(440.0, rate, rate));
    bare.apply(Command::BeatLoop(4.0));
    assert!(bare.loop_region().is_none(), "no grid, no beat loop");

    let mut half = Deck::new();
    half.load(tone(440.0, rate, rate * 4));
    half.set_grid(Some(grid(120.0)));
    half.apply(Command::BeatLoop(0.5));
    let (start, end) = half.loop_region().expect("a half-beat loop latches");
    assert!(
        (end - start - beat * 0.5).abs() < 1e-6,
        "length {}",
        end - start
    );

    // The roll wraps, so the unheard playhead runs ahead of the audible one.
    // A latched loop then has to survive the roll's release.
    let mut rolling = Deck::new();
    rolling.load(tone(440.0, rate, rate * 8));
    rolling.set_grid(Some(grid(120.0)));
    rolling.play();
    rolling.apply(Command::LoopRoll(1.0));
    let mut out = vec![[0.0; 2]; (beat * 1.5) as usize];
    rolling.process(&mut out, rate);
    let heard = rolling.position_frames();
    let slipped = rolling
        .slip_position()
        .expect("a roll keeps a slip playhead");
    assert!(
        slipped > heard + beat * 0.5,
        "slip {slipped} should be past the wrapped playhead {heard}"
    );
    rolling.apply(Command::BeatLoop(4.0));
    assert!(!rolling.is_rolling());
    assert!(rolling.slip_position().is_none());
    let region = rolling.loop_region().expect("the latch replaced the roll");
    rolling.apply(Command::LoopRollRelease);
    assert_eq!(rolling.loop_region(), Some(region));
    assert!(
        (rolling.position_frames() - heard).abs() < 1.0,
        "the roll release seek ran, position {} heard {heard}",
        rolling.position_frames()
    );
}

#[test]
fn halve_and_double_move_only_the_out_point() {
    let rate = 48_000u32;
    let beat = rate as f64 * 60.0 / 120.0;
    let mut deck = Deck::new();
    deck.load(tone(440.0, rate, rate * 8));
    deck.set_grid(Some(grid(120.0)));
    deck.play();
    deck.apply(Command::BeatLoop(4.0));
    let (start, end) = deck.loop_region().expect("four beats latch");
    assert!((end - start - beat * 4.0).abs() < 1e-6);

    // Second half of a beat, still in the first half of the loop. Double is a
    // change the playhead has not reached, so it must not wait for the beat.
    deck.seek_frames(start + beat * 1.7);
    let position = deck.position_frames();
    deck.apply(Command::LoopDouble);
    let (doubled_start, doubled_end) = deck.loop_region().expect("double keeps the loop");
    assert!(
        (doubled_start - start).abs() < 1e-6,
        "start {doubled_start}"
    );
    assert!(
        (doubled_end - start - beat * 8.0).abs() < 1e-6,
        "end {doubled_end}"
    );
    assert!((deck.position_frames() - position).abs() < 1e-6);
    assert!(!deck.is_rolling());

    deck.apply(Command::LoopHalve);
    let (halved_start, halved_end) = deck.loop_region().expect("halve keeps the loop");
    assert!((halved_start - start).abs() < 1e-6);
    assert!(
        (halved_end - end).abs() < 1e-6,
        "halve should undo the double, end {halved_end}"
    );
    assert!((deck.position_frames() - position).abs() < 1e-6);

    // Already past the new out point: wrap in now, not on the next beat.
    deck.seek_frames(start + beat * 3.2);
    let landed = deck.position_frames();
    deck.apply(Command::LoopHalve);
    let (wrapped_start, wrapped_end) = deck.loop_region().expect("the halved loop stays on");
    assert!((wrapped_end - start - beat * 2.0).abs() < 1e-6);
    let wrapped = deck.position_frames();
    assert!(
        wrapped >= wrapped_start && wrapped < wrapped_end,
        "playhead {wrapped} stayed outside {wrapped_start}..{wrapped_end}"
    );
    let overshoot = landed - wrapped_end;
    assert!(
        (wrapped - (wrapped_start + overshoot)).abs() < 1e-6,
        "wrapped to {wrapped}, expected {}",
        wrapped_start + overshoot
    );

    // A double that would run off the file is refused.
    let mut short = Deck::new();
    short.load(tone(440.0, rate, (beat * 4.0) as u32));
    short.set_grid(Some(grid(120.0)));
    short.apply(Command::BeatLoop(4.0));
    let full = short.loop_region();
    short.apply(Command::LoopDouble);
    assert_eq!(short.loop_region(), full);

    // No active loop: nothing starts, and a pending in point stays put.
    let mut idle = Deck::new();
    idle.load(tone(440.0, rate, rate));
    idle.seek_frames(1_000.0);
    idle.apply(Command::LoopIn);
    idle.apply(Command::LoopHalve);
    idle.apply(Command::LoopDouble);
    assert!(idle.loop_region().is_none());
    idle.seek_frames(5_000.0);
    idle.apply(Command::LoopOut);
    assert_eq!(idle.loop_region(), Some((1_000.0, 5_000.0)));

    // A roll stays a hold. Halving it does not latch, and release still returns.
    let mut rolling = Deck::new();
    rolling.load(tone(440.0, rate, rate * 8));
    rolling.set_grid(Some(grid(120.0)));
    rolling.play();
    rolling.apply(Command::LoopRoll(4.0));
    let slip = rolling
        .slip_position()
        .expect("a roll keeps a slip playhead");
    rolling.apply(Command::LoopHalve);
    assert!(
        rolling.is_rolling(),
        "halve must not turn a roll into a latch"
    );
    assert_eq!(rolling.slip_position(), Some(slip));
    let (roll_start, roll_end) = rolling.loop_region().expect("the roll is still on");
    assert!((roll_end - roll_start - beat * 2.0).abs() < 1e-6);
    rolling.apply(Command::LoopRollRelease);
    assert!(!rolling.is_rolling());
    assert!(
        rolling.loop_region().is_none(),
        "releasing the roll left the halved loop on"
    );
    assert!(
        (rolling.position_frames() - slip).abs() < 1e-6,
        "position {}",
        rolling.position_frames()
    );

    // The same commands through the engine, which is what the callback drains.
    let mut engine = Engine::new(rate);
    engine.deck_mut(0).unwrap().load(tone(440.0, rate, rate));
    assert!(engine.deck_mut(0).unwrap().set_loop(1_000.0, 9_000.0));
    engine.apply(0, Command::LoopHalve);
    assert_eq!(
        engine.deck(0).unwrap().loop_region(),
        Some((1_000.0, 5_000.0))
    );
    engine.apply(0, Command::LoopDouble);
    assert_eq!(
        engine.deck(0).unwrap().loop_region(),
        Some((1_000.0, 9_000.0))
    );
    engine.apply(1, Command::LoopHalve);
    assert!(engine.deck(1).unwrap().loop_region().is_none());
}

#[test]
fn clearing_the_loop_during_a_roll_drops_the_slip_playhead() {
    let rate = 48_000u32;
    let mut deck = Deck::new();
    deck.load(tone(440.0, rate, rate * 4));
    deck.set_grid(Some(grid(120.0)));
    deck.play();
    deck.apply(Command::LoopRoll(1.0));
    assert!(deck.slip_position().is_some());

    deck.apply(Command::ClearLoop);
    assert!(!deck.is_rolling());
    assert!(deck.loop_region().is_none());
    assert!(
        deck.slip_position().is_none(),
        "a slip ghost was left behind"
    );
}

#[test]
fn sync_locks_double_time_once_then_bends() {
    let rate = 48_000u32;
    let mut engine = Engine::new(rate);
    let audio = tone(220.0, rate, rate * 20);
    engine.deck_mut(0).unwrap().load(audio.clone());
    engine.deck_mut(1).unwrap().load(audio);
    engine.deck_mut(0).unwrap().set_grid(Some(grid(70.0)));
    engine.deck_mut(1).unwrap().set_grid(Some(grid(140.0)));
    engine.deck_mut(0).unwrap().play();
    engine.deck_mut(1).unwrap().play();

    let beat = rate as f64 * 60.0 / 140.0;
    engine.deck_mut(1).unwrap().seek_frames(0.3 * beat);
    let before = engine.deck(1).unwrap().position_frames();
    // Off, and on again for deck 1.
    engine.apply(1, Command::Sync);
    engine.apply(1, Command::Sync);

    let tempo = engine.deck(1).unwrap().tempo();
    assert!(
        (tempo - 1.0).abs() < 1e-6,
        "140 against 70 stays at double-time, tempo {tempo}"
    );
    let moved = (engine.deck(1).unwrap().position_frames() - before).abs();
    assert!(
        moved <= beat * 0.5 + 1.0,
        "engage seek {moved} was longer than half a beat"
    );
    let locked = phase_between(&engine);
    assert!(locked.abs() < 0.02, "phase after engage {locked}");

    let knocked = engine.deck(1).unwrap().position_frames() + 0.2 * beat;
    engine.deck_mut(1).unwrap().seek_frames(knocked);
    let drifted = phase_between(&engine).abs();
    assert!(drifted > 0.1, "setup should actually be out of phase");

    let cap = 256.0 * 1.03 + 2.0;
    let chunks = rate as usize * 4 / 256;
    for _ in 0..chunks {
        let at = engine.deck(1).unwrap().position_frames();
        let mut buffer = vec![[0.0; 2]; 256];
        engine.process(&mut buffer);
        let delta = (engine.deck(1).unwrap().position_frames() - at).abs();
        assert!(delta < cap, "sync seeked during the bend, delta {delta}");
    }
    let settled = phase_between(&engine).abs();
    assert!(
        settled < drifted,
        "bend should close the gap, start {drifted} end {settled}"
    );

    let at = engine.deck(1).unwrap().position_frames();
    engine.apply(1, Command::Nudge(0.05));
    let mut buffer = vec![[0.0; 2]; 1_000];
    engine.process(&mut buffer);
    let nudged = engine.deck(1).unwrap().position_frames() - at;
    assert!(
        (nudged - 1_050.0).abs() < 5.0,
        "nudge should be five percent with sync standing aside, moved {nudged}"
    );
    assert_eq!(engine.sync_mode(), SyncMode::Semi);
}

#[test]
fn sync_without_a_master_grid_keeps_a_waiting_cue_jump() {
    let rate = 48_000;
    let mut engine = Engine::new(rate);
    let audio = tone(440.0, rate, rate * 4);
    engine.deck_mut(0).unwrap().load(audio.clone());
    engine.deck_mut(1).unwrap().load(audio);
    engine.deck_mut(0).unwrap().play();
    let follower = engine.deck_mut(1).unwrap();
    follower.set_grid(Some(grid(120.0)));
    follower.restore_cue(CueSlot::Hot(0), 100.0);
    follower.seek_frames(18_000.0);
    follower.play();

    engine.apply(1, Command::JumpCue(CueSlot::Hot(0)));
    // Off, and on again for deck 1.
    engine.apply(1, Command::Sync);
    engine.apply(1, Command::Sync);
    let mut past_the_beat = vec![[0.0; 2]; 7_000];
    engine.process(&mut past_the_beat);
    let position = engine.deck(1).unwrap().position_frames();
    assert!(
        position < 5_000.0,
        "the cue jump waiting for the beat was dropped, position {position}"
    );
}

#[test]
fn start_on_next_cue_launches_the_other_deck() {
    let rate = 48_000;
    let mut engine = Engine::new(rate);
    let audio = tone(440.0, rate, rate * 4);
    engine.deck_mut(0).unwrap().load(audio.clone());
    engine.deck_mut(1).unwrap().load(audio);
    engine.deck_mut(0).unwrap().set_grid(Some(grid(120.0)));
    engine.deck_mut(1).unwrap().set_grid(Some(grid(120.0)));

    engine.deck_mut(0).unwrap().seek_frames(1_000.0);
    engine.apply(0, Command::ToggleCue(CueSlot::Main));
    engine.deck_mut(0).unwrap().seek_frames(0.0);
    engine.deck_mut(0).unwrap().play();

    engine.deck_mut(1).unwrap().seek_frames(500.0);
    engine.apply(1, Command::ToggleCue(CueSlot::Main));
    engine.deck_mut(1).unwrap().seek_frames(0.0);

    engine.set_master(Some(0));
    assert!(engine.arm_start_on_next_cue(1));

    let mut early = vec![[0.0; 2]; 500];
    engine.process(&mut early);
    assert!(!engine.deck(1).unwrap().is_playing());

    let mut later = vec![[0.0; 2]; 2_000];
    engine.process(&mut later);
    assert!(engine.deck(1).unwrap().is_playing());
    assert!(engine.armed_deck().is_none());
    assert_eq!(engine.sync_mode(), SyncMode::On);
}

#[test]
fn a_play_press_in_the_second_half_waits_for_the_master() {
    let rate = 48_000;
    let mut engine = Engine::new(rate);
    let audio = tone(440.0, rate, rate * 4);
    engine.deck_mut(0).unwrap().load(audio.clone());
    engine.deck_mut(1).unwrap().load(audio);
    engine.deck_mut(0).unwrap().set_grid(Some(grid(120.0)));
    engine.deck_mut(0).unwrap().seek_frames(18_000.0);
    engine.deck_mut(0).unwrap().play();
    engine.set_master(Some(0));

    engine.apply(1, Command::Play);
    assert!(!engine.deck(1).unwrap().is_playing());

    let mut early = vec![[0.0; 2]; 5_000];
    engine.process(&mut early);
    assert!(!engine.deck(1).unwrap().is_playing());

    let mut later = vec![[0.0; 2]; 2_000];
    engine.process(&mut later);
    assert!(engine.deck(1).unwrap().is_playing());
}

#[test]
fn a_pause_cancels_a_play_that_was_waiting_for_the_beat() {
    let rate = 48_000;
    let mut engine = Engine::new(rate);
    let audio = tone(440.0, rate, rate * 4);
    engine.deck_mut(0).unwrap().load(audio.clone());
    engine.deck_mut(1).unwrap().load(audio);
    engine.deck_mut(0).unwrap().set_grid(Some(grid(120.0)));
    engine.deck_mut(0).unwrap().seek_frames(18_000.0);
    engine.deck_mut(0).unwrap().play();
    engine.set_master(Some(0));

    engine.apply(1, Command::Play);
    engine.apply(1, Command::Pause);
    let mut past_the_beat = vec![[0.0; 2]; 10_000];
    engine.process(&mut past_the_beat);
    assert!(
        !engine.deck(1).unwrap().is_playing(),
        "the deck started after it was paused"
    );
}

#[test]
fn a_headphone_cue_sums_that_deck_before_the_fader() {
    let rate = 48_000;
    let mut engine = Engine::new(rate);
    let deck0 = [0.5f32, -0.25];
    let deck1 = [0.25f32, 0.5];
    engine
        .deck_mut(0)
        .unwrap()
        .load(Audio::from_frames(rate, vec![deck0; rate as usize]));
    engine
        .deck_mut(1)
        .unwrap()
        .load(Audio::from_frames(rate, vec![deck1; rate as usize]));
    engine.deck_mut(0).unwrap().play();
    engine.deck_mut(1).unwrap().play();
    // Hard left, and deck 0's fader closed, so the master is silence while
    // deck 1 is off the crossfader entirely.
    engine.set_crossfader(0.0);
    engine.set_gain(0, 0.0);
    engine.apply(0, Command::SetHeadphoneCue(true));
    engine.apply(9, Command::SetHeadphoneCue(true));

    assert!(engine.headphone_cue(0));
    assert!(!engine.headphone_cue(1));
    assert!(!engine.headphone_cue(9));

    let mut master = vec![[0.0; 2]; 64];
    let mut cue = vec![[0.0; 2]; 64];
    engine.process_buses(&mut master, &mut cue);
    assert!(master.iter().all(|frame| *frame == [0.0, 0.0]));
    assert!(cue.iter().all(|frame| *frame == deck0));

    engine.apply(1, Command::SetHeadphoneCue(true));
    engine.process_buses(&mut master, &mut cue);
    let both = [deck0[0] + deck1[0], deck0[1] + deck1[1]];
    assert!(cue.iter().all(|frame| *frame == both));
    assert!(master.iter().all(|frame| *frame == [0.0, 0.0]));

    engine.apply(0, Command::SetHeadphoneCue(false));
    engine.process_buses(&mut master, &mut cue);
    assert!(cue.iter().all(|frame| *frame == deck1));
}

#[test]
fn values_that_are_not_numbers_do_not_reach_the_mix() {
    let rate = 48_000;
    let mut engine = Engine::new(rate);
    engine.deck_mut(0).unwrap().load(tone(440.0, rate, rate));
    engine.deck_mut(0).unwrap().play();
    engine.set_crossfader(0.2);
    engine.apply(0, Command::SetCrossfader(f32::NAN));
    engine.apply(0, Command::Nudge(f64::NAN));
    engine.apply(4, Command::SetCueMix(0.4));
    engine.apply(4, Command::SetCueMix(f32::NAN));
    engine.apply(4, Command::SetCueMix(f32::INFINITY));
    engine.deck_mut(0).unwrap().set_grid(Some(BeatGrid {
        bpm: 120.0,
        origin: f64::INFINITY,
    }));

    let mut output = vec![[0.0; 2]; 1_000];
    engine.process(&mut output);
    assert_eq!(engine.crossfader(), 0.2);
    assert_eq!(engine.cue_mix(), 0.4);
    assert!(output.iter().all(|frame| frame[0].is_finite()));
    assert!(output.iter().any(|frame| frame[0].abs() > 0.5));
    let deck = engine.deck(0).unwrap();
    assert!((deck.position_frames() - 1_000.0).abs() < 1e-6);
    assert!(deck.grid().is_none());
}

#[test]
fn a_queued_command_chooses_the_master_deck() {
    let mut engine = Engine::with_decks(3, 48_000);
    assert!(engine.master().is_none());

    engine.apply(2, Command::SetMaster);
    assert_eq!(engine.master(), Some(2));

    engine.apply(0, Command::SetMaster);
    assert_eq!(engine.master(), Some(0));

    engine.apply(3, Command::SetMaster);
    assert!(engine.master().is_none());
    assert!(engine.armed_deck().is_none());
}

#[test]
fn start_on_next_cue_counts_a_memory_cue() {
    let rate = 48_000;
    let mut engine = Engine::new(rate);
    let audio = tone(440.0, rate, rate * 4);
    engine.deck_mut(0).unwrap().load(audio.clone());
    engine.deck_mut(1).unwrap().load(audio);
    engine.deck_mut(0).unwrap().set_grid(Some(grid(120.0)));
    engine.deck_mut(1).unwrap().set_grid(Some(grid(120.0)));
    // The memory cue is earlier than the hot cue, so it is the one that fires.
    engine
        .deck_mut(0)
        .unwrap()
        .restore_cue(CueSlot::Memory(0), 1_000.0);
    engine
        .deck_mut(0)
        .unwrap()
        .restore_cue(CueSlot::Hot(1), 8_000.0);
    engine
        .deck_mut(1)
        .unwrap()
        .restore_cue(CueSlot::Main, 400.0);
    engine.deck_mut(0).unwrap().play();

    engine.apply(0, Command::SetMaster);
    engine.apply(1, Command::ArmStartOnNextCue);
    assert_eq!(engine.firing_cue(), Some((0, 1_000.0)));

    let mut early = vec![[0.0; 2]; 400];
    engine.process(&mut early);
    assert!(!engine.deck(1).unwrap().is_playing());
    assert_eq!(engine.firing_cue(), Some((0, 1_000.0)));

    let mut later = vec![[0.0; 2]; 1_000];
    engine.process(&mut later);
    assert!(engine.deck(1).unwrap().is_playing());
    assert_eq!(engine.sync_mode(), SyncMode::On);
    assert!(engine.armed_deck().is_none());
    assert!(engine.firing_cue().is_none());
}

#[test]
fn a_queued_arm_names_the_next_cue_and_starts_the_other_deck() {
    let rate = 48_000;
    let mut engine = Engine::new(rate);
    let audio = tone(440.0, rate, rate * 4);
    engine.deck_mut(0).unwrap().load(audio.clone());
    engine.deck_mut(1).unwrap().load(audio);
    engine.deck_mut(0).unwrap().set_grid(Some(grid(120.0)));
    engine.deck_mut(1).unwrap().set_grid(Some(grid(120.0)));
    // The hot cue is earlier than the main cue, so it is the one that fires.
    engine
        .deck_mut(0)
        .unwrap()
        .restore_cue(CueSlot::Hot(1), 1_000.0);
    engine
        .deck_mut(0)
        .unwrap()
        .restore_cue(CueSlot::Main, 8_000.0);
    engine
        .deck_mut(1)
        .unwrap()
        .restore_cue(CueSlot::Main, 400.0);
    engine.deck_mut(0).unwrap().play();

    engine.apply(9, Command::ArmStartOnNextCue);
    assert!(engine.armed_deck().is_none());

    engine.apply(0, Command::SetMaster);
    engine.apply(1, Command::ArmStartOnNextCue);
    assert_eq!(engine.master(), Some(0));
    assert_eq!(engine.armed_deck(), Some(1));
    assert_eq!(engine.firing_cue(), Some((0, 1_000.0)));

    let mut early = vec![[0.0; 2]; 400];
    engine.process(&mut early);
    assert!(!engine.deck(1).unwrap().is_playing());
    assert_eq!(engine.firing_cue(), Some((0, 1_000.0)));

    let mut later = vec![[0.0; 2]; 1_000];
    engine.process(&mut later);
    assert!(engine.deck(1).unwrap().is_playing());
    assert_eq!(engine.sync_mode(), SyncMode::On);
    assert!(engine.armed_deck().is_none());
    assert!(engine.firing_cue().is_none());
}

#[test]
fn a_queued_clear_drops_the_arm_before_the_cue() {
    let rate = 48_000;
    let mut engine = Engine::new(rate);
    let audio = tone(440.0, rate, rate * 4);
    engine.deck_mut(0).unwrap().load(audio.clone());
    engine.deck_mut(1).unwrap().load(audio);
    engine
        .deck_mut(0)
        .unwrap()
        .restore_cue(CueSlot::Main, 1_000.0);
    engine
        .deck_mut(1)
        .unwrap()
        .restore_cue(CueSlot::Main, 100.0);
    engine.deck_mut(0).unwrap().play();

    engine.apply(0, Command::SetMaster);
    engine.apply(1, Command::ArmStartOnNextCue);
    assert_eq!(engine.firing_cue(), Some((0, 1_000.0)));

    engine.apply(4, Command::ClearStartOnNextCue);
    assert_eq!(engine.master(), Some(0));
    assert!(engine.armed_deck().is_none());
    assert!(engine.firing_cue().is_none());

    let mut past = vec![[0.0; 2]; 2_000];
    engine.process(&mut past);
    assert!(
        !engine.deck(1).unwrap().is_playing(),
        "the deck started after the arm was cleared"
    );
}

/// Deck 0 plays with a hot cue at 3 000 and 40 000, and deck 1 is armed with
/// its main cue at 400.
fn armed_pair() -> Engine {
    let rate = 48_000;
    let mut engine = Engine::new(rate);
    let audio = tone(440.0, rate, rate * 4);
    for deck in 0..2 {
        engine.deck_mut(deck).unwrap().load(audio.clone());
        engine.deck_mut(deck).unwrap().set_grid(Some(grid(120.0)));
    }
    let leader = engine.deck_mut(0).unwrap();
    leader.restore_cue(CueSlot::Hot(0), 3_000.0);
    leader.restore_cue(CueSlot::Hot(1), 40_000.0);
    leader.play();
    let other = engine.deck_mut(1).unwrap();
    other.restore_cue(CueSlot::Main, 400.0);
    engine.apply(0, Command::SetMaster);
    engine.apply(1, Command::ArmStartOnNextCue);
    assert_eq!(engine.firing_cue(), Some((0, 3_000.0)));
    engine
}

fn run(engine: &mut Engine, frames: usize) {
    engine.process(&mut vec![[0.0; 2]; frames]);
}

#[test]
fn a_deck_that_plays_is_not_armed_or_thrown_back() {
    let mut engine = armed_pair();
    engine.deck_mut(1).unwrap().seek_frames(20_000.0);
    engine.apply(1, Command::Play);
    run(&mut engine, 6_000);
    assert!(engine.deck(1).unwrap().is_playing());
    assert!(engine.deck(1).unwrap().position_frames() > 20_000.0);
    assert!(engine.armed_deck().is_none(), "a start by hand drops the arm");

    engine.apply(1, Command::ArmStartOnNextCue);
    assert!(engine.armed_deck().is_none(), "a playing deck is not armed");
    run(&mut engine, 48_000);
    assert!(engine.deck(1).unwrap().position_frames() > 60_000.0);
}

#[test]
fn a_jump_of_the_master_moves_the_arm_to_the_cue_ahead() {
    for target in [3_000.0, 10_000.0] {
        let mut engine = armed_pair();
        engine.apply(0, Command::SeekFrames(target));
        run(&mut engine, 2_000);
        assert!(!engine.deck(1).unwrap().is_playing(), "{target}");
        assert_eq!(engine.firing_cue(), Some((0, 40_000.0)), "{target}");
        run(&mut engine, 48_000);
        assert!(engine.deck(1).unwrap().is_playing(), "{target}");
    }
    let mut engine = armed_pair();
    engine.apply(0, Command::SeekFrames(10_000.0));
    run(&mut engine, 100);
    engine.apply(0, Command::SeekFrames(0.0));
    run(&mut engine, 100);
    assert_eq!(engine.firing_cue(), Some((0, 3_000.0)));
}

#[test]
fn the_arm_follows_the_cues_the_master_holds_now() {
    let mut engine = armed_pair();
    engine.apply(0, Command::ClearCue(CueSlot::Hot(0)));
    run(&mut engine, 6_000);
    assert!(!engine.deck(1).unwrap().is_playing(), "the cue was cleared");
    assert_eq!(engine.firing_cue(), Some((0, 40_000.0)));

    let audio = tone(440.0, 48_000, 48_000 * 4);
    engine.deck_mut(0).unwrap().load(audio.clone());
    engine.apply(0, Command::ClearCue(CueSlot::Hot(1)));
    engine.loaded(0);
    engine.apply(0, Command::Play);
    run(&mut engine, 48_000);
    assert!(!engine.deck(1).unwrap().is_playing(), "another track, no cues");
    assert_eq!(engine.armed_deck(), Some(1));
    assert!(engine.firing_cue().is_none());

    engine.deck_mut(1).unwrap().load(audio);
    engine.loaded(1);
    assert!(engine.armed_deck().is_none(), "the armed track is gone");
}

#[test]
fn an_arm_fires_on_the_cue_whatever_the_buffer_size() {
    for size in [64, 250, 256, 480, 3_000] {
        let mut engine = armed_pair();
        let mut done = 0;
        while done < 3_840 {
            run(&mut engine, size);
            done += size;
        }
        let deck = engine.deck(1).unwrap();
        assert!(deck.is_playing(), "{size}");
        let leader = engine.deck(0).unwrap().position_frames();
        // Sync lands it on the beat, so both decks agree on the phase.
        let beat = 24_000.0;
        let phase = (leader - deck.position_frames()).rem_euclid(beat);
        assert!(phase.min(beat - phase) < 40.0, "{size}: {phase}");
    }
}

#[test]
fn choosing_another_leader_moves_the_cue_that_will_fire() {
    let mut engine = Engine::with_decks(3, 48_000);
    engine
        .deck_mut(0)
        .unwrap()
        .restore_cue(CueSlot::Main, 5_000.0);
    engine
        .deck_mut(1)
        .unwrap()
        .restore_cue(CueSlot::Hot(3), 8_000.0);

    engine.apply(0, Command::SetMaster);
    engine.apply(2, Command::ArmStartOnNextCue);
    assert_eq!(engine.firing_cue(), Some((0, 5_000.0)));

    engine.apply(1, Command::SetMaster);
    assert_eq!(engine.master(), Some(1));
    assert_eq!(engine.armed_deck(), Some(2));
    assert_eq!(engine.firing_cue(), Some((1, 8_000.0)));

    engine.apply(2, Command::SetMaster);
    assert_eq!(engine.master(), Some(2));
    assert!(engine.armed_deck().is_none());
    assert!(engine.firing_cue().is_none());
}

#[test]
fn an_arm_with_nothing_ahead_names_no_cue() {
    let mut engine = Engine::new(48_000);
    engine.apply(1, Command::ArmStartOnNextCue);
    assert_eq!(engine.master(), Some(0));
    assert_eq!(engine.armed_deck(), Some(1));
    assert!(engine.firing_cue().is_none());

    engine.apply(0, Command::ClearStartOnNextCue);
    assert_eq!(engine.master(), Some(0));
    assert!(engine.armed_deck().is_none());
}

fn phase_between(engine: &Engine) -> f64 {
    let leader = engine.deck(0).unwrap();
    let follower = engine.deck(1).unwrap();
    phase_error(
        Playhead {
            grid: &leader.grid().unwrap(),
            position: leader.position_frames(),
            tempo: leader.tempo(),
            sample_rate: leader.sample_rate().unwrap(),
        },
        Playhead {
            grid: &follower.grid().unwrap(),
            position: follower.position_frames(),
            tempo: follower.tempo(),
            sample_rate: follower.sample_rate().unwrap(),
        },
    )
}

fn cue_engine(rate: u32) -> Engine {
    let mut engine = Engine::new(rate);
    engine.deck_mut(0).unwrap().load(tone(440.0, rate, rate * 2));
    engine.set_crossfader(0.0);
    engine
}

fn heard(engine: &mut Engine, frames: usize) -> Vec<[f32; 2]> {
    let mut output = vec![[0.0; 2]; frames];
    engine.process(&mut output);
    output
}

#[test]
fn a_paused_cue_press_away_from_the_cue_stores_the_playhead_and_stays_silent() {
    let rate = 48_000;
    let mut engine = cue_engine(rate);
    engine.deck_mut(0).unwrap().seek_frames(2_500.0);
    engine.apply(0, Command::CuePress);
    let out = heard(&mut engine, 256);
    let deck = engine.deck(0).unwrap();
    assert_eq!(deck.cue(CueSlot::Main), Some(2_500.0));
    assert!(!deck.is_playing());
    assert!(out.iter().all(|frame| *frame == [0.0, 0.0]));
    engine.apply(0, Command::CueRelease);
    assert_eq!(engine.deck(0).unwrap().position_frames(), 2_500.0);
}

#[test]
fn holding_cue_on_the_cue_plays_and_the_release_returns_and_pauses() {
    let rate = 48_000;
    let mut engine = cue_engine(rate);
    engine.deck_mut(0).unwrap().seek_frames(2_500.0);
    engine.apply(0, Command::CuePress);
    engine.apply(0, Command::CueRelease);

    engine.apply(0, Command::CuePress);
    let out = heard(&mut engine, 4_800);
    assert!(engine.deck(0).unwrap().is_playing(), "the hold plays");
    assert!(out.iter().any(|frame| frame[0].abs() > 0.1), "the hold is heard");
    assert!((engine.deck(0).unwrap().position_frames() - 7_300.0).abs() < 1.0);

    engine.apply(0, Command::CueRelease);
    let deck = engine.deck(0).unwrap();
    assert!(!deck.is_playing(), "the release pauses");
    assert_eq!(deck.position_frames(), 2_500.0, "the release lands on the cue");
    assert_eq!(deck.cue(CueSlot::Main), Some(2_500.0), "the hold does not move the cue");
    let after = heard(&mut engine, 256);
    assert!(after.iter().all(|frame| *frame == [0.0, 0.0]));
}

#[test]
fn play_during_a_cue_hold_keeps_the_deck_playing_after_the_release() {
    let rate = 48_000;
    let mut engine = cue_engine(rate);
    engine.deck_mut(0).unwrap().restore_cue(CueSlot::Main, 0.0);
    engine.apply(0, Command::CuePress);
    heard(&mut engine, 1_000);
    // The FLX4's play button sends pause while the deck is moving.
    engine.apply(0, Command::Pause);
    assert!(engine.deck(0).unwrap().is_playing());
    engine.apply(0, Command::CueRelease);
    heard(&mut engine, 1_000);
    let deck = engine.deck(0).unwrap();
    assert!(deck.is_playing(), "the release leaves a latched deck playing");
    assert!((deck.position_frames() - 2_000.0).abs() < 1.0);

    engine.apply(0, Command::Pause);
    assert!(!engine.deck(0).unwrap().is_playing(), "the next pause is a pause");
}

#[test]
fn a_playing_cue_press_returns_to_the_cue_and_the_release_does_nothing() {
    let rate = 48_000;
    let mut engine = cue_engine(rate);
    engine.deck_mut(0).unwrap().restore_cue(CueSlot::Main, 1_200.0);
    engine.apply(0, Command::Play);
    heard(&mut engine, 3_000);
    engine.apply(0, Command::CuePress);
    let deck = engine.deck(0).unwrap();
    assert!(!deck.is_playing());
    assert_eq!(deck.position_frames(), 1_200.0);
    engine.apply(0, Command::CueRelease);
    let deck = engine.deck(0).unwrap();
    assert!(!deck.is_playing());
    assert_eq!(deck.position_frames(), 1_200.0);
}

#[test]
fn a_pad_only_jumps_and_the_toggle_sets_or_clears() {
    let rate = 48_000;
    let mut engine = cue_engine(rate);
    let pad = CueSlot::Hot(2);

    engine.deck_mut(0).unwrap().seek_frames(3_000.0);
    engine.apply(0, Command::JumpCue(pad));
    assert_eq!(engine.deck(0).unwrap().cue(pad), None, "an empty pad does not set");
    assert_eq!(engine.deck(0).unwrap().position_frames(), 3_000.0);

    engine.apply(0, Command::ToggleCue(pad));
    assert_eq!(engine.deck(0).unwrap().cue(pad), Some(3_000.0), "shift sets an empty pad");

    engine.deck_mut(0).unwrap().seek_frames(9_000.0);
    engine.apply(0, Command::JumpCue(pad));
    let deck = engine.deck(0).unwrap();
    assert_eq!(deck.position_frames(), 3_000.0, "a paused pad jumps");
    assert!(!deck.is_playing(), "and stays paused");
    assert_eq!(deck.cue(pad), Some(3_000.0), "the jump leaves the cue where it was");

    engine.apply(0, Command::Play);
    heard(&mut engine, 2_000);
    engine.apply(0, Command::JumpCue(pad));
    let deck = engine.deck(0).unwrap();
    assert!(deck.is_playing(), "a playing pad keeps playing");
    assert_eq!(deck.cue(pad), Some(3_000.0));

    engine.apply(0, Command::ToggleCue(pad));
    assert_eq!(engine.deck(0).unwrap().cue(pad), None, "shift clears a set pad");
}

#[test]
fn a_main_or_hot_cue_set_near_a_beat_is_stored_on_it_and_nothing_else_moves() {
    let rate = 48_000;
    let mut engine = cue_engine(rate);
    // 120 BPM is 24 000 frames a beat. 50 ms is 2 400 frames.
    engine.deck_mut(0).unwrap().set_grid(Some(grid(120.0)));
    engine.apply(0, Command::SetCueSnap(0.05));

    engine.deck_mut(0).unwrap().seek_frames(25_500.0);
    engine.apply(0, Command::ToggleCue(CueSlot::Hot(0)));
    assert_eq!(engine.deck(0).unwrap().cue(CueSlot::Hot(0)), Some(24_000.0), "after the beat");

    engine.deck_mut(0).unwrap().seek_frames(46_000.0);
    engine.apply(0, Command::ToggleCue(CueSlot::Hot(1)));
    assert_eq!(engine.deck(0).unwrap().cue(CueSlot::Hot(1)), Some(48_000.0), "before the beat");

    engine.deck_mut(0).unwrap().seek_frames(36_000.0);
    engine.apply(0, Command::ToggleCue(CueSlot::Hot(2)));
    assert_eq!(engine.deck(0).unwrap().cue(CueSlot::Hot(2)), Some(36_000.0), "too far keeps the playhead");

    engine.deck_mut(0).unwrap().seek_frames(25_500.0);
    engine.apply(0, Command::CuePress);
    assert_eq!(engine.deck(0).unwrap().cue(CueSlot::Main), Some(24_000.0), "the CUE button snaps");
    assert_eq!(engine.deck(0).unwrap().position_frames(), 24_000.0, "the paused playhead follows");
    engine.apply(0, Command::CuePress);
    assert!(engine.deck(0).unwrap().is_previewing_cue(), "the next press holds");
    engine.apply(0, Command::CueRelease);

    engine.deck_mut(0).unwrap().seek_frames(25_500.0);
    engine.apply(0, Command::ToggleCue(CueSlot::Memory(0)));
    assert_eq!(engine.deck(0).unwrap().cue(CueSlot::Memory(0)), Some(25_500.0), "a memory cue is exact");

    engine.deck_mut(0).unwrap().restore_cue(CueSlot::Hot(3), 25_500.0);
    assert_eq!(engine.deck(0).unwrap().cue(CueSlot::Hot(3)), Some(25_500.0), "a stored cue is not moved");

    engine.apply(0, Command::SetCueSnap(0.0));
    engine.deck_mut(0).unwrap().seek_frames(24_100.0);
    engine.apply(0, Command::ToggleCue(CueSlot::Hot(4)));
    assert_eq!(engine.deck(0).unwrap().cue(CueSlot::Hot(4)), Some(24_100.0), "a snap of 0 is off");
}

/// One deck playing a held level, alone on the crossfader.
fn held(level: f32) -> Engine {
    let rate = 48_000;
    let mut engine = Engine::new(rate);
    let audio = Audio::from_frames(rate, vec![[level; 2]; rate as usize * 4]);
    engine.deck_mut(0).unwrap().load(audio);
    engine.set_crossfader(0.0);
    engine
}

fn last(engine: &mut Engine) -> (f32, f32) {
    let mut master = vec![[0.0; 2]; 4_800];
    let mut cue = master.clone();
    engine.process_buses(&mut master, &mut cue);
    (master[4_799][0], cue[4_799][0])
}

#[test]
fn auto_gain_and_trim_come_before_the_fader_and_the_headphones() {
    let mut engine = held(0.5);
    engine.set_auto_gain(0, 0.5);
    engine.apply(0, Command::SetHeadphoneCue(true));
    engine.apply(0, Command::Play);
    assert_eq!(last(&mut engine), (0.25, 0.25));
    engine.apply(0, Command::SetTrim(2.0));
    engine.apply(0, Command::SetGain(0.5));
    assert_eq!(last(&mut engine), (0.25, 0.5));
    engine.apply(0, Command::SetTrim(f32::NAN));
    engine.apply(7, Command::SetTrim(3.0));
    assert_eq!(engine.trim(0), 2.0);
}

#[test]
fn a_turn_of_trim_does_not_step() {
    let mut engine = held(0.5);
    engine.apply(0, Command::Play);
    last(&mut engine);
    engine.apply(0, Command::SetTrim(0.0));
    let mut output = vec![[0.0; 2]; 960];
    engine.process(&mut output);
    let step = output
        .windows(2)
        .map(|pair| (pair[1][0] - pair[0][0]).abs())
        .fold(0.0, f32::max);
    assert!(step < 0.002, "{step}");
    assert_eq!(output[959], [0.0; 2]);
}

#[test]
fn switching_auto_gain_waits_until_the_deck_stops() {
    let mut engine = held(0.5);
    engine.set_auto_gain(0, 0.5);
    engine.apply(0, Command::Play);
    assert_eq!(last(&mut engine).0, 0.25);
    engine.apply(0, Command::SetAutoGainOn(false));
    assert_eq!(last(&mut engine).0, 0.25, "the room hears no step");
    engine.apply(0, Command::Pause);
    last(&mut engine);
    engine.apply(0, Command::Play);
    assert_eq!(last(&mut engine).0, 0.5);
    // Another track while it is off, and on again before it starts.
    engine.set_auto_gain(0, 0.25);
    assert_eq!(engine.auto_gain(0), 1.0);
}

#[test]
fn two_loud_decks_stay_under_full_scale_on_both_outputs() {
    let rate = 48_000;
    let mut engine = Engine::new(rate);
    for deck in 0..2 {
        engine.deck_mut(deck).unwrap().load(tone(110.0, rate, rate * 2));
        engine.apply(deck, Command::SetTrim(2.8));
        engine.apply(deck, Command::SetHeadphoneCue(true));
        engine.apply(deck, Command::Play);
    }
    let mut master = vec![[0.0; 2]; rate as usize];
    let mut cue = master.clone();
    engine.process_limited(&mut master, &mut cue);
    for bus in [&master, &cue] {
        let peak = bus.iter().flatten().fold(0.0f32, |top, s| top.max(s.abs()));
        assert!(peak < 0.9 && peak > 0.7, "{peak}");
    }
    assert!(engine.limiting() < 0.5);
}

#[test]
fn the_level_meter_reads_before_the_fader_and_falls_after_a_stop() {
    let mut engine = held(0.5);
    engine.apply(0, Command::SetGain(0.0));
    engine.apply(0, Command::SetTrim(1.5));
    engine.apply(0, Command::Play);
    last(&mut engine);
    assert!((engine.channel_level(0) - 0.75).abs() < 0.001);
    assert_eq!(engine.channel_level(1), 0.0);
    assert_eq!(engine.channel_level(9), 0.0);
    engine.apply(0, Command::Pause);
    let mut second = vec![[0.0; 2]; 48_000];
    engine.process(&mut second);
    let fell = 20.0 * (engine.channel_level(0) / 0.75).log10();
    assert!((-31.0..=-26.0).contains(&fell), "{fell} dB");
    for _ in 0..6 {
        engine.process(&mut second);
    }
    assert_eq!(engine.channel_level(0), 0.0);
}
