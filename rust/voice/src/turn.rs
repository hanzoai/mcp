//! When a person starts speaking, pauses, goes on and finishes. It is told how
//! likely each block is speech and looks only at how loud it is.

use std::collections::VecDeque;

/// Samples in one block: 32 ms.
pub const FRAME: usize = 512;

const START: f32 = 0.5;
const STOP: f32 = 0.35;
/// A block this far in dB under the speaker is someone else, or the room: the
/// turn can end while others still talk.
const DROP: f32 = 10.0;
/// Blocks the loudness is taken over, so a gap between words is not an end.
const SPAN: usize = 8;
/// Speech blocks in a row before it counts, so a click does not.
const ONSET: usize = 3;
/// Blocks kept from before the start, so the first sound is not cut off: 512 ms.
const LEAD: usize = 16;
/// Quiet blocks before the words so far are read: 64 ms. The read then runs
/// through the silence that ends the request, and its words are ready with it.
const PAUSE: usize = 2;
/// Quiet blocks that finish a request: 320 ms.
const END: usize = 10;
/// The longest one request may run: 30 s.
const LONGEST: usize = 30 * 16_000 / FRAME;

#[derive(Debug, PartialEq)]
pub enum Turn {
    Started,
    /// Quiet for a moment. What has been said so far; work on it may begin.
    Paused(Vec<f32>),
    /// They went on: whatever began at the pause is thrown away.
    Resumed,
    /// The request is over.
    Ended(Vec<f32>),
}

#[derive(Default)]
pub struct Turns {
    sound: Vec<f32>,
    speaking: bool,
    run: usize,
    quiet: usize,
    paused: bool,
    /// The power of the last `SPAN` blocks.
    near: VecDeque<f32>,
    /// How loud each speech block of the turn was, in dB, loudest first.
    said: Vec<f32>,
    held: bool,
}

impl Turns {
    pub fn speaking(&self) -> bool {
        self.speaking
    }

    /// The sound of the turn so far.
    pub fn sound(&self) -> &[f32] {
        &self.sound
    }

    /// Drops whatever was being said.
    pub fn clear(&mut self) {
        *self = Turns {
            held: self.held,
            ..Turns::default()
        };
    }

    /// While a key is held, only letting go ends the request: a silence does not.
    pub fn hold(&mut self, held: bool) {
        self.held = held;
    }

    /// The speaker says they are done, by letting the key go.
    pub fn finish(&mut self) -> Option<Turn> {
        let done = self
            .speaking
            .then(|| Turn::Ended(std::mem::take(&mut self.sound)));
        self.clear();
        done
    }

    /// Takes one block of `FRAME` samples and how likely it is speech.
    pub fn push(&mut self, frame: &[f32], speech: f32) -> Option<Turn> {
        self.sound.extend_from_slice(frame);
        if self.near.len() == SPAN {
            self.near.pop_front();
        }
        self.near.push_back(power(frame));
        if !self.speaking {
            self.run = if speech >= START { self.run + 1 } else { 0 };
            let keep = (LEAD + ONSET) * FRAME;
            if self.sound.len() > keep {
                self.sound.drain(..self.sound.len() - keep);
            }
            if self.run < ONSET {
                return None;
            }
            self.speaking = true;
            self.quiet = 0;
            self.paused = false;
            return Some(Turn::Started);
        }
        if speech >= START {
            let loud = decibels(power(frame));
            let at = self.said.partition_point(|&other| other > loud);
            self.said.insert(at, loud);
        }
        if speech >= STOP && !self.under() {
            self.quiet = 0;
            if std::mem::take(&mut self.paused) {
                return Some(Turn::Resumed);
            }
        } else {
            self.quiet += 1;
        }
        if (self.quiet >= END && !self.held) || self.sound.len() >= LONGEST * FRAME {
            let sound = std::mem::take(&mut self.sound);
            self.clear();
            return Some(Turn::Ended(sound));
        }
        if self.quiet == PAUSE {
            self.paused = true;
            return Some(Turn::Paused(self.sound.clone()));
        }
        None
    }
}

impl Turns {
    /// Whether what is heard now is far quieter than the speaker, taken as the
    /// loudest third of their speech.
    fn under(&self) -> bool {
        let loudest = &self.said[..self.said.len().div_ceil(3)];
        if loudest.is_empty() {
            return false;
        }
        let person = loudest.iter().sum::<f32>() / loudest.len() as f32;
        let near = self.near.iter().sum::<f32>() / self.near.len().max(1) as f32;
        // The mean is slow to rise when they go on after a gap; a block near
        // their own loudness is them at once.
        let last = self.near.back().copied().unwrap_or(0.0);
        decibels(near) < person - DROP && decibels(last) < person - DROP / 2.0
    }
}

fn power(frame: &[f32]) -> f32 {
    frame.iter().map(|v| v * v).sum::<f32>() / frame.len().max(1) as f32
}

fn decibels(power: f32) -> f32 {
    10.0 * power.max(1e-12).log10()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(turns: &mut Turns, script: &[(usize, f32)]) -> Vec<&'static str> {
        let mut seen = Vec::new();
        for &(blocks, speech) in script {
            for _ in 0..blocks {
                if let Some(turn) = turns.push(&[0.0; FRAME], speech) {
                    seen.push(match turn {
                        Turn::Started => "started",
                        Turn::Paused(_) => "paused",
                        Turn::Resumed => "resumed",
                        Turn::Ended(_) => "ended",
                    });
                }
            }
        }
        seen
    }

    #[test]
    fn a_request_starts_pauses_and_ends_once() {
        let mut turns = Turns::default();
        let seen = run(&mut turns, &[(20, 0.0), (30, 0.9), (40, 0.0)]);
        assert_eq!(seen, ["started", "paused", "ended"]);
        assert!(!turns.speaking());
    }

    #[test]
    fn going_on_after_a_pause_throws_the_early_start_away() {
        let mut turns = Turns::default();
        let seen = run(&mut turns, &[(10, 0.9), (8, 0.1), (10, 0.9), (12, 0.1)]);
        assert_eq!(seen, ["started", "paused", "resumed", "paused", "ended"]);
    }

    #[test]
    fn a_click_is_not_speech_and_the_start_is_kept() {
        let mut turns = Turns::default();
        assert!(run(&mut turns, &[(20, 0.0), (2, 0.9), (20, 0.0)]).is_empty());
        for _ in 0..3 {
            turns.push(&[1.0; FRAME], 0.9);
        }
        let mut sound = Vec::new();
        for _ in 0..END {
            if let Some(Turn::Ended(s)) = turns.push(&[0.0; FRAME], 0.0) {
                sound = s;
            }
        }
        assert_eq!(sound.len(), (LEAD + ONSET + END) * FRAME);
    }

    #[test]
    fn talk_far_under_the_speaker_does_not_hold_the_turn_open() {
        let mut turns = Turns::default();
        for _ in 0..20 {
            turns.push(&[0.3; FRAME], 0.9);
        }
        let ended =
            (0..2 * END).any(|_| matches!(turns.push(&[0.01; FRAME], 0.9), Some(Turn::Ended(_))));
        assert!(ended);
    }

    #[test]
    fn a_held_key_ends_the_request_and_a_silence_does_not() {
        let mut turns = Turns::default();
        turns.hold(true);
        let seen = run(&mut turns, &[(10, 0.9), (40, 0.0), (10, 0.9)]);
        assert_eq!(seen, ["started", "paused", "resumed"]);
        assert!(matches!(turns.finish(), Some(Turn::Ended(_))));
    }
}
