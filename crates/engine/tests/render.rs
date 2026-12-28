//! The engine is driven here the way the sound card will drive it later:
//! hand it a buffer, check the samples. No device is opened.

mod solo;

use std::f64::consts::PI;

use dj_engine::{decode, Audio, BeatGrid, Command};
use solo::Deck;

fn sine(frequency: f64, sample_rate: u32, frames: u32) -> Audio {
    let frames = frames as usize;
    let mut samples = Vec::with_capacity(frames);
    for i in 0..frames {
        let value = (2.0 * PI * frequency * i as f64 / sample_rate as f64).sin() as f32;
        samples.push([value, value]);
    }
    Audio::from_frames(sample_rate, samples)
}

/// 440 Hz up to `switch_at`, 880 Hz after it, so the pitch says which part
/// of the file is playing.
fn two_tones(sample_rate: u32, switch_at: u32, frames: u32) -> Audio {
    let samples = (0..frames)
        .map(|i| {
            let frequency = if i < switch_at { 440.0 } else { 880.0 };
            let value = (2.0 * PI * frequency * i as f64 / sample_rate as f64).sin() as f32;
            [value, value]
        })
        .collect();
    Audio::from_frames(sample_rate, samples)
}

fn render(deck: &mut Deck, frames: u32, rate: u32) -> Vec<[f32; 2]> {
    let mut out = vec![[0.0; 2]; frames as usize];
    deck.process(&mut out, rate);
    out
}

/// Render in 256-frame buffers, the way a sound card asks.
fn render_buffers(deck: &mut Deck, frames: u32, rate: u32) -> Vec<[f32; 2]> {
    let mut out = vec![[0.0; 2]; frames as usize];
    for buffer in out.chunks_mut(256) {
        deck.process(buffer, rate);
    }
    out
}

fn left(frames: &[[f32; 2]]) -> Vec<f32> {
    frames.iter().map(|frame| frame[0]).collect()
}

/// Power of `frequency` in `samples`, via the Goertzel algorithm. Compared
/// against another bin, this says which pitch is actually in the buffer.
fn goertzel_power(samples: &[f32], sample_rate: u32, frequency: f64) -> f64 {
    let n = samples.len() as f64;
    let k = (0.5 + n * frequency / sample_rate as f64).floor();
    let coeff = 2.0 * (2.0 * PI * k / n).cos();
    let mut s1 = 0.0;
    let mut s2 = 0.0;
    for &sample in samples {
        let s0 = sample as f64 + coeff * s1 - s2;
        s2 = s1;
        s1 = s0;
    }
    s1 * s1 + s2 * s2 - coeff * s1 * s2
}

fn max_step(samples: &[[f32; 2]]) -> f32 {
    samples
        .windows(2)
        .map(|pair| (pair[1][0] - pair[0][0]).abs())
        .fold(0.0, f32::max)
}

/// Largest sample-to-sample jump a pure sine of this frequency can make.
fn sine_max_step(frequency: f64, sample_rate: u32) -> f32 {
    (2.0 * (PI * frequency / sample_rate as f64).sin()) as f32
}

#[test]
fn normal_speed_copies_the_recording() {
    let rate = 48_000;
    let audio = sine(440.0, rate, rate);
    let mut deck = Deck::new();
    deck.load(audio.clone());
    deck.play();

    let out = render(&mut deck, 1_000, rate);
    for (got, want) in out.iter().zip(audio.frames.iter()) {
        assert!((got[0] - want[0]).abs() < 1e-5, "{got:?} != {want:?}");
        assert!((got[1] - want[1]).abs() < 1e-5);
    }
    assert!((deck.position_frames() - 1_000.0).abs() < 1e-6);
}

#[test]
fn key_lock_at_double_tempo_keeps_the_pitch() {
    let rate = 48_000;
    let mut deck = Deck::new();
    deck.load(sine(440.0, rate, rate * 6));
    deck.set_key_lock(true);
    deck.set_tempo(2.0);
    deck.play();

    // The stretcher has a startup latency. Measure the settled part of the tone.
    let out = render(&mut deck, rate * 2, rate);
    let left: Vec<f32> = out[rate as usize / 2..]
        .iter()
        .map(|frame| frame[0])
        .collect();
    let at_440 = goertzel_power(&left, rate, 440.0);
    let at_880 = goertzel_power(&left, rate, 880.0);
    assert!(
        at_440 > at_880 * 50.0 && at_440 > 1_000.0,
        "key lock should stay at 440 Hz, 440={at_440} 880={at_880}"
    );
}

#[test]
fn key_lock_after_unity_tempo_plays_from_the_playhead() {
    let rate = 48_000;
    let mut deck = Deck::new();
    deck.load(two_tones(rate, rate, rate * 4));
    deck.set_key_lock(true);
    deck.set_tempo(1.05);
    deck.play();
    render_buffers(&mut deck, rate / 4, rate);

    // Unity runs on the plain reader and walks into the 880 Hz half.
    deck.set_tempo(1.0);
    render_buffers(&mut deck, rate * 3 / 2, rate);

    deck.set_tempo(1.05);
    let out = left(&render_buffers(&mut deck, rate / 4, rate));
    let at_440 = goertzel_power(&out[2_048..], rate, 440.0);
    let at_880 = goertzel_power(&out[2_048..], rate, 880.0);
    assert!(
        at_880 > at_440 * 50.0,
        "the stretcher replayed an old grain, 440={at_440} 880={at_880}"
    );
}

#[test]
fn key_lock_takes_over_from_unity_without_a_click() {
    let rate = 48_000;
    let mut deck = Deck::new();
    deck.load(sine(440.0, rate, rate * 2));
    deck.set_key_lock(true);
    deck.play();
    let mut out = render_buffers(&mut deck, 4_096, rate);
    // A sync bend of a fraction of a percent moves the deck off unity.
    deck.set_tempo(1.003);
    out.extend(render_buffers(&mut deck, 4_096, rate));

    let around = &out[4_096 - 64..4_096 + 1_024];
    let biggest = max_step(around);
    let allowed = sine_max_step(440.0, rate) * 4.0;
    assert!(
        biggest < allowed,
        "switching to the stretcher clicked: step {biggest} exceeded {allowed}"
    );
    // One 440 Hz cycle is about 109 frames, so each window holds a peak.
    for cycle in around.chunks(110) {
        let peak = cycle.iter().map(|frame| frame[0].abs()).fold(0.0, f32::max);
        assert!(peak > 0.9, "the switch dropped out, peak {peak}");
    }
}

