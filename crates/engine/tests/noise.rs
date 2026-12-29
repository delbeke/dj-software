//! Noise on the channel knob, heard from the outside.

use std::f64::consts::PI;

use dj_engine::crossover::LOW_HZ;
use dj_engine::{Audio, ColorFx, Command, Engine, EqBand};

const RATE: u32 = 48_000;

fn sine(hz: f64) -> Audio {
    let frames = (0..RATE * 4)
        .map(|i| {
            let value = (2.0 * PI * hz * f64::from(i) / f64::from(RATE)).sin() as f32 * 0.5;
            [value, value]
        })
        .collect();
    Audio::from_frames(RATE, frames)
}

/// Two empty decks, only the first in the mix, with the knob on noise.
fn noisy(position: f32) -> Engine {
    let mut engine = Engine::new(RATE);
    engine.set_crossfader(0.0);
    engine.apply(0, Command::SetColorFx(ColorFx::Noise));
    engine.apply(0, Command::SetFilter(position));
    engine
}

fn run(engine: &mut Engine, frames: usize) -> Vec<f32> {
    let mut output = vec![[0.0; 2]; frames];
    engine.process(&mut output);
    output.iter().map(|frame| frame[0]).collect()
}

/// Once every glide has arrived.
fn settled(engine: &mut Engine) -> Vec<f32> {
    run(engine, 4_800);
    run(engine, 48_000)
}

fn rms(samples: &[f32]) -> f64 {
    let power: f64 = samples.iter().map(|s| f64::from(*s).powi(2)).sum();
    (power / samples.len() as f64).sqrt()
}

/// How bright a sound is: the size of its steps against its own size.
fn brightness(samples: &[f32]) -> f64 {
    let steps: Vec<f32> = samples.windows(2).map(|w| w[1] - w[0]).collect();
    rms(&steps) / rms(samples)
}

/// How much of a sound is below about 300 Hz.
fn lows(samples: &[f32]) -> f64 {
    let mut low = 0.0;
    let below: Vec<f32> = samples
        .iter()
        .map(|sample| {
            low += (sample - low) * 0.04;
            low
        })
        .collect();
    rms(&below) / rms(samples)
}

fn kink(samples: &[f32]) -> f32 {
    samples
        .windows(3)
        .map(|w| (w[2] - 2.0 * w[1] + w[0]).abs())
        .fold(0.0, f32::max)
}

#[test]
fn twelve_o_clock_leaves_the_file_alone() {
    let source = sine(440.0);
    let mut engine = noisy(0.51);
    engine.deck_mut(0).unwrap().load(source.clone());
    engine.deck_mut(0).unwrap().play();
    let mut output = vec![[0.0; 2]; 2_000];
    engine.process(&mut output);
    assert_eq!(output, source.frames[..2_000]);
}

#[test]
fn the_noise_comes_on_top_and_the_music_stays_whole() {
    for position in [0.0, 0.3, 0.8, 1.0] {
        let alone = settled(&mut noisy(position));
        let source = sine(440.0);
        let mut engine = noisy(position);
        engine.deck_mut(0).unwrap().load(source.clone());
        engine.deck_mut(0).unwrap().play();
        let both = settled(&mut engine);
        for ((both, alone), music) in both.iter().zip(&alone).zip(&source.frames[4_800..]) {
            assert!((both - alone - music[0]).abs() < 1e-5, "at {position}");
        }
    }
}

#[test]
fn it_sounds_on_an_empty_and_on_a_stopped_deck_and_the_filter_does_not() {
    let mut engine = noisy(0.3);
    assert!(rms(&settled(&mut engine)) > 0.02, "empty");
    engine.deck_mut(0).unwrap().load(sine(440.0));
    assert!(rms(&settled(&mut engine)) > 0.02, "stopped");
    engine.apply(0, Command::SetColorFx(ColorFx::Filter));
    assert_eq!(rms(&settled(&mut engine)), 0.0);
    engine.apply(0, Command::SetColorFx(ColorFx::Noise));
    engine.apply(0, Command::SetFilter(0.5));
    assert_eq!(rms(&settled(&mut engine)), 0.0);
}

