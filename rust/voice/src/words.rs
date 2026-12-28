//! The few words voice acts on by itself: yes, no and stop, in six languages.
//! Only a whole utterance counts. "stop the music" is a request, not "stop".

use std::time::{Duration, Instant};

use unicode_normalization::UnicodeNormalization;

use crate::Language;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Word {
    Yes,
    No,
    Stop,
}

fn lists(
    language: Language,
) -> (
    &'static [&'static str],
    &'static [&'static str],
    &'static [&'static str],
) {
    match language {
        Language::En => (
            &["yes", "yeah", "yep", "yes please", "go ahead", "do it"],
            &["no", "nope", "no thanks", "don't", "do not"],
            &[
                "stop",
                "stop it",
                "stop that",
                "please stop",
                "cancel",
                "hanzo stop",
            ],
        ),
        Language::Zh => (
            &["是", "是的", "好", "好的", "可以", "确定", "對", "对"],
            &["不", "不是", "不要", "不行", "不用", "别"],
            &["停", "停止", "停下", "停下来", "取消", "别说了"],
        ),
        Language::Fr => (
            &["oui", "ouais", "vas-y", "oui vas-y", "allez-y", "fais-le"],
            &["non", "non merci", "pas ça"],
            &["stop", "arrête", "arrêtez", "arrête-toi", "annule"],
        ),
        Language::Ko => (
            &["네", "예", "응", "그래", "좋아", "좋아요"],
            &["아니", "아니요", "아니오", "안 돼", "싫어"],
            &["그만", "그만해", "멈춰", "멈춰요", "중지", "정지", "취소"],
        ),
        Language::Pl => (
            &["tak", "jasne", "tak proszę", "zrób to"],
            &["nie", "nie dziękuję"],
            &[
                "stop",
                "przestań",
                "zatrzymaj",
                "zatrzymaj się",
                "stój",
                "anuluj",
            ],
        ),
        Language::Es => (
            &["sí", "si", "claro", "adelante", "hazlo", "sí por favor"],
            &["no", "no gracias"],
            &[
                "para", "párate", "detente", "alto", "basta", "stop", "cancela",
            ],
        ),
    }
}