#[test]
fn leaving_a_key_locked_loop_plays_on_from_the_loop() {
    let rate = 48_000;
    let mut deck = Deck::new();
    deck.load(two_tones(rate, rate, rate * 3));
    deck.set_key_lock(true);
    deck.set_tempo(1.05);
    assert!(deck.set_loop(12_000.0, 24_000.0));
    deck.play();
    // Twelve laps. The stretcher must wrap with the playhead every time.
    render_buffers(&mut deck, rate * 3, rate);

    deck.apply(Command::ClearLoop);
    let out = left(&render_buffers(&mut deck, rate / 5, rate));
    let at_440 = goertzel_power(&out[2_048..], rate, 440.0);
    let at_880 = goertzel_power(&out[2_048..], rate, 880.0);
    assert!(
        at_440 > at_880 * 50.0 && at_440 > 1_000.0,
        "after the loop the deck should play on from inside it, 440={at_440} 880={at_880}"
    );
}

#[test]
fn a_key_locked_loop_does_not_click() {
    let rate = 48_000;
    let mut deck = Deck::new();
    deck.load(sine(440.0, rate, rate * 2));
    deck.set_key_lock(true);
    deck.set_tempo(1.1);
    assert!(deck.set_loop(10_000.0, 11_000.0));
    deck.play();

    let out = render_buffers(&mut deck, rate, rate);
    let biggest = max_step(&out);
    let allowed = sine_max_step(440.0, rate) * 4.0;
    assert!(
        biggest < allowed,
        "key-locked loop click: step {biggest} exceeded {allowed}"
    );
    assert!(out.iter().any(|frame| frame[0].abs() > 0.5));
}

#[test]
fn double_tempo_doubles_the_frequency() {
    let rate = 48_000;
    let mut deck = Deck::new();
    deck.load(sine(440.0, rate, rate * 4));
    deck.set_tempo(2.0);
    deck.play();

    let out = render(&mut deck, rate, rate);
    let left: Vec<f32> = out.iter().map(|frame| frame[0]).collect();
    let at_880 = goertzel_power(&left, rate, 880.0);
    let at_440 = goertzel_power(&left, rate, 440.0);
    assert!(
        at_880 > at_440 * 100.0,
        "expected 880 Hz to dominate, 880={at_880} 440={at_440}"
    );
}

#[test]
fn a_latched_beat_loop_stays_on_and_does_not_click() {
    let rate = 48_000;
    let beat = rate as f64 * 60.0 / 120.0;
    let mut deck = Deck::new();
    // A beat is not a whole number of 440 Hz cycles, so a hard wrap clicks.
    deck.load(sine(440.0, rate, rate * 8));
    deck.set_grid(Some(BeatGrid {
        bpm: 120.0,
        origin: 0.0,
    }));
    deck.seek_frames(1_000.0);
    deck.play();

    let lead = render(&mut deck, 500, rate);
    deck.apply(Command::BeatLoop(1.0));
    assert!(!deck.is_rolling());
    assert!(deck.slip_position().is_none());
    let (start, end) = deck.loop_region().expect("the beat loop latches");
    assert!(
        (start - 0.0).abs() < 1e-6 && (end - beat).abs() < 1e-6,
        "region {start}..{end}, beat {beat}"
    );

    // Two laps, and no release. The pad coming up does not clear it.
    let laps = render(&mut deck, (beat * 2.0) as u32, rate);
    let (start, end) = deck
        .loop_region()
        .expect("releasing the pad left the loop on");
    let position = deck.position_frames();
    assert!(
        position >= start && position < end,
        "playhead {position} left the loop {start}..{end}"
    );

    let mut heard = lead;
    heard.extend_from_slice(&laps);
    let biggest = max_step(&heard);
    let allowed = sine_max_step(440.0, rate) * 4.0;
    assert!(
        biggest < allowed,
        "beat loop click: step {biggest} exceeded {allowed}"
    );
    assert!(laps.iter().any(|frame| frame[0].abs() > 0.5));

    // The same length as a roll ends when the pad is released.
    let mut roll = Deck::new();
    roll.load(sine(440.0, rate, rate * 8));
    roll.set_grid(Some(BeatGrid {
        bpm: 120.0,
        origin: 0.0,
    }));
    roll.play();
    roll.apply(Command::LoopRoll(1.0));
    let _ = render(&mut roll, beat as u32, rate);
    assert!(roll.is_rolling());
    roll.apply(Command::LoopRollRelease);
    assert!(
        roll.loop_region().is_none(),
        "a roll must not stay on after release"
    );
    assert!(!roll.is_rolling());
}

#[test]
fn a_key_locked_beat_loop_does_not_click() {
    let rate = 48_000;
    let mut deck = Deck::new();
    deck.load(sine(440.0, rate, rate * 8));
    deck.set_grid(Some(BeatGrid {
        bpm: 120.0,
        origin: 0.0,
    }));
    deck.set_key_lock(true);
    deck.set_tempo(1.1);
    deck.seek_frames(12_000.0);
    deck.play();
    deck.apply(Command::BeatLoop(1.0));

    let out = render_buffers(&mut deck, rate, rate);
    let biggest = max_step(&out);
    let allowed = sine_max_step(440.0, rate) * 4.0;
    assert!(
        biggest < allowed,
        "key-locked beat loop click: step {biggest} exceeded {allowed}"
    );
    assert!(deck.loop_region().is_some());
    assert!(!deck.is_rolling());
}