#[test]
fn left_gets_darker_right_gets_thinner_and_neither_fades_away() {
    let open = settled(&mut noisy(0.41));
    let heard = [0.3, 0.2, 0.1, 0.0].map(|position| settled(&mut noisy(position)));
    for pair in heard.windows(2) {
        assert!(brightness(&pair[1]) < brightness(&pair[0]));
    }
    assert!(brightness(heard.last().unwrap()) < 0.2 * brightness(&open));
    let right = [0.7, 0.8, 0.9, 1.0].map(|position| settled(&mut noisy(position)));
    for pair in right.windows(2) {
        assert!(lows(&pair[1]) < lows(&pair[0]));
    }
    let left_over = lows(right.last().unwrap()) / lows(&open);
    assert!(left_over < 0.4, "{left_over}");
    for sound in heard.iter().chain(&right) {
        let db = 20.0 * (rms(sound) / rms(&heard[0])).log10();
        assert!((-4.0..4.0).contains(&db), "{db} dB");
    }
}

#[test]
fn the_eq_trim_and_fader_work_on_it_and_auto_gain_does_not() {
    let plain = settled(&mut noisy(0.0));
    let level = |engine: &mut Engine| rms(&settled(engine)) / rms(&plain);

    let mut engine = noisy(0.0);
    engine.apply(0, Command::SetEq(EqBand::Low, 0.0));
    let cut = level(&mut engine);
    assert!(f64::from(LOW_HZ) > 200.0 && cut < 0.6, "the rumble is a low: {cut}");

    let mut engine = noisy(0.0);
    engine.apply(0, Command::SetTrim(0.5));
    assert!((level(&mut engine) - 0.5).abs() < 0.001);

    let mut engine = noisy(0.0);
    engine.apply(0, Command::SetGain(0.0));
    assert_eq!(level(&mut engine), 0.0);

    let mut engine = noisy(0.0);
    engine.set_auto_gain(0, 0.3);
    assert_eq!(settled(&mut engine), plain);
    engine.deck_mut(0).unwrap().load(sine(440.0));
    engine.deck_mut(0).unwrap().play();
    engine.apply(0, Command::SetFilter(0.5));
    let music = settled(&mut engine);
    let expected = 0.3 * 0.5 * std::f64::consts::FRAC_1_SQRT_2;
    assert!((rms(&music) - expected).abs() < 0.001);
}

#[test]
fn the_level_can_be_set_and_nonsense_is_ignored() {
    let level = |gains: &[f32]| {
        let mut engine = noisy(0.3);
        for gain in gains {
            engine.apply(0, Command::SetNoiseLevel(*gain));
        }
        rms(&settled(&mut engine))
    };
    assert!((level(&[0.2]) / level(&[0.1]) - 2.0).abs() < 0.001);
    assert_eq!(level(&[0.2, f32::NAN]), level(&[0.2]));
    assert_eq!(level(&[7.0]), level(&[1.0]));
    assert_eq!(level(&[-1.0]), 0.0);
}

#[test]
fn a_switch_with_the_knob_turned_does_not_click() {
    for position in [0.0, 0.3, 0.7, 1.0] {
        for buffer in [64, 111, 480, 1_024] {
            // Silent noise, so what is left is what the switch does to the music.
            let mut engine = Engine::new(RATE);
            engine.set_crossfader(0.0);
            engine.apply(0, Command::SetNoiseLevel(0.0));
            engine.deck_mut(0).unwrap().load(sine(440.0));
            engine.deck_mut(0).unwrap().play();
            let mut heard = run(&mut engine, 4_800);
            let smooth = kink(&heard);
            engine.apply(0, Command::SetFilter(position));
            for change in [
                Command::SetColorFx(ColorFx::Noise),
                Command::SetColorFx(ColorFx::Filter),
                Command::SetColorFxOn(false),
                Command::SetColorFxOn(true),
                Command::SetColorFx(ColorFx::Noise),
                Command::SetColorFx(ColorFx::Filter),
            ] {
                heard.extend(run(&mut engine, buffer));
                engine.apply(0, change);
                heard.extend(run(&mut engine, buffer));
            }
            let worst = kink(&heard);
            assert!(worst < smooth * 2.0 + 0.01, "{position}, {buffer}: {worst}");
        }
    }
}

