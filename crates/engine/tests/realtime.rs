//! The callback must not touch the heap. This binary counts every allocation
//! made on the test thread while commands are applied and buffers rendered.

mod heap;

use std::f64::consts::PI;

use dj_engine::{Audio, BeatGrid, ColorFx, Command, CueSlot, Engine, EqBand, FxTarget, TempoMap};
use heap::counted;

fn tone(frequency: f64, sample_rate: u32, frames: u32) -> Audio {
    let frames = (0..frames)
        .map(|i| {
            let value = (2.0 * PI * frequency * i as f64 / sample_rate as f64).sin() as f32;
            [value, value]
        })
        .collect();
    Audio::from_frames(sample_rate, frames)
}

#[test]
fn commands_and_rendering_do_not_allocate() {
    let rate = 48_000;
    let mut engine = Engine::new(rate);
    for index in 0..2 {
        let deck = engine.deck_mut(index).unwrap();
        deck.load(tone(440.0, rate, rate * 8));
        deck.set_grid(Some(BeatGrid {
            bpm: 120.0,
            origin: 0.0,
        }));
    }
    engine.deck_mut(0).unwrap().seek_frames(18_000.0);
    engine.deck_mut(0).unwrap().play();
    engine.set_master(Some(0));
    let mut buffer = [[0.0f32; 2]; 512];

    let allocations = counted(|| {
        engine.loaded(1);
        // A late play press, pressed again, waits for the master's beat.
        engine.apply(1, Command::Play);
        engine.apply(1, Command::Play);
        engine.process(&mut buffer);
        engine.apply(1, Command::Sync);
        engine.apply(1, Command::Sync);
        engine.apply(1, Command::SetTempo(1.04));
        engine.apply(1, Command::ToggleCue(CueSlot::Hot(0)));
        engine.apply(1, Command::ToggleCue(CueSlot::Memory(0)));
        engine.apply(1, Command::JumpCue(CueSlot::Memory(0)));
        engine.apply(1, Command::ClearCue(CueSlot::Memory(0)));
        engine.apply(1, Command::ToggleCue(CueSlot::Memory(u8::MAX)));
        for _ in 0..20 {
            engine.process(&mut buffer);
        }
        engine.apply(1, Command::LoopRoll(0.5));
        engine.apply(1, Command::JumpCue(CueSlot::Hot(0)));
        engine.apply(1, Command::PressCue(CueSlot::Hot(0)));
        engine.apply(1, Command::PressCue(CueSlot::Hot(1)));
        engine.apply(1, Command::BeatJump(4.0));
        engine.apply(0, Command::SetCrossfader(0.3));
        engine.apply(0, Command::SetGain(0.8));
        engine.apply(0, Command::SetCrossfaderOn(false));
        engine.apply(0, Command::SetEq(EqBand::Low, 0.0));
        engine.apply(0, Command::SetEq(EqBand::Mid, 2.0));
        engine.apply(0, Command::SetFilter(0.15));
        engine.apply(1, Command::SetFilter(0.85));
        engine.apply(1, Command::SetEq(EqBand::High, f32::NAN));
        engine.apply(9, Command::SetMasterCue(true));
        engine.apply(9, Command::SetCueMix(0.5));
        engine.apply(9, Command::SetCueMix(f32::NAN));
        engine.apply(9, Command::SetMasterCue(false));
        engine.apply(1, Command::SetHeadphoneCue(true));
        engine.apply(0, Command::SetHeadphoneCue(false));
        engine.apply(9, Command::SetHeadphoneCue(true));
        engine.apply(0, Command::SetTrim(2.8));
        engine.apply(9, Command::SetTrim(2.0));
        engine.apply(0, Command::SetAutoGainOn(false));
        engine.set_auto_gain(1, 0.7);
        let mut cue = [[0.0f32; 2]; 512];
        for _ in 0..20 {
            engine.process_limited(&mut buffer, &mut cue);
            engine.process(&mut buffer);
            engine.process_buses(&mut buffer, &mut cue);
        }
        for color in [ColorFx::Noise, ColorFx::Filter, ColorFx::Noise] {
            engine.apply(0, Command::SetColorFx(color));
            engine.apply(0, Command::SetNoiseLevel(0.2));
            engine.apply(0, Command::SetColorFxOn(false));
            engine.process(&mut buffer);
            engine.apply(0, Command::SetColorFxOn(true));
            for _ in 0..5 {
                engine.process(&mut buffer);
            }
        }
        engine.apply(0, Command::SetFxDepth(0.7));
        engine.apply(0, Command::SetFx(true));
        for target in [FxTarget::Deck(0), FxTarget::Master, FxTarget::Deck(9)] {
            engine.apply(0, Command::SetFxTarget(target));
            engine.apply(0, Command::StepFxBeats(-2));
            for _ in 0..20 {
                engine.process(&mut buffer);
            }
        }
        engine.apply(0, Command::StepFxBeats(9));
        engine.apply(0, Command::SetFx(false));
        engine.process(&mut buffer);
        engine.apply(1, Command::LoopRollRelease);
        engine.apply(1, Command::LoopRoll(0.5));
        engine.apply(1, Command::SeekFrames(30_000.0));
        engine.apply(1, Command::LoopRollRelease);
        engine.apply(1, Command::BeatLoop(4.0));
        engine.apply(1, Command::LoopHalve);
        engine.apply(1, Command::LoopDouble);
        engine.process(&mut buffer);
        engine.apply(1, Command::Scratch(-1.5));
        engine.process(&mut buffer);
        engine.apply(1, Command::ScratchRelease);
        engine.apply(0, Command::SetMaster);
        engine.apply(1, Command::ArmStartOnNextCue);
        engine.process(&mut buffer);
        engine.apply(1, Command::ClearStartOnNextCue);
        engine.apply(4, Command::SetMaster);
        engine.process(&mut buffer);
        engine.apply(1, Command::ClearLoop);
        engine.apply(
            1,
            Command::PlaceCue {
                slot: CueSlot::Hot(5),
                start: 10_000.0,
                end: Some(34_000.0),
                auto: true,
            },
        );
        engine.apply(1, Command::SeekFrames(9_900.0));
        engine.apply(1, Command::Sync);
        engine.apply(
            1,
            Command::SetGrid(Some(BeatGrid {
                bpm: 121.0,
                origin: 300.0,
            })),
        );
        engine.process(&mut buffer);
        engine.apply(
            1,
            Command::GlideTempo {
                to: 0.98,
                beats: 4.0,
            },
        );
        for _ in 0..20 {
            engine.process(&mut buffer);
        }
        engine.apply(1, Command::StopGlide);
        engine.apply(1, Command::Pause);
        engine.apply(1, Command::QueueAtEnd);
        engine.process(&mut buffer);
        engine.apply(1, Command::ClearQueue);
        engine.apply(1, Command::QueueAtEnd);
        engine.apply(0, Command::FadeOut(0.02));
        for _ in 0..5 {
            engine.process(&mut buffer);
        }
    });
    assert_eq!(
        allocations, 0,
        "the audio path allocated {allocations} times"
    );
}