#[test]
fn resizing_a_loop_ahead_of_the_playhead_does_not_click() {
    // The out point stays thousands of frames ahead of the grain, so a reset
    // would be a click on audio the listener has not reached.
    let unchanged = render_resized(false, 1.0, None);
    let halved = render_resized(false, 1.0, Some(Command::LoopHalve));
    let doubled = render_resized(false, 1.0, Some(Command::LoopDouble));
    assert_audio_matches(&halved, &unchanged, "linear halve");
    assert_audio_matches(&doubled, &unchanged, "linear double");

    let locked = render_resized(true, 1.1, None);
    let locked_halved = render_resized(true, 1.1, Some(Command::LoopHalve));
    let locked_doubled = render_resized(true, 1.1, Some(Command::LoopDouble));
    assert_audio_matches(&locked_halved, &locked, "key-locked halve");
    assert_audio_matches(&locked_doubled, &locked, "key-locked double");
}

/// Play inside a long loop, then optionally resize it while the out point is
/// still far ahead of the playhead. The returned audio includes that edit.
fn render_resized(key_lock: bool, tempo: f64, command: Option<Command>) -> Vec<[f32; 2]> {
    let rate = 48_000;
    let mut deck = Deck::new();
    deck.load(sine(440.0, rate, rate * 8));
    deck.set_key_lock(key_lock);
    deck.set_tempo(tempo);
    assert!(deck.set_loop(0.0, 96_000.0));
    deck.seek_frames(2_000.0);
    deck.play();

    let mut heard = render_buffers(&mut deck, 4_096, rate);
    let position = deck.position_frames();
    let (start, end) = deck.loop_region().expect("the loop is on");
    assert!(
        end - position > 8_000.0,
        "the out point is not ahead of the playhead: position {position} end {end}"
    );
    if let Some(command) = command {
        deck.apply(command);
        let (moved_start, moved_end) = deck.loop_region().expect("resize keeps the loop");
        assert!((moved_start - start).abs() < 1e-6, "the in point moved");
        let factor = match command {
            Command::LoopHalve => 0.5,
            Command::LoopDouble => 2.0,
            _ => panic!("unexpected command"),
        };
        assert!(
            (moved_end - (start + (end - start) * factor)).abs() < 1e-6,
            "end {moved_end}"
        );
        assert!(
            (deck.position_frames() - position).abs() < 1e-6,
            "a resize ahead of the playhead seeked"
        );
        assert!(
            moved_end - position > 8_000.0,
            "the new out point is not ahead: position {position} end {moved_end}"
        );
    }
    heard.extend(render_buffers(&mut deck, 4_096, rate));
    let after = deck.position_frames();
    let limit = deck.loop_region().unwrap().1;
    assert!(
        after < limit - 2_000.0,
        "playback reached the out point during the comparison, position {after} end {limit}"
    );

    let biggest = max_step(&heard);
    let allowed = sine_max_step(440.0, rate) * 4.0;
    assert!(
        biggest < allowed,
        "resize click: step {biggest} exceeded {allowed}"
    );
    assert!(heard.iter().any(|frame| frame[0].abs() > 0.5));
    heard
}

/// A rising ramp. A sine hides a moved out point when both land on the same
/// phase; each frame here is a different sample.
fn ramp(slope: f32, sample_rate: u32, frames: u32) -> Audio {
    let frames = (0..frames)
        .map(|i| {
            let value = i as f32 * slope;
            [value, value]
        })
        .collect();
    Audio::from_frames(sample_rate, frames)
}

#[test]
fn a_resize_inside_the_loop_join_does_not_click() {
    // 6 ms at 48 kHz is 288 frames. The playhead is 12 frames into that blend.
    for (key_lock, tempo, lead_in) in [
        (false, 1.0, 0),
        (false, 1.0, 12),
        (true, 1.0, 0),
        (true, 1.0, 12),
        (true, 1.1, 0),
        (true, 1.1, 12),
    ] {
        let plain = render_join(key_lock, tempo, None, lead_in);
        let halved = render_join(key_lock, tempo, Some(Command::LoopHalve), lead_in);
        let doubled = render_join(key_lock, tempo, Some(Command::LoopDouble), lead_in);
        let label = format!("key_lock {key_lock} tempo {tempo} lead {lead_in}");
        assert_audio_matches(&halved, &plain, &format!("halve {label}"));
        assert_audio_matches(&doubled, &plain, &format!("double {label}"));
    }
}

/// One lap has already wrapped under key lock. The grain still draining
/// started before the out point, so its read is past that point while the
/// playhead is only a few frames into the fade. Resetting the stretcher
/// there drops the overlap. Keeping the grain, the resized deck matches one
/// that was never resized.
#[test]
fn a_resize_after_one_wrap_keeps_the_stretcher_grain() {
    let rate = 48_000u32;
    let played = frames_until_the_playhead_is_inside_the_join_after_one_wrap(rate);
    for command in [Command::LoopHalve, Command::LoopDouble] {
        let plain = render_after_one_wrap(rate, played, None);
        let resized = render_after_one_wrap(rate, played, Some(command));
        assert_audio_matches(
            &resized,
            &plain,
            &format!("a {command:?} inside the join reset the stretcher grain"),
        );
    }
}

/// The lap after the resize blends from the out point the loop has now, not
/// the one the previous join was already using.
#[test]
fn the_next_lap_after_a_resize_uses_the_new_out_point() {
    let rate = 48_000u32;
    let slope = 0.002f32;
    let fade = 0.006 * rate as f32;
    let mut deck = Deck::new();
    deck.load(ramp(slope, rate, rate));
    assert!(deck.set_loop(0.0, 2_000.0));
    deck.seek_frames(12.0);
    deck.play();
    deck.apply(Command::LoopDouble);
    assert_eq!(deck.loop_region(), Some((0.0, 4_000.0)));

    let out = render(&mut deck, 4_000, rate);
    // Frame i reads source frame 12 + i. Frame 3988 reads the out point.
    let wrap_at = 3_988;
    let at_out = 4_000.0 * slope;
    assert!(
        (out[wrap_at][0] - at_out).abs() < 1e-3,
        "the wrap sample was {}, the new out point is {at_out}",
        out[wrap_at][0]
    );
    let rel = 1.0f32;
    let head = rel * slope;
    let t = rel / fade;
    let from_new = (4_001.0 * slope) + (head - 4_001.0 * slope) * t;
    let from_old = (2_001.0 * slope) + (head - 2_001.0 * slope) * t;
    let next = out[wrap_at + 1][0];
    assert!(
        (next - from_new).abs() < 1e-3,
        "the new lap blended from the old out point, sample {next} wanted {from_new}"
    );
    assert!(
        (next - from_old).abs() > 1.0,
        "sample {next} still matches the out point from before the double"
    );
}

