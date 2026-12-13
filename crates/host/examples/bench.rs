//! Runs the shipped analyser over audio files for `experiments/bench.py`.
//!
//! Reads one path per line on stdin and prints one tab-separated row per
//! file: path, tempo in BPM, first beat in seconds, key, and length in
//! seconds. A field the analyser could not measure is `-`. The decode is
//! the one the decks use, so the times are the times a deck plays.

use std::io::{BufRead, Write};

fn main() {
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    for line in std::io::stdin().lock().lines() {
        let Ok(path) = line else { break };
        let path = path.trim();
        if path.is_empty() {
            continue;
        }
        let Ok(bytes) = std::fs::read(path) else {
            eprintln!("cannot read {path}");
            continue;
        };
        let Ok(audio) = dj_engine::decode(&bytes) else {
            eprintln!("cannot decode {path}");
            continue;
        };
        let rate = audio.sample_rate;
        let mono: Vec<f32> = audio
            .frames
            .iter()
            .map(|frame| (frame[0] + frame[1]) * 0.5)
            .collect();
        let grid = dj_analyser::estimate_grid(&mono, rate);
        let key = dj_analyser::estimate_key(&mono, rate);
        let seconds = mono.len() as f64 / f64::from(rate);
        let (bpm, first) = match grid {
            Some(grid) => (
                format!("{:.4}", grid.bpm),
                format!("{:.5}", grid.origin_frame / f64::from(rate)),
            ),
            None => ("-".into(), "-".into()),
        };
        let key = key.map_or_else(|| "-".to_string(), |key| key.name().to_string());
        let _ = writeln!(out, "{path}\t{bpm}\t{first}\t{key}\t{seconds:.3}");
    }
}
