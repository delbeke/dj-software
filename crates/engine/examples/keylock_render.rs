//! Render part of a file through a deck with key lock on, to listen to and to
//! measure: `keylock_render <in> <out.wav> <tempo> [seek s] [length s] [rate] [runs]`.
//! The output is 32-bit float WAV, in 256-frame buffers like a sound card asks.

use std::time::Instant;

use dj_engine::{decode, Deck};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 4 {
        eprintln!("keylock_render <in> <out.wav> <tempo> [seek s] [length s] [rate] [runs]");
        std::process::exit(2);
    }
    let number = |index: usize, default: f64| {
        args.get(index)
            .map_or(default, |text| text.parse().expect("a number"))
    };
    let tempo = number(3, 1.0);
    let seek = number(4, 0.0);
    let seconds = number(5, 20.0);
    let rate = number(6, 48_000.0) as u32;
    let runs = number(7, 5.0) as usize;

    let audio = decode(&std::fs::read(&args[1]).expect("read the input")).expect("decode");
    let mut out = vec![[0.0f32; 2]; (seconds * f64::from(rate)) as usize];
    // The system interrupts now and then. The best of a few runs of the same
    // buffer is what the engine itself needs.
    let mut took = vec![f64::MAX; out.len().div_ceil(256)];
    for _ in 0..runs {
        let mut deck = Deck::new();
        deck.load(audio.clone());
        deck.set_key_lock(true);
        deck.set_tempo(tempo);
        deck.seek_frames(seek * f64::from(audio.sample_rate));
        deck.play();
        for (buffer, best) in out.chunks_mut(256).zip(&mut took) {
            let at = Instant::now();
            deck.process(buffer, rate);
            *best = best.min(at.elapsed().as_secs_f64() * 1e6);
        }
    }
    took.sort_by(f64::total_cmp);
    let at = |share: f64| took[((took.len() - 1) as f64 * share) as usize];
    println!(
        "us per 256-frame buffer: median {:.0}, 99% {:.0}, slowest {:.0}, of {:.0} available",
        at(0.5),
        at(0.99),
        at(1.0),
        256e6 / f64::from(rate)
    );
    std::fs::write(&args[2], wav(&out, rate)).expect("write the output");
}

fn wav(frames: &[[f32; 2]], rate: u32) -> Vec<u8> {
    let length = frames.len() as u32 * 8;
    let mut out = Vec::with_capacity(44 + length as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + length).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&3u16.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 8).to_le_bytes());
    out.extend_from_slice(&8u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&length.to_le_bytes());
    for sample in frames.iter().flatten() {
        out.extend_from_slice(&sample.to_le_bytes());
    }
    out
}