/// How many output frames, in 256-frame buffers, land the playhead inside the
/// fade after exactly one wrap. A seek to frame 12 never reaches this: the
/// grain has not read past the out point, so the resize does not reset it.
fn frames_until_the_playhead_is_inside_the_join_after_one_wrap(rate: u32) -> u32 {
    let mut deck = deck_looped_at_tempo(rate);
    let mut played = 0u32;
    let mut previous = deck.position_frames();
    for _ in 0..400 {
        render(&mut deck, 256, rate);
        played += 256;
        let position = deck.position_frames();
        if position + 1.0 < previous {
            assert!(
                position < 288.0,
                "the wrap landed past the fade, position {position}"
            );
            assert!(position > 0.0, "the wrap landed on the loop head");
            // One lap is 24_000 source frames. Two laps would have played
            // more than that twice over at this tempo.
            assert!(
                played < 40_000,
                "playback wrapped more than once, {played} frames"
            );
            return played;
        }
        previous = position;
    }
    panic!("the loop never wrapped");
}

fn deck_looped_at_tempo(rate: u32) -> Deck {
    let mut deck = Deck::new();
    deck.load(ramp(0.002, rate, rate * 2));
    deck.set_key_lock(true);
    deck.set_tempo(1.1);
    assert!(deck.set_loop(0.0, 24_000.0));
    deck.play();
    deck
}

/// Play through one wrap, then optionally resize, then the next 800 frames.
fn render_after_one_wrap(rate: u32, played: u32, command: Option<Command>) -> Vec<[f32; 2]> {
    let mut deck = deck_looped_at_tempo(rate);
    render_buffers(&mut deck, played, rate);
    let position = deck.position_frames();
    assert!(
        position > 0.0 && position < 288.0,
        "playhead {position} is not inside the fade after one wrap"
    );
    if let Some(command) = command {
        deck.apply(command);
        assert!(
            (deck.position_frames() - position).abs() < 1e-6,
            "a resize inside the join seeked"
        );
    }
    render(&mut deck, 800, rate)
}

/// Playhead inside the 6 ms join. `lead_in` is how many frames run before the resize.
fn render_join(
    key_lock: bool,
    tempo: f64,
    command: Option<Command>,
    lead_in: u32,
) -> Vec<[f32; 2]> {
    let rate = 48_000u32;
    let mut deck = Deck::new();
    // Full scale at the end of the file. The stretcher starts from a filtered
    // copy that holds a trace, 75 dB down, of the out point behind it.
    deck.load(ramp(0.00001, rate, rate * 2));
    deck.set_key_lock(key_lock);
    deck.set_tempo(tempo);
    assert!(deck.set_loop(0.0, 24_000.0));
    deck.seek_frames(12.0);
    deck.play();

    let mut heard = render(&mut deck, lead_in, rate);
    let position = deck.position_frames();
    assert!(
        position < 288.0,
        "left the join before the resize, position {position}"
    );
    if let Some(command) = command {
        let (start, end) = deck.loop_region().expect("the loop is on");
        deck.apply(command);
        assert!(
            (deck.position_frames() - position).abs() < 1e-6,
            "a resize inside the join seeked"
        );
        let factor = match command {
            Command::LoopHalve => 0.5,
            Command::LoopDouble => 2.0,
            _ => unreachable!(),
        };
        let (_, new_end) = deck.loop_region().expect("resize keeps the loop");
        assert!(
            (new_end - (start + (end - start) * factor)).abs() < 1e-4,
            "end {new_end}"
        );
    }
    heard.extend(render(&mut deck, 400, rate));
    let after = deck.position_frames();
    let limit = deck.loop_region().unwrap().1;
    assert!(
        after < limit - 2_000.0,
        "playback reached the out point, position {after} end {limit}"
    );
    heard
}

fn assert_audio_matches(got: &[[f32; 2]], want: &[[f32; 2]], label: &str) {
    assert_eq!(got.len(), want.len(), "{label}");
    let mut worst = 0.0f32;
    for (got, want) in got.iter().zip(want) {
        worst = worst.max((got[0] - want[0]).abs());
        worst = worst.max((got[1] - want[1]).abs());
    }
    assert!(
        worst < 1e-4,
        "{label} changed the audio by {worst} before the playhead reached the edit"
    );
}

#[test]
fn a_loop_stays_inside_and_does_not_click() {
    let rate = 48_000;
    // 1000 frames is not a whole number of 440 Hz cycles, so a hard wrap
    // splices two unrelated parts of the wave and clicks.
    let loop_start = 500.0;
    let loop_end = 1_500.0;
    let mut deck = Deck::new();
    deck.load(sine(440.0, rate, rate));
    assert!(deck.set_loop(loop_start, loop_end));
    deck.play();

    let out = render(&mut deck, rate, rate);
    let (start, end) = deck.loop_region().unwrap();
    let position = deck.position_frames();
    assert!(
        position >= start && position < end,
        "playhead {position} left the loop {start}..{end}"
    );

    let biggest = max_step(&out);
    let allowed = sine_max_step(440.0, rate) * 4.0;
    assert!(
        biggest < allowed,
        "loop click: step {biggest} exceeded {allowed}"
    );
    assert!(out.iter().any(|frame| frame[0].abs() > 0.5));
}

#[test]
fn seeking_past_a_loop_clears_it() {
    let mut deck = Deck::new();
    deck.load(sine(440.0, 48_000, 48_000));
    assert!(deck.set_loop(100.0, 2_000.0));
    deck.seek_frames(10_000.0);
    assert!(deck.loop_region().is_none());
    assert!((deck.position_frames() - 10_000.0).abs() < 1e-6);
}