#[test]
fn it_falls_evenly_towards_twelve_o_clock() {
    // The right side, where the high-pass itself takes next to nothing here.
    let levels = [0.7, 0.66, 0.62, 0.58, 0.54]
        .map(|position| 20.0 * rms(&settled(&mut noisy(position))).log10());
    for pair in levels.windows(2) {
        let fall = pair[0] - pair[1];
        assert!((2.0..20.0).contains(&fall), "{levels:?}");
    }
    // Halfway through the fade it is still well there.
    assert!(levels[0] - levels[2] < 12.0, "{levels:?}");
}

#[test]
fn switched_off_the_knob_does_nothing_and_on_goes_on_from_there() {
    let source = sine(440.0);
    for color in [ColorFx::Filter, ColorFx::Noise] {
        let mut engine = noisy(0.2);
        engine.apply(0, Command::SetColorFx(color));
        engine.deck_mut(0).unwrap().load(source.clone());
        engine.deck_mut(0).unwrap().play();
        run(&mut engine, 4_800);
        engine.apply(0, Command::SetColorFxOn(false));
        assert!(!engine.color_fx_on());
        run(&mut engine, 4_800);
        engine.apply(0, Command::SetFilter(0.1));
        let off = run(&mut engine, 4_800);
        for (heard, frame) in off.iter().zip(&source.frames[9_600..]) {
            assert_eq!(*heard, frame[0], "{color:?}");
        }
        engine.apply(0, Command::SetColorFxOn(true));
        run(&mut engine, 4_800);
        let on = run(&mut engine, 4_800);
        let change: Vec<f32> =
            on.iter().zip(&source.frames[19_200..]).map(|(a, b)| a - b[0]).collect();
        assert!(rms(&change) > 0.01, "{color:?}");
        assert_eq!(engine.color_fx(), color);
    }
}

#[test]
fn it_fades_in_and_out() {
    let mut engine = noisy(0.5);
    engine.apply(0, Command::SetNoiseLevel(1.0));
    run(&mut engine, 4_800);
    engine.apply(0, Command::SetFilter(0.8));
    let coming = run(&mut engine, 4_800);
    engine.apply(0, Command::SetFilter(0.5));
    let going = run(&mut engine, 4_800);
    let full = rms(&coming[2_400..]);
    assert!(rms(&coming[..24]) < full * 0.1);
    assert!(rms(&going[456..480]) < full * 0.1);
    assert_eq!(rms(&going[480..]), 0.0);
}

#[test]
fn a_load_does_not_interrupt_it() {
    let start = || {
        let mut engine = noisy(0.2);
        engine.apply(0, Command::SetEq(EqBand::Low, 0.4));
        run(&mut engine, 5_000);
        engine
    };
    let mut loaded = start();
    loaded.deck_mut(0).unwrap().load(sine(440.0));
    loaded.set_auto_gain(0, 0.5);
    assert_eq!(run(&mut loaded, 9_600), run(&mut start(), 9_600));
}

#[test]
fn two_decks_do_not_play_the_same_noise() {
    let mut first = noisy(0.3);
    let mut second = noisy(0.3);
    second.apply(1, Command::SetFilter(0.3));
    second.set_crossfader(1.0);
    let (a, b) = (settled(&mut first), settled(&mut second));
    let shared: f64 = a.iter().zip(&b).map(|(a, b)| f64::from(a * b)).sum();
    let alike = shared / a.len() as f64 / rms(&a) / rms(&b);
    assert!(alike.abs() < 0.05, "{alike}");
}