/// A track that changes tempo every bar, next to one that does not.
#[test]
fn following_a_tempo_that_changes_does_not_allocate() {
    let rate = 48_000;
    let mut engine = Engine::new(rate);
    let mut frame = 0.0;
    let beats: Vec<(i64, f64)> = (0..64)
        .map(|beat| {
            frame += if beat / 4 % 2 == 0 { 9_000.0 } else { 9_600.0 };
            (beat, frame)
        })
        .collect();
    let mut map = TempoMap::through(&beats).map(Box::new);
    for index in 0..2 {
        let deck = engine.deck_mut(index).unwrap();
        deck.load(tone(440.0, rate, rate * 8));
        deck.set_key_lock(true);
        deck.set_grid(Some(BeatGrid { bpm: 320.0, origin: 0.0 }));
    }
    let mut buffer = [[0.0f32; 2]; 512];
    let mut old = None;
    let allocations = counted(|| {
        assert!(engine.deck_mut(1).unwrap().set_tempos(map.take()).is_none());
        engine.loaded(1);
        engine.apply(0, Command::Play);
        engine.apply(1, Command::Play);
        for _ in 0..200 {
            engine.process(&mut buffer);
        }
        engine.apply(1, Command::BeatLoop(8.0));
        engine.apply(1, Command::SetGrid(Some(BeatGrid { bpm: 300.0, origin: 0.0 })));
        engine.apply(1, Command::FollowTempos);
        engine.apply(1, Command::ClearLoop);
        engine.process(&mut buffer);
        old = engine.deck_mut(1).unwrap().set_tempos(None);
    });
    assert_eq!(allocations, 0);
    assert!(old.is_some());
}
