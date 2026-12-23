//! The headphone pair. The master-cue button gates the master sum, and the
//! cue-mix knob blends that with the channel-cue sum. A per-deck cue adds
//! that deck, before the fader and the crossfader. With no deck cued, the
//! knob scales the master only while the button is on.

use dj_engine::{Audio, Command, Engine};
use dj_host::{render_engine, Directed};
use rtrb::{Consumer, Producer, RingBuffer};

const RATE: u32 = 48_000;
const CHANNELS: usize = 5;

fn playing() -> Engine {
    let mut engine = Engine::new(RATE);
    engine.set_crossfader(0.0);
    engine
        .deck_mut(0)
        .unwrap()
        .load(Audio::from_frames(RATE, vec![[0.5, -0.25]; RATE as usize]));
    engine.deck_mut(0).unwrap().play();
    engine
}

fn push(sender: &mut Producer<Directed>, command: Command) {
    // The deck number is ignored. The button and the knob belong to the mix.
    sender.push(Directed { deck: 7, command }).unwrap();
}

fn render(engine: &mut Engine, commands: &mut Consumer<Directed>) -> Vec<f32> {
    // The limiter holds the sound back for 3 ms, so what a command changed is
    // compared after that.
    let mut data = vec![1.0f32; 512 * CHANNELS];
    render_engine(engine, commands, &mut data, CHANNELS as u16);
    data.split_off(480 * CHANNELS)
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

const DECK_0: [f32; 2] = [0.5, -0.25];
const DECK_1: [f32; 2] = [0.25, 0.5];

fn two_decks() -> Engine {
    let mut engine = Engine::new(RATE);
    // Hard left, so main is deck 0 and deck 1 is only reachable through its cue.
    engine.set_crossfader(0.0);
    engine
        .deck_mut(0)
        .unwrap()
        .load(Audio::from_frames(RATE, vec![DECK_0; RATE as usize]));
    engine
        .deck_mut(1)
        .unwrap()
        .load(Audio::from_frames(RATE, vec![DECK_1; RATE as usize]));
    engine.deck_mut(0).unwrap().play();
    engine.deck_mut(1).unwrap().play();
    engine
}

fn push_deck(sender: &mut Producer<Directed>, deck: u8, command: Command) {
    sender.push(Directed { deck, command }).unwrap();
}

fn assert_frames(data: &[f32], main: [f32; 2], phone: [f32; 2]) {
    assert!(!data.is_empty());
    for frame in data.chunks(CHANNELS) {
        assert_eq!(main_pair(frame), main);
        assert_eq!(phone_pair(frame), phone);
        assert_eq!(frame[4], 0.0);
    }
}

fn scale(frame: [f32; 2], amount: f32) -> [f32; 2] {
    [frame[0] * amount, frame[1] * amount]
}

fn add(left: [f32; 2], right: [f32; 2]) -> [f32; 2] {
    [left[0] + right[0], left[1] + right[1]]
}

#[test]
fn a_cued_deck_is_heard_and_the_other_is_not() {
    let mut engine = two_decks();
    let (mut sender, mut receiver) = RingBuffer::new(8);

    push_deck(&mut sender, 1, Command::SetHeadphoneCue(true));
    push_deck(&mut sender, 7, Command::SetHeadphoneCue(true));
    push(&mut sender, Command::SetMasterCue(true));
    push(&mut sender, Command::SetCueMix(0.0));
    let only_one = render(&mut engine, &mut receiver);
    assert!(engine.headphone_cue(1));
    assert!(!engine.headphone_cue(0));
    assert!(!engine.headphone_cue(7));
    assert_frames(&only_one, DECK_0, DECK_1);

    // The channel fader is already out of the cue path. Pulling it to zero
    // keeps deck 1 in the headphones and leaves main on deck 0.
    push_deck(&mut sender, 1, Command::SetGain(0.0));
    let fader_down = render(&mut engine, &mut receiver);
    assert_eq!(engine.gain(1), 0.0);
    assert_frames(&fader_down, DECK_0, DECK_1);

    push_deck(&mut sender, 0, Command::SetHeadphoneCue(true));
    let both = render(&mut engine, &mut receiver);
    assert_frames(&both, DECK_0, add(DECK_0, DECK_1));

    push_deck(&mut sender, 1, Command::SetHeadphoneCue(false));
    let only_zero = render(&mut engine, &mut receiver);
    assert!(!engine.headphone_cue(1));
    assert_frames(&only_zero, DECK_0, DECK_0);
}

#[test]
fn cue_mix_zero_plays_cued_decks_and_one_plays_the_gated_master() {
    let mut engine = two_decks();
    let (mut sender, mut receiver) = RingBuffer::new(8);
    push_deck(&mut sender, 1, Command::SetHeadphoneCue(true));
    push(&mut sender, Command::SetMasterCue(true));

    push(&mut sender, Command::SetCueMix(0.0));
    let cues = render(&mut engine, &mut receiver);
    assert_eq!(engine.cue_mix(), 0.0);
    assert_frames(&cues, DECK_0, DECK_1);

    push(&mut sender, Command::SetCueMix(1.0));
    let master = render(&mut engine, &mut receiver);
    assert_eq!(engine.cue_mix(), 1.0);
    assert_frames(&master, DECK_0, DECK_0);

    push(&mut sender, Command::SetCueMix(0.5));
    let middle = render(&mut engine, &mut receiver);
    assert_eq!(engine.cue_mix(), 0.5);
    assert_frames(&middle, DECK_0, add(scale(DECK_1, 0.5), scale(DECK_0, 0.5)));
}

#[test]
fn master_button_off_leaves_the_master_side_silent() {
    let mut engine = two_decks();
    let (mut sender, mut receiver) = RingBuffer::new(8);
    push_deck(&mut sender, 1, Command::SetHeadphoneCue(true));
    push(&mut sender, Command::SetMasterCue(false));

    push(&mut sender, Command::SetCueMix(0.0));
    let cues = render(&mut engine, &mut receiver);
    assert!(!engine.master_cue());
    assert_frames(&cues, DECK_0, DECK_1);

    push(&mut sender, Command::SetCueMix(0.5));
    let half_cue = render(&mut engine, &mut receiver);
    assert_frames(&half_cue, DECK_0, scale(DECK_1, 0.5));

    push(&mut sender, Command::SetCueMix(1.0));
    let silent = render(&mut engine, &mut receiver);
    assert_frames(&silent, DECK_0, [0.0, 0.0]);
}
