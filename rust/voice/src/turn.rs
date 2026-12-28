//! When a person starts speaking, pauses, goes on and finishes. It is told how
//! likely each block is speech and looks only at how loud it is.

use crate::mic::level;

/// Samples in one block: 32 ms.
pub const FRAME: usize = 512;

const START: f32 = 0.5;
const STOP: f32 = 0.35;
/// A block this far in dB under the loudest of the turn is someone else, or the
/// room: the turn can end while others still talk.
pub const DROP: f32 = 18.0;
/// How fast the loudest block is forgotten, in dB a block.
const FADE: f32 = 0.1;
/// Speech blocks in a row before it counts, so a click does not.
const ONSET: usize = 3;
/// Blocks kept from before the start, so the first sound is not cut off.
const LEAD: usize = 10;
/// Quiet blocks before the words so far are read: 192 ms.
const PAUSE: usize = 6;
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

pub struct Turns {
    sound: Vec<f32>,
    speaking: bool,
    run: usize,
    quiet: usize,
    paused: bool,
    /// The loudest recent block of the turn, in dB.
    peak: f32,
    drop: f32,
    held: bool,
}

impl Default for Turns {
    fn default() -> Self {
        Turns::new(DROP)
    }
}

impl Turns {
    pub fn new(drop: f32) -> Self {
        Turns {
            sound: Vec::new(),
            speaking: false,
            run: 0,
            quiet: 0,
            paused: false,
            peak: -120.0,
            drop,
            held: false,
        }
    }

    pub fn speaking(&self) -> bool {
        self.speaking
    }

    /// Drops whatever was being said.
    pub fn clear(&mut self) {
        *self = Turns {
            held: self.held,
            ..Turns::new(self.drop)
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
        let loud = level(frame);
        self.peak = (self.peak - FADE).max(if speech >= START { loud } else { -120.0 });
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
        if speech >= STOP && loud >= self.peak - self.drop {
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
