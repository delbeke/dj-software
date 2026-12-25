//! The crossfader switched out of the mix and back in, and faders that move.

use std::f64::consts::TAU;

use dj_engine::{Audio, Command, Engine};

const RATE: u32 = 48_000;
const HZ: f64 = 200.0;

/// Deck 0 plays a tone and deck 1 is empty.
fn playing() -> Engine {
    let samples = (0..4 * RATE as usize)
        .map(|i| [0.5 * (TAU * HZ * i as f64 / f64::from(RATE)).sin() as f32; 2])
        .collect();
    let mut engine = Engine::new(RATE);
    let deck = engine.deck_mut(0).unwrap();
    deck.load(Audio::from_frames(RATE, samples));
    deck.play();
    run(&mut engine, 4_800);
    engine
}

fn run(engine: &mut Engine, frames: usize) -> Vec<f32> {
    let mut out = vec![[0.0f32; 2]; frames];
    for buffer in out.chunks_mut(441) {
        engine.process(buffer);
    }
    out.iter().map(|frame| frame[0]).collect()
}

fn peak(samples: &[f32]) -> f32 {
    samples.iter().fold(0.0, |most, value| value.abs().max(most))
}

#[test]
fn off_is_the_level_of_the_centre_wherever_the_crossfader_is() {
    let centre = peak(&run(&mut playing(), 4_800));
    for position in [0.0, 0.3, 1.0] {
        let mut engine = playing();
        engine.apply(0, Command::SetCrossfaderOn(false));
        engine.apply(0, Command::SetCrossfader(position));
        run(&mut engine, 4_800);
        assert!((peak(&run(&mut engine, 4_800)) - centre).abs() < 1e-4);
        assert_eq!(engine.crossfader(), position, "still followed");
    }
}

#[test]
fn on_again_is_where_the_hardware_stands() {
    let mut engine = playing();
    engine.apply(0, Command::SetCrossfaderOn(false));
    engine.apply(0, Command::SetCrossfader(1.0));
    run(&mut engine, 4_800);
    engine.apply(0, Command::SetCrossfaderOn(true));
    run(&mut engine, 4_800);
    assert!(peak(&run(&mut engine, 4_800)) < 1e-4);
}

#[test]
fn the_switch_does_not_click() {
    let mut engine = playing();
    engine.apply(0, Command::SetCrossfader(1.0));
    run(&mut engine, 4_800);
    // The steepest a full-level tone gets, with a little room for the glide.
    let allowed = 0.5 * (TAU * HZ / f64::from(RATE)) as f32 * 1.2;
    // Half-way up a wave, where a hard switch would be a step.
    run(&mut engine, 60);
    for on in [false, true] {
        engine.apply(0, Command::SetCrossfaderOn(on));
        let heard = run(&mut engine, 4_860);
        let steepest = heard
            .windows(2)
            .map(|pair| (pair[1] - pair[0]).abs())
            .fold(0.0, f32::max);
        assert!(steepest < allowed, "{on}: {steepest}");
    }
}

#[test]
fn a_fader_that_moves_does_not_click() {
    // The steepest a full-level tone gets, with a little room for the glide.
    let allowed = 0.5 * (TAU * HZ / f64::from(RATE)) as f32 * 1.2;
    let moves: [&[Command]; 3] = [
        &[Command::SetGain(0.0), Command::SetGain(1.0)],
        &[Command::SetCrossfader(1.0), Command::SetCrossfader(0.0)],
        // A hand that goes on before the glide is done.
        &[Command::SetGain(0.9), Command::SetCrossfader(0.6), Command::SetGain(0.7)],
    ];
    for commands in moves {
        let mut engine = playing();
        // Half-way up a wave, where a hard change would be a step.
        let mut heard = run(&mut engine, 60);
        for (index, command) in commands.iter().enumerate() {
            engine.apply(0, *command);
            heard.extend(run(&mut engine, if commands.len() > 2 { 256 } else { 4_860 + index }));
        }
        let steepest = heard
            .windows(2)
            .map(|pair| (pair[1] - pair[0]).abs())
            .fold(0.0, f32::max);
        assert!(steepest < allowed, "{commands:?}: {steepest}");
    }
}

#[test]
fn a_closed_fader_is_silent_after_the_glide() {
    for command in [Command::SetGain(0.0), Command::SetCrossfader(1.0)] {
        let mut engine = playing();
        engine.apply(0, command);
        run(&mut engine, RATE as usize / 100);
        assert!(peak(&run(&mut engine, 4_800)) < 1e-4, "{command:?}");
    }
}
