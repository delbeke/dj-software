//! Low Cut Echo, heard from the outside.

use std::f64::consts::TAU;

use dj_engine::{Audio, BeatGrid, Command, Engine, FxTarget, FX_BEATS};

const RATE: u32 = 48_000;
/// Half a second: one beat at 120 BPM.
const BEAT: usize = 24_000;

fn tone(hz: f64, seconds: usize) -> Audio {
    burst(hz, seconds, seconds * RATE as usize)
}

/// A tone that lasts `frames`, then silence.
fn burst(hz: f64, seconds: usize, frames: usize) -> Audio {
    let samples = (0..seconds * RATE as usize)
        .map(|i| {
            if i >= frames {
                return [0.0; 2];
            }
            let value = 0.5 * (TAU * hz * i as f64 / f64::from(RATE)).sin() as f32;
            [value, value]
        })
        .collect();
    Audio::from_frames(RATE, samples)
}

/// Deck 0 alone in the mix at full level, at 120 BPM.
fn playing(audio: Audio) -> Engine {
    let mut engine = Engine::new(RATE);
    put(&mut engine, 0, audio, 120.0);
    engine.set_crossfader(0.0);
    engine
}

fn put(engine: &mut Engine, deck: usize, audio: Audio, bpm: f64) {
    let side = engine.deck_mut(deck).unwrap();
    side.load(audio);
    side.set_grid(Some(BeatGrid { bpm, origin: 0.0 }));
    side.play();
}

fn run(engine: &mut Engine, frames: usize) -> Vec<f32> {
    let mut out = vec![[0.0f32; 2]; frames];
    // An odd size, like a sound card that does not ask for whole chunks.
    for buffer in out.chunks_mut(441) {
        engine.process(buffer);
    }
    out.iter().map(|frame| frame[0]).collect()
}

fn rms(samples: &[f32]) -> f32 {
    let sum: f32 = samples.iter().map(|value| value * value).sum();
    (sum / samples.len() as f32).sqrt()
}

fn steepest(samples: &[f32]) -> f32 {
    samples
        .windows(2)
        .map(|pair| (pair[1] - pair[0]).abs())
        .fold(0.0, f32::max)
}

/// Step the effect to one of the lengths in [`FX_BEATS`], from the shortest.
fn set_beats(engine: &mut Engine, beats: f64) {
    let steps = FX_BEATS.iter().position(|&listed| listed == beats).unwrap();
    engine.apply(0, Command::StepFxBeats(i8::MIN));
    engine.apply(0, Command::StepFxBeats(steps as i8));
}

fn echo(engine: &mut Engine, target: FxTarget, depth: f32, beats: f64) {
    engine.apply(0, Command::SetFxTarget(target));
    engine.apply(0, Command::SetFxDepth(depth));
    set_beats(engine, beats);
    engine.apply(0, Command::SetFx(true));
}

#[test]
fn off_or_fully_dry_the_mix_is_untouched() {
    let plain = run(&mut playing(tone(440.0, 4)), 2 * BEAT);
    for target in [FxTarget::Deck(0), FxTarget::Deck(1), FxTarget::Master] {
        let mut off = playing(tone(440.0, 4));
        echo(&mut off, target, 1.0, 0.25);
        off.apply(0, Command::SetFx(false));
        assert_eq!(run(&mut off, 2 * BEAT), plain);
        let mut dry = playing(tone(440.0, 4));
        echo(&mut dry, target, 0.0, 0.25);
        assert_eq!(run(&mut dry, 2 * BEAT), plain);
    }
}

#[test]
fn repeats_come_on_the_length_and_get_quieter() {
    for (beats, every) in [(0.25, BEAT / 4), (0.75, BEAT * 3 / 4), (1.0, BEAT)] {
        let length = 2_400;
        let mut engine = playing(burst(2_000.0, 8, length));
        echo(&mut engine, FxTarget::Deck(0), 0.5, beats);
        let out = run(&mut engine, every * 4);
        let level = |at: usize| rms(&out[at..at + length]);
        assert!(level(every) > 0.1, "{beats}: {}", level(every));
        for repeat in 1..3 {
            let fall = level(every * (repeat + 1)) / level(every * repeat);
            assert!((0.33..0.43).contains(&fall), "{beats}: {fall}");
        }
        // Nothing in between, and the first one is not early.
        assert!(rms(&out[length + 10..every - 10]) < 1e-4);
        assert!(out[every - 1].abs() < 1e-3);
    }
}

