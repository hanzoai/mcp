//! Replies said aloud, and what each recognizer writes down.

mod support;

use std::{fs, path::Path};

use hanzo_voice::{
    hear::Ear,
    say::{sentences, Manner, Mouth, VOICES},
    Language,
};
use support::{models, spoken};

#[test]
fn a_reply_is_cut_only_where_a_sentence_ends() {
    let cases: [(&str, &[&str]); 4] = [
        (" \n  \r\n ", &[]),
        (
            "你好。可以吗？好了！\n下一行",
            &["你好。", "可以吗？", "好了！", "下一行"],
        ),
        (
            "Dr. Lee paid $3.14. Done?!\nNext.",
            &["Dr. Lee paid $3.14.", "Done?!", "Next."],
        ),
        (
            "Try e.g. U.S. English. 然后用 v2.0.4。OK!",
            &["Try e.g. U.S. English.", "然后用 v2.0.4。", "OK!"],
        ),
    ];
    let wrong: Vec<_> = cases
        .iter()
        .filter(|(text, parts)| sentences(text) != *parts)
        .map(|(text, _)| (text, sentences(text)))
        .collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn the_chinese_voice_says_every_word() {
    let mouth = Mouth::new(&models(), Language::Zh).unwrap();
    let length = |text: &str| {
        mouth
            .say(text, Language::Zh, Manner::default())
            .map_or(0, |s| s.sound.len())
    };
    let bare = length("打开。");
    assert!(bare > 2400);
    let mut wrong = Vec::new();
    for word in ["Safari", "Figma", "GitHub", "emails", "Kowalski", "PDF"] {
        // A word of this size takes a quarter of a second at the very least.
        if length(&format!("打开 {word}。")) < bare + 6000 {
            wrong.push(word);
        }
        if length(word) < 2400 {
            wrong.push(word);
        }
    }
    wrong.dedup();
    assert!(wrong.is_empty(), "not said: {wrong:?}");
}

#[test]
fn chinese_and_english_both_make_sound() {
    for (language, text) in [
        (Language::Zh, "你好，今天是星期五。"),
        (Language::En, "Hello, how are you?"),
        (Language::En, "Your messages and reminders: GitHub, Żabka."),
    ] {
        let speech = Mouth::new(&models(), language)
            .unwrap()
            .say(text, language, Manner::default())
            .unwrap();
        assert!(speech.sound.len() > 2400, "{text}");
        assert!(speech.sound.iter().all(|v| v.is_finite()));
        assert!(speech.sound.iter().any(|v| v.abs() > 0.01), "{text}");
    }
}

#[test]
fn a_reply_in_another_language_than_the_chosen_one_is_spoken_in_it() {
    let mouth = Mouth::new(&models(), Language::En).unwrap();
    for (language, text) in [
        (Language::Zh, "你好，今天是星期五。"),
        (Language::Fr, "Bonjour, voici les lettres."),
    ] {
        let speech = mouth.say(text, language, Manner::default()).unwrap();
        assert!(speech.sound.iter().any(|v| v.abs() > 0.01), "{text}");
    }
}

#[test]
fn a_voice_that_does_not_exist_is_refused() {
    let mouth = Mouth::new(&models(), Language::En).unwrap();
    let manner = Manner {
        voice: VOICES,
        ..Manner::default()
    };
    assert!(mouth.say("Hello.", Language::En, manner).is_err());
}

#[test]
fn a_voice_with_a_file_missing_or_empty_is_refused() {
    let scratch = std::env::temp_dir().join(format!("hanzo-voice-{}", std::process::id()));
    let refused = |dir: &Path| {
        Mouth::new(dir, Language::En).is_err() && Mouth::new(dir, Language::Zh).is_err()
    };
    fs::create_dir_all(&scratch).unwrap();
    assert!(refused(&scratch), "an empty folder is taken for a voice");
    let files: [(&str, &[&str]); 2] = [
        (
            "supertonic3",
            &[
                "unicode_indexer.bin",
                "voice.bin",
                "duration_predictor.int8.onnx",
            ],
        ),
        (
            "kokoro",
            &["tokens.txt", "lexicon-zh.txt", "voices.bin", "model.onnx"],
        ),
    ];
    for (folder, names) in files {
        fs::create_dir_all(scratch.join(folder)).unwrap();
        for name in names {
            fs::write(scratch.join(folder).join(name), []).unwrap();
        }
    }
    assert!(refused(&scratch), "empty files are taken for a voice");
    fs::remove_dir_all(&scratch).unwrap();
}

#[test]
fn each_recognizer_writes_the_same_words_every_time() {
    let first = spoken("Open the calendar.");
    let other = spoken("What is the weather like today?");
    for language in [Language::En, Language::Ko] {
        let ear = Ear::new(&models(), language).unwrap();
        let hear = |sound: &[f32]| ear.hear(sound, &[]).unwrap();
        let alone = hear(&first);
        assert!(!alone.is_empty(), "{language:?}");
        assert!(!alone.contains("<|"), "markup in {alone}");
        hear(&other);
        assert_eq!(hear(&first), alone, "{language:?}");
    }
}
