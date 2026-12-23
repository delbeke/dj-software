//! The callback must not touch the heap. This binary counts every allocation
//! made on the test thread while commands are applied and buffers rendered.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::f64::consts::PI;

use dj_engine::{Audio, BeatGrid, Command, CueSlot, Engine, EqBand, FxTarget};

struct Counting;

thread_local! {
    static COUNTING: Cell<bool> = const { Cell::new(false) };
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        note_allocation();
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        note_allocation();
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        note_allocation();
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

fn note_allocation() {
    // `try_with` because the allocator also runs while thread locals are torn down.
    let _ = COUNTING.try_with(|counting| {
        if counting.get() {
            let _ = ALLOCATIONS.try_with(|count| count.set(count.get() + 1));
        }
    });
}

#[global_allocator]
static GLOBAL: Counting = Counting;

fn counted(work: impl FnOnce()) -> usize {
    ALLOCATIONS.with(|count| count.set(0));
    COUNTING.with(|counting| counting.set(true));
    work();
    COUNTING.with(|counting| counting.set(false));
    ALLOCATIONS.with(Cell::get)
}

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
        engine.apply(1, Command::SetCue(CueSlot::Hot(0)));
        engine.apply(1, Command::SetCue(CueSlot::Memory(0)));
        engine.apply(1, Command::JumpCue(CueSlot::Memory(0)));
        engine.apply(1, Command::ClearCue(CueSlot::Memory(0)));
        engine.apply(1, Command::SetCue(CueSlot::Memory(u8::MAX)));
        for _ in 0..20 {
            engine.process(&mut buffer);
        }
        engine.apply(1, Command::LoopRoll(0.5));
        engine.apply(1, Command::JumpCue(CueSlot::Hot(0)));
        engine.apply(1, Command::BeatJump(4.0));
        engine.apply(0, Command::SetCrossfader(0.3));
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
        engine.apply(0, Command::SetFxDepth(0.7));
        engine.apply(0, Command::SetFx(true));
        for target in [FxTarget::Deck(0), FxTarget::Master, FxTarget::Deck(9)] {
            engine.apply(0, Command::SetFxTarget(target));
            engine.apply(0, Command::StepFxBeats(-2));
            for _ in 0..20 {
                engine.process(&mut buffer);
            }
        }
        engine.apply(0, Command::SetFxBeats(16.0));
        engine.apply(0, Command::SetFx(false));
        engine.process(&mut buffer);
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
    });
    assert_eq!(
        allocations, 0,
        "the audio path allocated {allocations} times"
    );
}
