//! The headphone pair. The master-cue button gates the master sum, and the
//! cue-mix knob blends that with the channel cues. Channel cues are silence,
//! so the knob scales the master only while the button is on.

use dj_engine::{Audio, Command, Engine};
use dj_host::{render_engine, Directed};
use rtrb::{Consumer, Producer, RingBuffer};

const RATE: u32 = 48_000;
const CHANNELS: usize = 5;

fn playing() -> Engine {
    let mut engine = Engine::new(RATE);
    engine.set_crossfader(0.0);
    engine.deck_mut(0).unwrap().load(Audio {
        sample_rate: RATE,
        frames: vec![[0.5, -0.25]; RATE as usize],
    });
    engine.deck_mut(0).unwrap().play();
    engine
}

fn push(sender: &mut Producer<Directed>, command: Command) {
    // The deck number is ignored. The button and the knob belong to the mix.
    sender.push(Directed { deck: 7, command }).unwrap();
}

fn render(engine: &mut Engine, commands: &mut Consumer<Directed>) -> Vec<f32> {
    let mut data = vec![1.0f32; 32 * CHANNELS];
    render_engine(engine, commands, &mut data, CHANNELS as u16);
    data
}

fn main_pair(frame: &[f32]) -> [f32; 2] {
    [frame[0], frame[1]]
}

fn phone_pair(frame: &[f32]) -> [f32; 2] {
    [frame[2], frame[3]]
}

fn assert_silent_headphones(data: &[f32]) {
    assert!(data
        .chunks(CHANNELS)
        .any(|frame| main_pair(frame) != [0.0, 0.0]));
    for frame in data.chunks(CHANNELS) {
        assert_eq!(phone_pair(frame), [0.0, 0.0]);
        assert_eq!(frame[4], 0.0);
    }
}

#[test]
fn master_cue_off_keeps_the_headphones_silent_at_every_knob_position() {
    let mut engine = playing();
    let (mut sender, mut receiver) = RingBuffer::new(8);
    for position in [0.0, 0.5, 1.0] {
        push(&mut sender, Command::SetMasterCue(false));
        push(&mut sender, Command::SetCueMix(position));
        let data = render(&mut engine, &mut receiver);
        assert!(!engine.master_cue());
        assert_eq!(engine.cue_mix(), position);
        assert_silent_headphones(&data);
    }
}

#[test]
fn master_cue_on_scales_the_master_by_the_cue_mix() {
    let mut engine = playing();
    let (mut sender, mut receiver) = RingBuffer::new(8);

    push(&mut sender, Command::SetMasterCue(true));
    push(&mut sender, Command::SetCueMix(0.0));
    let silent = render(&mut engine, &mut receiver);
    assert!(engine.master_cue());
    assert_eq!(engine.cue_mix(), 0.0);
    assert_silent_headphones(&silent);

    push(&mut sender, Command::SetCueMix(1.0));
    let full = render(&mut engine, &mut receiver);
    for frame in full.chunks(CHANNELS) {
        let main = main_pair(frame);
        assert_ne!(main, [0.0, 0.0]);
        assert_eq!(phone_pair(frame), main);
        assert_eq!(frame[4], 0.0);
    }

    push(&mut sender, Command::SetCueMix(0.5));
    let half = render(&mut engine, &mut receiver);
    assert_eq!(engine.cue_mix(), 0.5);
    for frame in half.chunks(CHANNELS) {
        let main = main_pair(frame);
        assert_ne!(main, [0.0, 0.0]);
        assert_eq!(phone_pair(frame), [main[0] * 0.5, main[1] * 0.5]);
        assert_eq!(frame[4], 0.0);
    }

    push(&mut sender, Command::SetMasterCue(false));
    push(&mut sender, Command::SetCueMix(1.0));
    let closed = render(&mut engine, &mut receiver);
    assert!(!engine.master_cue());
    assert_silent_headphones(&closed);
}
