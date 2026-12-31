//! Where a turn pauses and what sound it carries.

use hanzo_voice::turn::{Turn, Turns, FRAME};

/// Blocks of (count, loudness, chance of speech).
fn run(script: &[(usize, f32, f32)]) -> (Vec<&'static str>, Vec<Vec<f32>>) {
    let mut turns = Turns::default();
    let (mut seen, mut ended, mut n) = (Vec::new(), Vec::new(), 0);
    for &(blocks, level, speech) in script {
        for _ in 0..blocks {
            // The first sample of a block says which block it is.
            let mut frame = [level; FRAME];
            frame[0] = level + n as f32 * 1e-7;
            n += 1;
            if let Some(turn) = turns.push(&frame, speech) {
                seen.push(match turn {
                    Turn::Started => "started",
                    Turn::Paused(_) => "paused",
                    Turn::Resumed => "resumed",
                    Turn::Ended(sound) => {
                        ended.push(sound);
                        "ended"
                    }
                });
            }
        }
    }
    (seen, ended)
}

#[test]
fn silence_before_speech_and_noise_as_loud_as_speech_are_no_pause() {
    assert!(run(&[(31, 0.0005, 0.0)]).0.is_empty());
    assert_eq!(run(&[(16, 0.2, 0.9), (16, 0.08, 0.9)]).0, ["started"]);
}

#[test]
fn a_pause_is_heard_over_background_noise() {
    let script = [(16, 0.04, 0.1), (16, 0.2, 0.9), (7, 0.04, 0.1)];
    assert_eq!(run(&script).0, ["started", "paused"]);
}

#[test]
fn the_lead_in_is_the_sound_right_before_the_start() {
    let (_, ended) = run(&[(300, 0.001, 0.0), (10, 0.2, 0.9), (20, 0.001, 0.0)]);
    let first: Vec<usize> = ended[0]
        .chunks(FRAME)
        .map(|b| ((b[0] - b[1]) / 1e-7).round() as usize)
        .collect();
    // Speech starts at block 300; 16 blocks, 512 ms, come before it.
    assert_eq!(first[0], 300 - 16, "{first:?}");
    assert!(first.windows(2).all(|w| w[1] == w[0] + 1), "{first:?}");
}

#[test]
fn the_lead_in_never_repeats_the_turn_before() {
    let (_, ended) = run(&[
        (20, 0.2, 0.9),
        (10, 0.001, 0.0),
        (20, 0.2, 0.9),
        (10, 0.001, 0.0),
    ]);
    assert_eq!(ended.len(), 2);
    let total: usize = ended.iter().map(Vec::len).sum();
    assert!(
        total <= 60 * FRAME,
        "{total} samples from {} heard",
        60 * FRAME
    );
}
