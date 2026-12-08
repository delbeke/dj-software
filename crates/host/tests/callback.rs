//! The sound-card callback, driven here without a device: commands sit on the
//! queue until the buffer is rendered.

use dj_engine::{Audio, Command, Deck};
use dj_host::render_callback;
use rtrb::RingBuffer;

#[test]
fn queued_seek_and_play_happen_before_samples_are_written() {
    let (mut sender, mut receiver) = RingBuffer::new(8);
    let mut deck = Deck::new();
    deck.load(Audio {
        sample_rate: 48_000,
        frames: vec![[0.25, -0.25]; 8_000],
    });
    sender.push(Command::SeekFrames(1_000.0)).unwrap();
    sender.push(Command::Play).unwrap();

    let mut data = vec![0.0f32; 32];
    render_callback(&mut deck, &mut receiver, &mut data, 2, 48_000);

    assert!((deck.position_frames() - 1_016.0).abs() < 1e-6);
    assert!(data.iter().any(|sample| *sample != 0.0));
}

#[test]
fn a_paused_deck_writes_silence_until_play_arrives() {
    let (_sender, mut receiver) = RingBuffer::<Command>::new(8);
    let mut deck = Deck::new();
    deck.load(Audio {
        sample_rate: 48_000,
        frames: vec![[0.5, 0.5]; 1_000],
    });

    let mut data = vec![1.0f32; 8];
    render_callback(&mut deck, &mut receiver, &mut data, 2, 48_000);

    assert!(data.iter().all(|sample| *sample == 0.0));
    assert!(!deck.is_playing());
}