#[test]
fn commands_seek_and_play_before_the_next_buffer() {
    let rate = 48_000;
    let mut deck = Deck::new();
    deck.load(sine(440.0, rate, rate));
    deck.apply(Command::SeekFrames(12_000.0));
    deck.apply(Command::SetTempo(1.0));
    deck.apply(Command::Play);

    let _out = render(&mut deck, 10, rate);
    assert!((deck.position_frames() - 12_010.0).abs() < 1e-4);
}

/// Turn the wheel at `speed` for `seconds`. The controller sends a message
/// every 4 ms with the steps since the last one, 720 to a turn of 1.8 s.
/// Every buffer is returned, with a quiet tail for the record to arrive in.
fn turn(
    deck: &mut Deck,
    command: fn(f64) -> Command,
    speed: f64,
    seconds: f64,
    rate: u32,
) -> (f64, Vec<[f32; 2]>) {
    const STEP: f64 = 1.8 / 720.0;
    let (mut sent, mut out) = (0.0, Vec::new());
    for message in 1..=(seconds / 0.004).round() as u32 {
        let steps = (f64::from(message) * 0.004 * speed / STEP + 1e-6).floor();
        if steps != sent {
            deck.apply(command((steps - sent) * STEP));
            sent = steps;
        }
        out.extend(render(deck, rate / 250, rate));
    }
    for _ in 0..100 {
        out.extend(render(deck, rate / 250, rate));
    }
    (sent * STEP, out)
}

#[test]
fn the_record_goes_as_far_and_as_fast_as_the_hand() {
    // The file and the card have different rates, as they usually do.
    let (file, card) = (44_100, 48_000);
    for command in [Command::Scrub as fn(f64) -> Command, Command::Scratch] {
        for speed in [0.02, 0.25, 1.0, 3.0, -1.0] {
            let mut deck = Deck::new();
            deck.load(sine(440.0, file, file * 20));
            deck.seek_frames(f64::from(file) * 8.0);
            let start = deck.position_frames();
            deck.apply(command(0.0));
            let (hand, _) = turn(&mut deck, command, speed, 2.0, card);
            let moved = (deck.position_frames() - start) / f64::from(file);
            assert!(hand.abs() > 0.03, "the hand turned {hand} s");
            assert!(
                (moved - hand).abs() < 1e-4,
                "at {speed} the hand turned {hand} s and the record {moved} s"
            );
            assert!(!deck.is_playing());
        }
    }
}

#[test]
fn a_platter_at_record_speed_sounds_like_the_record() {
    let rate = 48_000;
    let mut deck = Deck::new();
    deck.load(sine(440.0, rate, rate * 10));
    deck.set_key_lock(true);
    let (_, out) = turn(&mut deck, Command::Scrub, 1.0, 2.0, rate);
    let heard = left(&out[rate as usize / 2..rate as usize * 3 / 2]);
    let tone = goertzel_power(&heard, rate, 440.0);
    // The messages come 250 times a second. A flutter would be beside the tone.
    for side in [190.0, 690.0, 415.0, 466.0] {
        let other = goertzel_power(&heard, rate, side);
        assert!(other < tone * 1e-3, "{side} Hz: {other} beside {tone}");
    }
}

#[test]
fn the_platter_moves_the_same_in_any_buffer_size() {
    let rate = 48_000;
    let place = |buffer: u32| {
        let mut deck = Deck::new();
        deck.load(sine(440.0, rate, rate * 4));
        deck.apply(Command::Scratch(0.05));
        for _ in 0..960 / buffer {
            let _ = render(&mut deck, buffer, rate);
        }
        deck.position_frames()
    };
    assert!(place(960) > 1_000.0);
    assert!((place(960) - place(32)).abs() < 1e-3);
}

#[test]
fn single_steps_of_the_wheel_do_not_click() {
    let rate = 48_000;
    let mut deck = Deck::new();
    deck.load(sine(100.0, rate, rate * 4));
    deck.seek_frames(120.0);
    let mut out = Vec::new();
    for _ in 0..12 {
        deck.apply(Command::Scrub(0.0025));
        out.extend(render_buffers(&mut deck, rate / 4, rate));
    }
    assert!(out.iter().any(|frame| frame[0].abs() > 0.1), "it is heard");
    assert_eq!(out.last(), Some(&[0.0, 0.0]));
    let step = max_step(&out);
    assert!(step < 0.02, "a step of {step}");
}

#[test]
fn lifting_the_platter_on_a_paused_deck_ends_where_the_hand_did() {
    let rate = 48_000;
    let mut deck = Deck::new();
    deck.load(sine(440.0, rate, rate * 4));
    deck.apply(Command::Scratch(0.1));
    let _ = render(&mut deck, 256, rate);
    deck.apply(Command::ScratchRelease);
    let _ = render_buffers(&mut deck, rate, rate);
    assert!((deck.position_frames() - 4_800.0).abs() < 1.0);
    assert!(!deck.is_playing());
}