#[test]
fn the_feedback_sets_how_fast_the_repeats_fall() {
    let length = 2_400;
    let every = BEAT / 4;
    for (asked, kept) in [(0.0, 0.0), (0.7, 0.7), (5.0, 0.9)] {
        let mut engine = playing(burst(4_000.0, 8, length));
        engine.apply(0, Command::SetFxFeedback(asked));
        engine.apply(0, Command::SetFxFeedback(f32::NAN));
        echo(&mut engine, FxTarget::Deck(0), 0.5, 0.25);
        let out = run(&mut engine, every * 4);
        let level = |at: usize| rms(&out[at..at + length]);
        let fall = level(every * 2) / level(every);
        assert!((fall - kept).abs() < 0.03, "{asked}: {fall}");
    }
}

#[test]
fn the_bass_is_not_repeated() {
    let first = |hz: f64| {
        let mut engine = playing(burst(hz, 4, BEAT / 2));
        echo(&mut engine, FxTarget::Deck(0), 1.0, 1.0);
        rms(&run(&mut engine, 2 * BEAT)[BEAT + 4_800..BEAT + 9_600])
    };
    let (bass, treble) = (first(50.0), first(2_000.0));
    assert!(bass < treble * 0.06, "bass {bass}, treble {treble}");
}

#[test]
fn fully_wet_leaves_only_the_repeats() {
    let mut engine = playing(tone(1_000.0, 4));
    echo(&mut engine, FxTarget::Deck(0), 1.0, 1.0);
    let out = run(&mut engine, 2 * BEAT);
    assert!(rms(&out[1_000..BEAT - 10]) < 1e-6);
    assert!(rms(&out[BEAT + 1_000..]) > 0.3);
}

#[test]
fn the_repeats_outlive_the_fader_and_the_switch() {
    for cut in [Command::SetGain(0.0), Command::SetFx(false)] {
        let mut engine = playing(burst(1_000.0, 20, BEAT));
        echo(&mut engine, FxTarget::Deck(0), 0.5, 1.0);
        run(&mut engine, BEAT);
        engine.apply(0, cut);
        let tail = run(&mut engine, BEAT);
        assert!(rms(&tail) > 0.1, "{cut:?}: {}", rms(&tail));
        let later = run(&mut engine, 20 * BEAT);
        assert!(rms(&later[19 * BEAT..]) < 1e-4, "{cut:?}");
    }
}

#[test]
fn a_channel_echo_leaves_the_other_deck_alone_and_master_takes_both() {
    let build = || {
        let mut engine = Engine::new(RATE);
        put(&mut engine, 0, tone(1_000.0, 4), 120.0);
        put(&mut engine, 1, tone(3_000.0, 4), 120.0);
        engine.set_gain(0, 0.0);
        engine.set_crossfader(1.0);
        engine
    };
    let plain = run(&mut build(), BEAT);
    let mut channel = build();
    echo(&mut channel, FxTarget::Deck(0), 1.0, 0.5);
    assert_eq!(run(&mut channel, BEAT), plain);
    let mut master = build();
    echo(&mut master, FxTarget::Master, 1.0, 0.5);
    assert!(rms(&run(&mut master, BEAT)[1_000..BEAT / 2 - 10]) < 1e-6);
}

#[test]
fn the_length_follows_the_tempo_that_is_heard() {
    let mut engine = playing(burst(2_000.0, 8, 2_400));
    engine.apply(0, Command::SetTempo(1.25));
    echo(&mut engine, FxTarget::Deck(0), 1.0, 1.0);
    let out = run(&mut engine, BEAT);
    // The switch takes 10 ms, so the very start of the burst is still dry.
    let start = 1_000 + out[1_000..].iter().position(|value| value.abs() > 0.05).unwrap();
    let beat = BEAT * 4 / 5;
    assert!((beat..beat + 200).contains(&start), "{start}, not {beat}");
}

