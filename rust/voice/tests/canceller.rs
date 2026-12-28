//! What the speaker plays is taken out of what the microphone hears.

mod support;

use hanzo_voice::{echo::Echo, turn::FRAME, RATE};
use support::{jobs, spoken, Room};

const HZ: usize = RATE as usize;

/// White noise, the same for the same seed.
fn noise(count: usize, seed: u32) -> Vec<f32> {
    let mut seed = seed.wrapping_mul(0x9e37_79b9) | 1;
    (0..count)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            (seed as f32 / u32::MAX as f32 - 0.5) * 0.2
        })
        .collect()
}

fn power(sound: &[f32]) -> f32 {
    sound.iter().map(|v| v * v).sum::<f32>() / sound.len().max(1) as f32
}

/// `played` heard again `delay` samples later.
fn echoed(played: &[f32], delay: usize, gain: f32) -> Vec<f32> {
    (0..played.len())
        .map(|i| i.checked_sub(delay).map_or(0.0, |j| played[j] * gain))
        .collect()
}

/// Both sides 10 ms at a time, as they arrive.
fn clean(echo: &mut Echo, microphone: &[f32], played: &[f32], piece: usize) -> Vec<f32> {
    let mut out = Vec::new();
    for (i, near) in microphone.chunks(piece).enumerate() {
        let start = i * piece;
        if start < played.len() {
            echo.played(&played[start..(start + near.len()).min(played.len())]);
        }
        out.extend(echo.heard(near));
    }
    out
}

/// How loud the end is after, as a share of before.
fn left(out: &[f32], microphone: &[f32], last: usize) -> f32 {
    power(&out[out.len() - last..]) / power(&microphone[microphone.len() - last..])
}

#[test]
fn nothing_playing_leaves_a_voice_as_it_was() {
    let voice = spoken("Please open the calendar on my computer.");
    let out = clean(&mut Echo::default(), &voice, &[], 160);
    let share = power(&out) / power(&voice);
    assert!((0.8..1.2).contains(&share), "{share}");
}

#[test]
fn headphones_leave_a_voice_as_it_was() {
    let voice = spoken("Please open the calendar on my computer.");
    let mut microphone = vec![0.0; 8 * HZ];
    let from = microphone.len();
    microphone.extend_from_slice(&voice);
    let played = noise(microphone.len(), 4);
    let out = clean(&mut Echo::default(), &microphone, &played, 160);
    let whole = out.len().min(microphone.len());
    let share = power(&out[from..whole]) / power(&microphone[from..whole]);
    assert!(share > 0.7, "{share} of the voice is left");
}

#[test]
fn an_echo_is_taken_out_in_pieces_of_any_size() {
    let played = noise(10 * HZ, 5);
    let microphone = echoed(&played, 1600, 0.5);
    for piece in [160, 777, 1600] {
        let out = clean(&mut Echo::default(), &microphone, &played, piece);
        let share = left(&out, &microphone, 2 * HZ);
        assert!(
            share < 0.01,
            "pieces of {piece}: {share} of the echo is left"
        );
    }
}

#[test]
fn a_voice_over_an_echo_is_kept_however_low_the_microphone() {
    let voice = spoken("Please stop now.");
    let played = noise(12 * HZ, 6);
    let from = 10 * HZ;
    for gain in [1.0, 0.03] {
        let mut microphone = echoed(&played, 1600, 0.5);
        for (m, v) in microphone[from..].iter_mut().zip(&voice) {
            *m += v;
        }
        microphone.iter_mut().for_each(|m| *m *= gain);
        let out = clean(&mut Echo::default(), &microphone, &played, 160);
        let span = from..(from + voice.len()).min(out.len());
        let said: Vec<f32> = voice.iter().map(|v| v * gain).collect();
        let kept = power(&out[span]) / power(&said);
        let before = power(&out[8 * HZ..9 * HZ]) / power(&said);
        assert!(
            kept > 0.4 && kept > 20.0 * before,
            "gain {gain}: {kept} kept, {before} echo"
        );
    }
}

#[test]
fn an_echo_is_taken_out_after_a_silent_stretch() {
    let mut echo = Echo::default();
    for (turn, seed) in [7, 8].into_iter().enumerate() {
        let played = noise(8 * HZ, seed);
        let microphone = echoed(&played, 1600, 0.5);
        let out = clean(&mut echo, &microphone, &played, 160);
        let share = left(&out, &microphone, 2 * HZ);
        assert!(share < 0.02, "reply {turn}: {share} of the echo is left");
        // Five seconds in which nothing plays.
        clean(&mut echo, &noise(5 * HZ, seed + 10), &[], 160);
    }
}

#[test]
fn an_echo_is_taken_out_though_the_speaker_clock_runs_fast() {
    // 200 parts in a million: the microphone's samples drift off the played.
    let voice = spoken("Please open the calendar on my computer and read me the first letter.");
    let played: Vec<f32> = voice.iter().copied().cycle().take(30 * HZ).collect();
    let microphone: Vec<f32> = (0..played.len())
        .map(|i| {
            let at = i as f64 * 1.0002 - 1600.0;
            if at < 0.0 {
                return 0.0;
            }
            let (j, part) = (at as usize, at.fract() as f32);
            let next = played.get(j + 1).copied().unwrap_or(0.0);
            0.5 * (played.get(j).copied().unwrap_or(0.0) * (1.0 - part) + next * part)
        })
        .collect();
    let out = clean(&mut Echo::default(), &microphone, &played, 160);
    let share = left(&out, &microphone, 5 * HZ);
    assert!(share < 0.05, "{share} of the echo is left");
}

/// The replies that were taken for a person when heard back.
fn heard_in(replies: &[&'static str]) -> Vec<&'static str> {
    let mut started = Vec::new();
    for reply in replies {
        let sound = spoken(reply);
        let mut played = sound.clone();
        played.resize(sound.len() + HZ, 0.0);
        let microphone = echoed(&played, 640, 0.3);
        let mut room = Room::new();
        room.core.speaking(true);
        let mut effects = Vec::new();
        for (far, near) in played.chunks(FRAME).zip(microphone.chunks(FRAME)) {
            room.core.played(far);
            effects.extend(room.hear(near));
        }
        if !jobs(&effects).is_empty() {
            started.push(*reply);
        }
    }
    started
}

#[test]
fn our_own_confirmations_through_the_room_start_nothing() {
    let started = heard_in(&[
        "Done, pressed Command T.",
        "Done, opened the browser.",
        "Done, scrolled down.",
    ]);
    assert!(started.is_empty(), "heard itself in {started:#?}");
}

#[test]
fn our_own_answers_through_the_room_start_nothing() {
    let started = heard_in(&[
        "You have three letters from the bank, the school and the club.",
        "Your reminders are to call Anna and to pay the invoices.",
        "There are two messages and five pictures in the folder.",
    ]);
    assert!(started.is_empty(), "heard itself in {started:#?}");
}