/// Lower case, composed, without punctuation or spare space.
pub(crate) fn plain(text: &str) -> String {
    let kept: String = text
        .nfkc()
        .flat_map(char::to_lowercase)
        .map(|c| {
            if c.is_alphanumeric() || c == '\'' || c == '-' {
                c
            } else {
                ' '
            }
        })
        .collect();
    kept.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The word the whole utterance is, if it is one of the three.
pub fn read(language: Language, text: &str) -> Option<Word> {
    let said = plain(text);
    let (yes, no, stop) = lists(language);
    let is = |list: &[&str]| {
        list.iter().any(|w| {
            let w = plain(w);
            // Chinese comes back with or without spaces.
            said == w || (language == Language::Zh && said.replace(' ', "") == w)
        })
    };
    if is(stop) {
        Some(Word::Stop)
    } else if is(no) {
        Some(Word::No)
    } else if is(yes) {
        Some(Word::Yes)
    } else {
        None
    }
}

/// The marks that end a clause.
const BREAKS: [char; 10] = [',', '.', '!', '?', ';', '，', '。', '！', '？', '、'];

/// The word the first clause is: the "no" of "no, the other one".
pub(crate) fn leading(language: Language, text: &str) -> Option<Word> {
    let first = text.split(BREAKS).find(|part| !plain(part).is_empty())?;
    read(language, first)
}

/// Whether the utterance ends in "stop", whatever came before it.
pub(crate) fn stops(language: Language, text: &str) -> bool {
    let said = plain(text);
    let (_, _, stop) = lists(language);
    stop.iter().any(|w| {
        let w = plain(w);
        match said.strip_suffix(&w) {
            // Chinese is written without spaces between words.
            Some(before) => language == Language::Zh || before.is_empty() || before.ends_with(' '),
            None => false,
        }
    })
}

/// How long a question takes a spoken answer.
const OPEN: Duration = Duration::from_secs(30);

/// The one question a yes or no may answer.
#[derive(Clone, Copy, Debug)]
pub struct Question {
    pub step: u64,
    /// Whether the person's rules let a spoken yes allow this step. The caller
    /// asks the pilot; voice never decides it. A spoken no needs no leave.
    pub aloud: bool,
    /// When the person had been asked: only speech that began later answers.
    pub asked: Instant,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Allow(u64),
    Refuse(u64),
    /// A yes to a step a spoken word may not allow.
    Elsewhere(u64),
}

/// What a yes or no that began at `began` answers. Takes the question, so it is
/// answered once.
pub fn answer(question: &mut Option<Question>, word: Word, began: Instant) -> Option<Answer> {
    let open = (*question)?;
    if began < open.asked || began.duration_since(open.asked) > OPEN {
        return None;
    }
    let answer = match word {
        Word::Yes if !open.aloud => return Some(Answer::Elsewhere(open.step)),
        Word::Yes => Answer::Allow(open.step),
        Word::No => Answer::Refuse(open.step),
        Word::Stop => return None,
    };
    *question = None;
    Some(answer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_whole_utterance_counts() {
        assert_eq!(read(Language::En, "Yes."), Some(Word::Yes));
        assert_eq!(read(Language::En, "Stop!"), Some(Word::Stop));
        assert_eq!(read(Language::En, "stop the music"), None);
        assert_eq!(read(Language::En, "yesterday"), None);
        assert_eq!(read(Language::Zh, "停止。"), Some(Word::Stop));
        assert_eq!(read(Language::Ko, "아니요"), Some(Word::No));
        assert_eq!(read(Language::Es, "Sí"), Some(Word::Yes));
        assert_eq!(read(Language::Fr, "Arrête !"), Some(Word::Stop));
        assert_eq!(read(Language::Pl, "Tak."), Some(Word::Yes));
    }

    #[test]
    fn the_first_clause_and_a_closing_stop_are_read() {
        assert_eq!(leading(Language::En, "No, click Search."), Some(Word::No));
        assert_eq!(leading(Language::En, "Nobody came."), None);
        assert!(stops(Language::En, "Done. Open browser. Stop."));
        assert!(!stops(Language::En, "that was a full stopgap"));
        assert!(!stops(Language::En, "stop the music"));
        assert!(stops(Language::Zh, "好的停止。"));
    }

    #[test]
    fn every_language_has_all_three_and_no_word_means_two_things() {
        for language in Language::ALL {
            let (yes, no, stop) = lists(language);
            for (list, word) in [(yes, Word::Yes), (no, Word::No), (stop, Word::Stop)] {
                assert!(!list.is_empty());
                for said in list {
                    assert_eq!(read(language, said), Some(word), "{language:?} {said}");
                }
            }
        }
    }

    #[test]
    fn a_yes_answers_only_the_question_just_asked_and_only_once() {
        let asked = Instant::now();
        let later = asked + Duration::from_secs(1);
        let open = Question {
            step: 7,
            aloud: true,
            asked,
        };
        let mut question = None;
        assert_eq!(answer(&mut question, Word::Yes, later), None);
        question = Some(open);
        assert_eq!(
            answer(&mut question, Word::Yes, asked - Duration::from_millis(1)),
            None
        );
        assert_eq!(
            answer(&mut question, Word::Yes, asked + Duration::from_secs(31)),
            None
        );
        assert_eq!(
            answer(&mut question, Word::Yes, later),
            Some(Answer::Allow(7))
        );
        assert_eq!(answer(&mut question, Word::Yes, later), None);
    }

    #[test]
    fn a_final_step_is_not_allowed_by_voice_but_may_be_refused() {
        let asked = Instant::now();
        let mut question = Some(Question {
            step: 3,
            aloud: false,
            asked,
        });
        assert_eq!(
            answer(&mut question, Word::Yes, asked),
            Some(Answer::Elsewhere(3))
        );
        assert_eq!(
            answer(&mut question, Word::No, asked),
            Some(Answer::Refuse(3))
        );
    }
}
