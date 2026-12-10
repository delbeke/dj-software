//! EQ and filter, heard from the outside: a sine in, a level out.
//!
//! The band edges are the shared crossover, so a kill follows that pair
//! rather than a second set of frequencies.

use std::f64::consts::PI;

use dj_engine::crossover::{HIGH_HZ, LOW_HZ};
use dj_engine::{Audio, Command, Engine, EqBand};

const RATE: u32 = 48_000;

fn stereo(left_hz: f64, right_hz: f64) -> Audio {
    let count = RATE as usize * 3;
    let mut frames = Vec::with_capacity(count);
    for i in 0..count {
        let t = i as f64 / RATE as f64;
        frames.push([
            (2.0 * PI * left_hz * t).sin() as f32,
            (2.0 * PI * right_hz * t).sin() as f32,
        ]);
    }
    Audio {
        sample_rate: RATE,
        frames,
    }
}

fn engine_with(left_hz: f64, right_hz: f64) -> Engine {
    let mut engine = Engine::new(RATE);
    engine.set_crossfader(0.0);
    engine.deck_mut(0).unwrap().load(stereo(left_hz, right_hz));
    engine.deck_mut(0).unwrap().play();
    engine
}

fn render(engine: &mut Engine) -> Vec<[f32; 2]> {
    let mut output = vec![[0.0; 2]; RATE as usize / 2];
    engine.process(&mut output);
    output.split_off(RATE as usize / 8)
}

fn rms(frames: &[[f32; 2]], channel: usize) -> f64 {
    let power: f64 = frames
        .iter()
        .map(|frame| f64::from(frame[channel]).powi(2))
        .sum();
    (power / frames.len() as f64).sqrt()
}

fn low_hz() -> f64 {
    f64::from(LOW_HZ) * 0.3
}

fn mid_hz() -> f64 {
    (f64::from(LOW_HZ) * f64::from(HIGH_HZ)).sqrt()
}

fn high_hz() -> f64 {
    (f64::from(HIGH_HZ) * 3.0).min(f64::from(RATE) * 0.4)
}

#[test]
fn a_flat_eq_and_a_centred_filter_leave_the_samples_alone() {
    let source = stereo(440.0, 440.0);
    let mut engine = Engine::new(RATE);
    engine.set_crossfader(0.0);
    engine.deck_mut(0).unwrap().load(source.clone());
    engine.deck_mut(0).unwrap().play();
    let mut output = vec![[0.0; 2]; 1_000];
    engine.process(&mut output);
    for (got, want) in output.iter().zip(source.frames.iter()) {
        assert_eq!(got, want);
    }
}

#[test]
fn killing_a_band_cuts_a_sine_in_that_band_and_leaves_the_others() {
    let mut lows = engine_with(low_hz(), high_hz());
    lows.apply(0, Command::SetEq(EqBand::Low, 0.0));
    let cut_low = render(&mut lows);
    assert!(
        rms(&cut_low, 0) < 0.04,
        "low band still at {}",
        rms(&cut_low, 0)
    );
    assert!(
        rms(&cut_low, 1) > 0.5,
        "high band fell to {}",
        rms(&cut_low, 1)
    );

    lows.apply(0, Command::SetEq(EqBand::Low, 1.0));
    let restored = render(&mut lows);
    assert!(rms(&restored, 0) > 0.5, "low band stayed cut");

    let mut highs = engine_with(low_hz(), high_hz());
    highs.apply(0, Command::SetEq(EqBand::High, 0.0));
    let cut_high = render(&mut highs);
    assert!(rms(&cut_high, 0) > 0.5, "low band fell with the high kill");
    assert!(
        rms(&cut_high, 1) < 0.04,
        "high band still at {}",
        rms(&cut_high, 1)
    );

    let mut mids = engine_with(mid_hz(), low_hz());
    mids.apply(0, Command::SetEq(EqBand::Mid, 0.0));
    let cut_mid = render(&mut mids);
    assert!(
        rms(&cut_mid, 0) < 0.04,
        "mid band still at {}",
        rms(&cut_mid, 0)
    );
    assert!(rms(&cut_mid, 1) > 0.5, "low band fell with the mid kill");

    mids.apply(0, Command::SetEq(EqBand::Mid, 0.5));
    let half = render(&mut mids);
    let half_level = rms(&half, 0);
    assert!(
        (0.25..0.5).contains(&half_level),
        "half gain should sit near half of a sine, got {half_level}"
    );
}