#[test]
fn a_shifted_platter_seeks_in_silence_and_plays_on_release() {
    let rate = 48_000;
    let mut parked = Deck::new();
    parked.load(sine(440.0, rate, rate * 30));
    parked.apply(Command::Scratch(0.0));
    parked.apply(Command::ScratchRelease);
    assert!(
        !parked.is_playing(),
        "lifting a normal scratch leaves a paused deck paused"
    );

    let mut deck = Deck::new();
    deck.load(sine(440.0, rate, rate * 30));
    deck.apply(Command::Play);
    deck.apply(Command::Search);
    let held = render(&mut deck, 256, rate);
    assert!(
        held.iter().all(|sample| *sample == [0.0, 0.0]),
        "a silent seek should not play"
    );
    assert!(
        (deck.position_frames()).abs() < 1.0,
        "holding the platter should not move the playhead"
    );

    deck.apply(Command::Scan(1.6));
    let once = deck.position_frames();
    assert!(
        (once - 3_840.0).abs() < 1e-6,
        "one tick should seek 80 ms, got {once}"
    );
    deck.apply(Command::Scan(1.6));
    let twice = deck.position_frames();
    assert!(
        (twice - once * 2.0).abs() < 1.0,
        "a second tick should continue the seek: {once} then {twice}"
    );
    deck.apply(Command::Scan(-0.8));
    let landed = deck.position_frames();
    assert!(
        (landed - (twice - once * 0.5)).abs() < 1.0,
        "a backward tick should seek back: {twice} then {landed}"
    );

    let during = render(&mut deck, rate / 10, rate);
    assert!(
        during.iter().all(|sample| *sample == [0.0, 0.0]),
        "turning the platter should stay silent"
    );
    assert!(
        (deck.position_frames() - landed).abs() < 1.0,
        "silence should not move the playhead, at {}",
        deck.position_frames()
    );

    deck.apply(Command::ScratchRelease);
    assert!(
        deck.is_playing(),
        "lifting the platter should keep a playing deck playing"
    );
    let heard = render(&mut deck, rate / 10, rate);
    assert!(
        heard.iter().any(|sample| sample[0].abs() > 0.1),
        "playback should be audible"
    );
    assert!(
        deck.position_frames() > landed + 100.0,
        "playback should leave the seek, at {}",
        deck.position_frames()
    );

    let mut paused = Deck::new();
    paused.load(sine(440.0, rate, rate * 30));
    paused.apply(Command::Search);
    paused.apply(Command::Scan(1.6));
    let sought = paused.position_frames();
    assert!(sought > 0.0, "the seek should move a paused deck");
    paused.apply(Command::ScratchRelease);
    assert!(
        !paused.is_playing(),
        "a seek on a paused deck leaves it paused"
    );
    let after = render(&mut paused, rate / 10, rate);
    assert!(
        after.iter().all(|sample| *sample == [0.0, 0.0]),
        "a paused deck stays silent after the seek"
    );
    assert!(
        (paused.position_frames() - sought).abs() < 1.0,
        "a paused deck stays where the seek landed, at {}",
        paused.position_frames()
    );
}

#[test]
fn a_jog_tick_fades_back_to_the_fader() {
    let rate = 48_000;
    let mut deck = Deck::new();
    deck.load(sine(440.0, rate, rate * 2));
    deck.play();
    deck.apply(Command::Jog(0.2));
    assert!((deck.playback_tempo() - 1.2).abs() < 1e-9);

    let _ = render(&mut deck, rate, rate);
    assert!(
        (deck.playback_tempo() - 1.0).abs() < 1e-3,
        "jog should be gone after a second, tempo {}",
        deck.playback_tempo()
    );
}

#[test]
fn a_paused_wheel_scrubs_then_play_uses_the_fader() {
    let rate = 48_000;
    let mut deck = Deck::new();
    deck.load(sine(440.0, rate, rate * 4));
    let start = deck.position_frames();
    deck.apply(Command::Scrub(0.05));

    let _ = render(&mut deck, rate / 10, rate);
    assert!(
        deck.position_frames() > start + 100.0,
        "a paused wheel should move the playhead, position {}",
        deck.position_frames()
    );

    let _ = render(&mut deck, rate, rate);
    assert!(
        !deck.is_playing(),
        "the wheel stopping should not start playback"
    );
    assert!(
        (deck.playback_tempo() - 1.0).abs() < 1e-3,
        "the fader should be back, tempo {}",
        deck.playback_tempo()
    );

    deck.apply(Command::Play);
    let parked = deck.position_frames();
    let _ = render(&mut deck, rate / 10, rate);
    assert!(
        deck.position_frames() > parked + 1_000.0,
        "play should move at the fader, position {}",
        deck.position_frames()
    );
}

#[test]
fn a_held_platter_keeps_play_from_moving_until_release() {
    let rate = 48_000;
    let mut deck = Deck::new();
    deck.load(sine(440.0, rate, rate * 2));
    deck.seek_frames(1_000.0);
    deck.apply(Command::Scratch(0.0));
    deck.apply(Command::Play);

    let _ = render(&mut deck, rate / 10, rate);
    assert!(
        (deck.position_frames() - 1_000.0).abs() < 1.0,
        "a held platter stays put, position {}",
        deck.position_frames()
    );

    deck.apply(Command::ScratchRelease);
    let _ = render(&mut deck, rate / 10, rate);
    assert!(
        deck.position_frames() > 2_000.0,
        "lifting the platter should resume, position {}",
        deck.position_frames()
    );
}

#[test]
fn a_reverse_scratch_wraps_inside_the_loop() {
    let mut deck = Deck::new();
    deck.load(sine(440.0, 48_000, 48_000));
    assert!(deck.set_loop(1_000.0, 2_000.0));
    deck.seek_frames(1_000.0);
    // 480 frames back from the in point.
    deck.apply(Command::Scratch(-0.01));

    let _ = render_buffers(&mut deck, 24_000, 48_000);
    assert!(
        (deck.position_frames() - 1_520.0).abs() < 1.0,
        "position {}",
        deck.position_frames()
    );
}

#[test]
fn a_paused_deck_is_silent() {
    let mut deck = Deck::new();
    deck.load(sine(440.0, 48_000, 1_000));
    let out = render(&mut deck, 64, 48_000);
    assert!(out.iter().all(|frame| *frame == [0.0, 0.0]));
}

#[test]
fn a_decoded_file_plays_back_its_pitch() {
    let rate = 48_000;
    let audio = sine(440.0, rate, rate);
    let bytes = pcm16_wav(&audio);
    let decoded = decode(&bytes).expect("wav should decode");
    assert_eq!(decoded.sample_rate, rate);
    assert!(decoded.frames.len() > (rate / 2) as usize);

    let mut deck = Deck::new();
    deck.load(decoded);
    deck.play();
    let out = render(&mut deck, rate, rate);
    let left: Vec<f32> = out.iter().map(|frame| frame[0]).collect();
    let at_440 = goertzel_power(&left, rate, 440.0);
    let at_880 = goertzel_power(&left, rate, 880.0);
    assert!(at_440 > at_880 * 100.0, "440={at_440} 880={at_880}");
}

