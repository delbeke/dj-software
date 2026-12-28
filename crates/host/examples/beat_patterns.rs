//! Folds tracks onto their beat for `experiments/beat_template.py`.
//!
//! Reads one path per line on stdin and prints one tab-separated row per
//! file: path, tempo in BPM, first beat in seconds, length in seconds, and
//! the numbers of the pattern with a space between them. A file that cannot
//! be read, or has no beat, prints nothing. The first argument is the number
//! of files to work on at once.

use std::fmt::Write as _;
use std::io::{BufRead, Write};
use std::sync::atomic::{AtomicUsize, Ordering};

fn main() {
    let workers = std::env::args()
        .nth(1)
        .and_then(|count| count.parse().ok())
        .unwrap_or(4usize);
    let paths: Vec<String> = std::io::stdin()
        .lock()
        .lines()
        .map_while(Result::ok)
        .collect();
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                while let Some(path) = paths.get(next.fetch_add(1, Ordering::Relaxed)) {
                    if let Some(row) = row(path.trim()) {
                        let _ = writeln!(std::io::stdout().lock(), "{row}");
                    }
                }
            });
        }
    });
}

fn row(path: &str) -> Option<String> {
    let audio = dj_engine::decode(&std::fs::read(path).ok()?).ok()?;
    let rate = audio.sample_rate;
    let mono: Vec<f32> = audio
        .frames
        .iter()
        .map(|frame| (frame[0] + frame[1]) * 0.5)
        .collect();
    drop(audio);
    let (grid, pattern) = dj_analyser::beat_pattern(&mono, rate)?;
    let mut row = format!(
        "{path}\t{:.6}\t{:.6}\t{:.3}\t",
        grid.bpm,
        grid.origin_frame / f64::from(rate),
        mono.len() as f64 / f64::from(rate)
    );
    for value in pattern {
        let _ = write!(row, "{value:.3} ");
    }
    Some(row)
}