#[test]
fn turning_everything_while_it_sounds_does_not_click() {
    let hz = 500.0;
    let mut engine = playing(tone(hz, 30));
    let natural = steepest(&run(&mut engine, BEAT));
    let changes = [
        Command::SetFx(true),
        Command::SetFxDepth(1.0),
        Command::StepFxBeats(-1),
        Command::StepFxBeats(-3),
        Command::SetTempo(1.03),
        Command::SetFxTarget(FxTarget::Deck(0)),
        Command::SetFxDepth(0.2),
        Command::StepFxBeats(2),
        Command::SetFx(false),
        Command::SetFx(true),
        Command::SetFxTarget(FxTarget::Deck(1)),
    ];
    for change in changes {
        engine.apply(0, change);
        // The repeats can add up to 1.7 times the original.
        let step = steepest(&run(&mut engine, 5_003));
        assert!(step < natural * 3.0, "{change:?}: {step} against {natural}");
    }
}

#[test]
fn an_old_echo_does_not_come_back() {
    let mut engine = playing(burst(1_000.0, 30, BEAT));
    echo(&mut engine, FxTarget::Deck(0), 1.0, 0.25);
    run(&mut engine, BEAT);
    engine.apply(0, Command::SetFx(false));
    run(&mut engine, 8 * BEAT);
    set_beats(&mut engine, 16.0);
    engine.apply(0, Command::SetFx(true));
    assert!(rms(&run(&mut engine, 20 * BEAT)) < 1e-6);
}

#[test]
fn a_longer_length_after_the_switch_does_not_bring_the_music_back() {
    let mut engine = playing(tone(1_000.0, 30));
    echo(&mut engine, FxTarget::Deck(0), 0.5, 0.25);
    run(&mut engine, 8 * BEAT);
    engine.apply(0, Command::SetGain(0.0));
    engine.apply(0, Command::SetFx(false));
    run(&mut engine, 6 * BEAT);
    set_beats(&mut engine, 8.0);
    assert!(rms(&run(&mut engine, 8 * BEAT)) < 1e-4);
}

#[test]
fn another_output_rate_keeps_the_settings_and_the_beat() {
    let mut engine = playing(burst(1_000.0, 4, 480));
    echo(&mut engine, FxTarget::Deck(0), 0.8, 2.0);
    engine.set_crossfader(0.2);
    engine.set_output_rate(44_100);
    assert!(engine.fx());
    assert_eq!(engine.fx_beats(), 2.0);
    assert_eq!(engine.fx_depth(), 0.8);
    assert_eq!(engine.fx_target(), FxTarget::Deck(0));
    assert_eq!(engine.crossfader(), 0.2);
    let deck = engine.deck(0).unwrap();
    assert!(deck.is_playing());
    let seconds = |engine: &Engine| engine.deck(0).unwrap().position_frames() / 48_000.0;
    let before = seconds(&engine);
    let out = run(&mut engine, 44_100 * 2);
    assert!((seconds(&engine) - before - 2.0).abs() < 0.01, "the pitch stays");
    let first = out.iter().position(|sample| sample.abs() > 0.01).unwrap();
    let quiet = first + 4_410;
    let repeat = quiet + out[quiet..].iter().position(|s| s.abs() > 0.01).unwrap();
    let beats = 2.0 * 60.0 / engine.heard_bpm(0).unwrap() * 44_100.0;
    assert!(((repeat - first) as f64 - beats).abs() < 50.0, "{}", repeat - first);
}

#[test]
fn the_length_steps_along_the_row_and_stops_at_its_ends() {
    let mut engine = Engine::new(RATE);
    assert_eq!(engine.fx_beats(), 1.0);
    engine.apply(0, Command::StepFxBeats(-1));
    assert_eq!(engine.fx_beats(), 0.75);
    engine.apply(0, Command::StepFxBeats(-100));
    assert_eq!(engine.fx_beats(), FX_BEATS[0]);
    engine.apply(0, Command::StepFxBeats(100));
    assert_eq!(engine.fx_beats(), 16.0);
    engine.apply(0, Command::SetFxTarget(FxTarget::Deck(1)));
    engine.apply(0, Command::SetFxTarget(FxTarget::Deck(2)));
    assert_eq!(engine.fx_target(), FxTarget::Deck(1));
    engine.apply(0, Command::SetFxDepth(f32::NAN));
    assert_eq!(engine.fx_depth(), 0.5);
}