#[test]
fn the_filter_cuts_at_either_end_and_opens_as_it_moves() {
    let mut engine = engine_with(1_000.0, 1_000.0);
    assert!((engine.deck(0).unwrap().filter() - 0.5).abs() < 1.0e-6);

    engine.apply(0, Command::SetFilter(0.0));
    let closed = render(&mut engine);
    assert!(
        rms(&closed, 0) < 0.05,
        "closed low-pass still at {}",
        rms(&closed, 0)
    );
    assert!(rms(&closed, 1) < 0.05, "right channel did not follow");

    engine.apply(0, Command::SetFilter(0.25));
    let opened = render(&mut engine);
    assert!(
        rms(&opened, 0) > 0.4,
        "opening the low-pass left {}",
        rms(&opened, 0)
    );

    engine.apply(0, Command::SetFilter(1.0));
    let high = render(&mut engine);
    assert!(
        rms(&high, 0) < 0.05,
        "closed high-pass still at {}",
        rms(&high, 0)
    );

    engine.apply(0, Command::SetFilter(0.5));
    let bypass = render(&mut engine);
    assert!(rms(&bypass, 0) > 0.5, "centre did not bypass");
}

#[test]
fn a_paused_deck_with_the_filter_closed_stays_silent() {
    let mut engine = engine_with(1_000.0, 1_000.0);
    engine.apply(0, Command::SetFilter(0.0));
    let _playing = render(&mut engine);
    engine.deck_mut(0).unwrap().pause();
    let mut output = vec![[1.0; 2]; 2_000];
    engine.process(&mut output);
    assert!(output.iter().all(|frame| *frame == [0.0, 0.0]));
}

#[test]
fn each_deck_keeps_its_own_eq_and_filter() {
    let mut engine = Engine::new(RATE);
    engine.deck_mut(0).unwrap().load(stereo(1_000.0, 1_000.0));
    engine.deck_mut(1).unwrap().load(stereo(1_000.0, 1_000.0));
    engine.deck_mut(0).unwrap().play();
    engine.deck_mut(1).unwrap().play();

    engine.apply(0, Command::SetFilter(0.0));
    engine.apply(0, Command::SetEq(EqBand::Low, 0.0));
    engine.apply(1, Command::SetEq(EqBand::High, 0.25));
    assert_eq!(engine.deck(0).unwrap().filter(), 0.0);
    assert!((engine.deck(1).unwrap().filter() - 0.5).abs() < 1.0e-6);
    assert_eq!(engine.deck(0).unwrap().eq(EqBand::Low), 0.0);
    assert_eq!(engine.deck(1).unwrap().eq(EqBand::Low), 1.0);
    assert_eq!(engine.deck(1).unwrap().eq(EqBand::High), 0.25);

    engine.set_crossfader(0.0);
    let from_deck_0 = render(&mut engine);
    engine.set_crossfader(1.0);
    let from_deck_1 = render(&mut engine);
    assert!(
        rms(&from_deck_0, 0) < 0.05,
        "deck 0 filter did not close: {}",
        rms(&from_deck_0, 0)
    );
    assert!(
        rms(&from_deck_1, 0) > 0.5,
        "deck 1 followed deck 0: {}",
        rms(&from_deck_1, 0)
    );
}

#[test]
fn a_value_that_is_not_a_number_is_ignored() {
    let mut engine = engine_with(440.0, 440.0);
    engine.apply(0, Command::SetEq(EqBand::Mid, f32::NAN));
    engine.apply(0, Command::SetEq(EqBand::High, f32::INFINITY));
    engine.apply(0, Command::SetFilter(f32::NAN));
    assert_eq!(engine.deck(0).unwrap().eq(EqBand::Mid), 1.0);
    assert_eq!(engine.deck(0).unwrap().eq(EqBand::High), 1.0);
    assert!((engine.deck(0).unwrap().filter() - 0.5).abs() < 1.0e-6);

    engine.apply(0, Command::SetEq(EqBand::Low, -2.0));
    engine.apply(0, Command::SetFilter(3.0));
    assert_eq!(engine.deck(0).unwrap().eq(EqBand::Low), 0.0);
    assert_eq!(engine.deck(0).unwrap().filter(), 1.0);

    engine.apply(0, Command::SetFilter(-1.0));
    assert_eq!(engine.deck(0).unwrap().filter(), 0.0);

    engine.apply(0, Command::SetFilter(0.3));
    engine.apply(9, Command::SetEq(EqBand::Mid, 0.0));
    engine.apply(9, Command::SetFilter(0.0));
    assert_eq!(engine.deck(0).unwrap().eq(EqBand::Mid), 1.0);
    assert!((engine.deck(0).unwrap().filter() - 0.3).abs() < 1.0e-6);
    assert_eq!(engine.deck(1).unwrap().filter(), 0.5);
}
