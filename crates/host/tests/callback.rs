//! The sound-card callback, driven here without a device: commands sit on the
//! queue until the buffer is rendered.

use dj_engine::{Audio, Command, Engine};
use dj_host::{render_engine, Directed};
use rtrb::RingBuffer;

fn loaded(audio: Audio) -> Engine {
    let mut engine = Engine::with_decks(1, 48_000);
    engine.deck_mut(0).unwrap().load(audio);
    engine
}

#[test]
fn queued_seek_and_play_happen_before_samples_are_written() {
    let (mut sender, mut receiver) = RingBuffer::new(8);
    let mut engine = loaded(Audio::from_frames(48_000, vec![[0.25, -0.25]; 8_000]));
    for command in [Command::SeekFrames(1_000.0), Command::Play] {
        sender.push(Directed { deck: 0, command }).unwrap();
    }

    // Longer than the 3 ms the limiter holds back.
    let mut data = vec![0.0f32; 1_024];
    render_engine(&mut engine, &mut receiver, &mut data, 2);

    let position = engine.deck(0).unwrap().position_frames();
    assert!((position - 1_512.0).abs() < 1e-6, "{position}");
    assert!(data.iter().any(|sample| *sample != 0.0));
}

#[test]
fn a_paused_deck_writes_silence_until_play_arrives() {
    let (_sender, mut receiver) = RingBuffer::<Directed>::new(8);
    let mut engine = loaded(Audio::from_frames(48_000, vec![[0.5, 0.5]; 1_000]));

    let mut data = vec![1.0f32; 1_024];
    render_engine(&mut engine, &mut receiver, &mut data, 2);

    assert!(data.iter().all(|sample| *sample == 0.0));
    assert!(!engine.deck(0).unwrap().is_playing());
}