/// A stereo 16-bit PCM WAV, so the decoder test does not depend on a fixture file.
fn pcm16_wav(audio: &Audio) -> Vec<u8> {
    let mut data = Vec::with_capacity(audio.frames.len() * 4);
    for frame in &audio.frames {
        for sample in frame {
            let scaled = (sample.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16;
            data.extend_from_slice(&scaled.to_le_bytes());
        }
    }
    let data_len = data.len() as u32;
    let mut out = Vec::with_capacity(44 + data.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&audio.sample_rate.to_le_bytes());
    out.extend_from_slice(&(audio.sample_rate * 4).to_le_bytes());
    out.extend_from_slice(&4u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    out.extend_from_slice(&data);
    out
}

/// Level of exactly `hz` in `samples`, 1 for a full-scale sine. Over two
/// seconds a tone that is half a hertz off is gone.
fn level_at(samples: &[f32], rate: u32, hz: f64) -> f64 {
    let (mut re, mut im) = (0.0, 0.0);
    for (index, sample) in samples.iter().enumerate() {
        let phase = 2.0 * PI * hz * index as f64 / f64::from(rate);
        re += f64::from(*sample) * phase.cos();
        im += f64::from(*sample) * phase.sin();
    }
    re.hypot(im) * 2.0 / samples.len() as f64
}

/// A 44.1 kHz file on a 48 kHz card, which is the usual pair. The grains used
/// to be copied frame for frame, so every key-locked track played 1.5
/// semitones sharp, and bass notes were not locked at all.
#[test]
fn key_lock_keeps_the_pitch_on_a_card_with_another_rate() {
    for tempo in [0.84, 0.92, 1.08, 1.16] {
        for tone in [55.0, 110.0, 440.0, 3_000.0] {
            let mut deck = Deck::new();
            deck.load(sine(tone, 44_100, 44_100 * 6));
            deck.set_key_lock(true);
            deck.set_tempo(tempo);
            deck.play();
            let out = left(&render_buffers(&mut deck, 48_000 * 3, 48_000));
            let settled = &out[24_000..24_000 + 96_000];
            let level = level_at(settled, 48_000, tone);
            assert!(
                (level - 1.0).abs() < 0.05,
                "{tone} Hz at tempo {tempo} has level {level}"
            );
        }
    }
}

/// A thump with a click in front, like a kick drum.
fn kick(index: usize, rate: f64) -> f32 {
    let t = index as f64 / rate;
    let body = (2.0 * PI * (50.0 * t + 5.4 * (1.0 - (-t / 0.03).exp()))).sin();
    let click = (index as f64 * 2.1).sin() * (1.0 - index as f64 / 96.0).max(0.0);
    ((body * 0.6 + click * 0.3) * (-t / 0.09).exp()) as f32
}

#[test]
fn a_key_locked_kick_lands_on_the_beat_and_stays_sharp() {
    let rate = 48_000;
    let mut frames = vec![[0.0; 2]; 48_000 * 8];
    for beat in 0..16 {
        for index in 0..12_000 {
            frames[beat * 24_000 + index] = [kick(index, 48_000.0); 2];
        }
    }
    for tempo in [0.92, 1.08] {
        let mut deck = Deck::new();
        deck.load(Audio::from_frames(rate, frames.clone()));
        deck.set_key_lock(true);
        deck.set_tempo(tempo);
        deck.play();
        let out = left(&render_buffers(&mut deck, rate * 6, rate));
        let energy = |range: std::ops::Range<usize>| -> f32 {
            let len = range.len() as f32;
            out[range].iter().map(|s| s * s).sum::<f32>() / len
        };
        for beat in 2..10 {
            let at = (beat as f64 * 24_000.0 / tempo).round() as usize;
            // The first 4 ms, which is what makes a kick hit.
            let want: f32 = (0..192).map(|i| kick(i, 48_000.0).powi(2)).sum::<f32>() / 192.0;
            let got = energy(at..at + 192);
            let decibels = 10.0 * (got / want).log10();
            assert!(
                decibels.abs() < 1.5,
                "tempo {tempo}: the attack of beat {beat} changed by {decibels} dB"
            );
            let early = 10.0 * (energy(at - 960..at - 96) / want).log10();
            assert!(
                early < -25.0,
                "tempo {tempo}: beat {beat} is heard early, at {early} dB"
            );
        }
    }
}

/// The stretcher reads ahead. A loop left just before its end must not let
/// the head of the loop through.
#[test]
fn leaving_a_key_locked_loop_late_does_not_play_its_head() {
    let rate = 48_000;
    let frames = (0..rate * 4)
        .map(|i| {
            // Silence at the head of the loop, a tone everywhere else.
            let loud = !(24_000..34_000).contains(&i);
            let value = (2.0 * PI * 440.0 * f64::from(i) / f64::from(rate)).sin();
            [if loud { value as f32 } else { 0.0 }; 2]
        })
        .collect();
    let mut deck = Deck::new();
    deck.load(Audio::from_frames(rate, frames));
    deck.set_key_lock(true);
    deck.set_tempo(1.05);
    assert!(deck.set_loop(24_000.0, 72_000.0));
    deck.seek_frames(60_000.0);
    deck.play();
    while deck.position_frames() < 71_000.0 {
        render(&mut deck, 64, rate);
    }
    deck.apply(Command::ClearLoop);
    let out = render_buffers(&mut deck, 8_192, rate);
    for (index, cycle) in out.chunks(128).enumerate() {
        let peak = cycle.iter().map(|frame| frame[0].abs()).fold(0.0, f32::max);
        assert!(peak > 0.8, "a hole {} frames on, peak {peak}", index * 128);
    }
}

/// Sync bends a tempo back and forth over 1, and the button goes on and off.
/// Neither may click.
#[test]
fn crossing_unity_and_switching_key_lock_do_not_click() {
    let rate = 48_000;
    let mut deck = Deck::new();
    deck.load(sine(220.0, rate, rate * 20));
    deck.set_key_lock(true);
    deck.play();
    let mut out = Vec::new();
    for round in 0..6 {
        for tempo in [1.004, 1.0, 0.996, 1.0] {
            deck.set_tempo(tempo);
            out.extend(render_buffers(&mut deck, 4_096, rate));
        }
        deck.set_tempo(1.0);
        // Long enough for the plain reader to take over again.
        let pause = if round % 2 == 0 { rate * 3 / 2 } else { 2_048 };
        out.extend(render_buffers(&mut deck, pause, rate));
        deck.set_tempo(1.03);
        out.extend(render_buffers(&mut deck, 4_096, rate));
        deck.set_key_lock(false);
        out.extend(render_buffers(&mut deck, 4_096, rate));
        deck.set_key_lock(true);
    }
    let biggest = max_step(&out);
    let allowed = sine_max_step(220.0, rate) * 2.0;
    assert!(
        biggest < allowed,
        "a switch clicked: step {biggest} exceeded {allowed}"
    );
}

/// Power of the sound, and how much each short stretch of it repeats itself a
/// few milliseconds later. Hiss that repeats itself sounds metallic.
fn level_and_repeats(samples: &[f32]) -> (f64, f64) {
    const BLOCK: usize = 2_048;
    let (mut power, mut repeats) = (0.0, 0.0);
    let blocks = samples.chunks_exact(BLOCK);
    let count = blocks.len() as f64;
    for block in blocks {
        let product = |lag: usize| -> f64 {
            block[lag..]
                .iter()
                .zip(block)
                .map(|(a, b)| f64::from(a * b))
                .sum::<f64>()
                / (BLOCK - lag) as f64
        };
        let level = product(0);
        power += level / count;
        let squares: f64 = (64..512).map(|lag| (product(lag) / level).powi(2)).sum();
        repeats += squares / 448.0 / count;
    }
    (power, repeats)
}

#[test]
fn key_locked_hiss_at_half_speed_does_not_ring() {
    let rate = 48_000;
    let mut seed = 1u32;
    let hiss: Vec<[f32; 2]> = (0..rate * 4)
        .map(|_| {
            [(); 2].map(|()| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5
            })
        })
        .collect();
    let (level, repeats) = level_and_repeats(&left(&hiss));

    let mut deck = Deck::new();
    deck.load(Audio::from_frames(rate, hiss));
    deck.set_key_lock(true);
    deck.set_tempo(0.5);
    deck.play();
    let out = left(&render_buffers(&mut deck, rate * 7, rate));
    let (slow_level, slow_repeats) = level_and_repeats(&out[rate as usize / 2..]);

    let louder = 10.0 * (slow_level / level).log10();
    assert!(louder.abs() < 1.0, "the hiss changed level by {louder} dB");
    let more = slow_repeats / repeats;
    assert!(more < 1.5, "the hiss repeats itself {more} times as much");
}

/// Power outside the harmonics of `tone`, over the power in them, in decibels.
fn stray(samples: &[f32], rate: u32, tone: f64, harmonics: u32) -> f64 {
    let total: f64 = samples.iter().map(|s| f64::from(*s).powi(2)).sum::<f64>();
    let kept: f64 = (1..=harmonics)
        .map(|h| level_at(samples, rate, tone * f64::from(h)).powi(2) / 2.0)
        .sum::<f64>()
        * samples.len() as f64;
    10.0 * ((total - kept).abs() / kept).log10()
}

/// Harmonics of a bass note that share a bin of the grain used to beat against
/// each other, 22 dB below the note.
#[test]
fn a_key_locked_bass_note_stays_clean() {
    let rate = 48_000;
    let frames = (0..rate * 6)
        .map(|i| {
            let t = f64::from(i) / f64::from(rate);
            let value: f64 = (1..=18)
                .map(|h| (2.0 * PI * 55.0 * f64::from(h) * t + f64::from(h * h)).sin() / f64::from(h))
                .sum();
            [value as f32 * 0.3; 2]
        })
        .collect();
    let audio = Audio::from_frames(rate, frames);
    for tempo in [0.92, 1.04] {
        let mut deck = Deck::new();
        deck.load(audio.clone());
        deck.set_key_lock(true);
        deck.set_tempo(tempo);
        deck.play();
        let out = left(&render_buffers(&mut deck, rate * 5, rate));
        // Whole periods of 55 Hz.
        let stray = stray(&out[48_000..48_000 + 96_000], rate, 55.0, 18);
        assert!(stray < -30.0, "tempo {tempo}: {stray} dB beside the note");
    }
}

/// The harmonics of a voice line up once per period. A stretcher that only
/// carries each of them on lets them drift apart, which sounds hollow.
#[test]
fn a_key_locked_voice_keeps_its_harmonics_in_step() {
    let rate = 48_000;
    // A low voice that slides from note to note, in semitones.
    let notes = [0.0, 3.0, 5.0, 7.0, 5.0, 3.0, 2.0, -2.0];
    let (mut phase, mut note) = (0.0, 0.0);
    let frames: Vec<[f32; 2]> = (0..rate * 8)
        .map(|i| {
            let t = f64::from(i) / f64::from(rate);
            note += (notes[t as usize % 8] - note) * 0.0006;
            let vibrato = 0.45 * (2.0 * PI * 5.6 * t).sin();
            phase += 2.0 * PI * 98.0 * ((note + vibrato) / 12.0).exp2() / f64::from(rate);
            let value: f64 = (1..=30).map(|h| (phase * f64::from(h)).cos()).sum();
            [value as f32 / 20.0; 2]
        })
        .collect();
    // Peak over level of each short stretch, which is highest in step.
    let crest = |samples: &[f32]| {
        let blocks = samples.chunks_exact(1_024);
        let count = blocks.len() as f32;
        blocks
            .map(|block| {
                let power = block.iter().map(|s| s * s).sum::<f32>() / 1_024.0;
                block.iter().fold(0.0f32, |top, s| top.max(*s)) / power.sqrt()
            })
            .sum::<f32>()
            / count
    };
    let recorded = crest(&left(&frames));
    for tempo in [0.92, 1.04] {
        let mut deck = Deck::new();
        deck.load(Audio::from_frames(rate, frames.clone()));
        deck.set_key_lock(true);
        deck.set_tempo(tempo);
        deck.play();
        let out = left(&render_buffers(&mut deck, rate * 7, rate));
        let kept = crest(&out[rate as usize..]) / recorded;
        assert!(kept > 0.8, "tempo {tempo}: {kept} of the crest is left");
    }
}
