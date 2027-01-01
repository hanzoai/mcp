use std::time::Instant;

use super::*;

fn benchmark_repairer() -> TranscriptRepairer {
    let mut r = TranscriptRepairer::new();
    r.set_bias_terms([
        "Zach King",
        "Antje Worring",
        "Hanzo Studio",
        "LuxWallet",
        "Ghostty",
        "Kowalski",
        "WezTerm",
        "Cursor",
        "Alacritty",
    ]);
    r
}

#[test]
fn phonetic_and_damerau_primitives_behave_accurately() {
    assert_eq!(
        double_metaphone_simplified("hanzo").0,
        double_metaphone_simplified("hanso").0
    );
    assert_eq!(
        double_metaphone_simplified("lux").0,
        double_metaphone_simplified("luxe").0
    );
    assert_eq!(
        double_metaphone_simplified("cohere").0,
        double_metaphone_simplified("cohear").0
    );
    assert_eq!(
        double_metaphone_simplified("mail").0,
        double_metaphone_simplified("male").0
    );
    assert_eq!(
        double_metaphone_simplified("femail").0,
        double_metaphone_simplified("female").0
    );
    assert_eq!(
        double_metaphone_simplified("ghostty").0,
        double_metaphone_simplified("ghosttea").0
    );
    assert_eq!(
        double_metaphone_simplified("worring").0,
        double_metaphone_simplified("warning").0
    );

    assert_eq!(damerau_levenshtein_bounded("kind", "king", 1), Some(1));
    assert_eq!(damerau_levenshtein_bounded("teh", "the", 1), Some(1));
    assert_eq!(damerau_levenshtein_bounded("ghosty", "ghostty", 1), Some(1));
    assert_eq!(damerau_levenshtein_bounded("apple", "orange", 2), None);
}

#[test]
fn adversarial_80_case_asr_repair_benchmark() {
    let repairer = benchmark_repairer();

    // 40 realistic noisy ASR mishearings covering voice/app homophones,
    // Hanzo/Zen/Autopilot/Speech domain vocabulary, desktop context homophones,
    // and dynamic user app/contact bias lexicon entries.
    let noisy_cases: [(&str, &str); 40] = [
        // Voice/gender homophones (10)
        ("change your voice to mail", "change your voice to male"),
        ("Change your voice to mail, please.", "Change your voice to male, please."),
        ("switch to fe-mail", "switch to female"),
        ("Switch to a mail voice.", "Switch to a male voice."),
        ("set the speaker to femail", "set the speaker to female"),
        ("use a mail narrator", "use a male narrator"),
        ("change the TTS voice to mail", "change the TTS voice to male"),
        ("Fe-mail voice please.", "Female voice please."),
        ("try a fee mail speaker", "try a female speaker"),
        ("make your persona tone mail", "make your persona tone male"),
        // Domain vocabulary: Hanzo / Zen / Autopilot / Speech (16)
        ("ask han so to summarize", "ask Hanzo to summarize"),
        ("hey hands oh, open settings", "hey Hanzo, open settings"),
        ("install hanso cli", "install Hanzo cli"),
        ("run han zo on this repo", "run Hanzo on this repo"),
        ("switch model to zen seven", "switch model to Zen 7"),
        ("benchmark then 7 mini", "benchmark Zen 7 mini"),
        ("use then seven for coding", "use Zen 7 for coding"),
        ("compare zen six and zen eight", "compare Zen 6 and Zen 8"),
        ("speak with lux tts", "speak with LuxTTS"),
        ("enable luxe tts voice", "enable LuxTTS voice"),
        ("switch to looks tts", "switch to LuxTTS"),
        ("transcribe with cohere transcribe", "transcribe with Cohere Transcribe"),
        ("use co-hear transcribe locally", "use Cohere Transcribe locally"),
        ("try co hear transcribe", "try Cohere Transcribe"),
        ("enable sky dive mode", "enable Skydive mode"),
        ("turn on auto pilot now", "turn on Autopilot now"),
        // Additional speech/stack terms + desktop context homophones (6)
        ("load pair a keet model", "load Parakeet model"),
        ("switch tts to cocoa row", "switch tts to Kokoro"),
        ("check si lero vad", "check Silero vad"),
        ("stroll down the page", "scroll down the page"),
        ("open a new tap in Chrome", "open a new tab in Chrome"),
        ("copy and paced that paragraph", "copy and paste that paragraph"),
        // Dynamic user app/contact bias lexicon (8)
        ("email zach kind about tomorrow", "email Zach King about tomorrow"),
        ("call zack king right now", "call Zach King right now"),
        ("message antje warning on Slack", "message Antje Worring on Slack"),
        ("open ghost tea terminal", "open Ghostty terminal"),
        ("launch ghosty please", "launch Ghostty please"),
        ("open lux wallet now", "open LuxWallet now"),
        ("ask kowalsky for the report", "ask Kowalski for the report"),
        ("switch to wez term", "switch to WezTerm"),
    ];

    // 40 clean ordinary English negative controls (MUST remain 100% untouched).
    let clean_controls: [&str; 40] = [
        "check my mail",
        "open hanzo mail",
        "send an email",
        "check my voice mail",
        "read my mail aloud",
        "open the mail app",
        "send a voice message by email",
        "put the letter in the mail",
        "she sent an e-mail yesterday",
        "my hands are cold",
        "hands on experience is valuable",
        "put your hands up",
        "on the other hand so we can leave early",
        "press 6 then 7 on the keypad",
        "count to five then seven",
        "first six, then seven, then eight",
        "walk through the zen garden",
        "we went skydiving over Hawaii",
        "they enjoy sky diving on weekends",
        "the plane flew on autopilot smoothly",
        "take a stroll down memory lane",
        "stroll down the boulevard at sunset",
        "turn off the water tap please",
        "tap the button on the left",
        "it was a fast paced movie",
        "he paced around the quiet room",
        "my lower back pain is better today",
        "what kind of coffee do you like",
        "be kind to everyone you meet",
        "the king sat on the golden throne",
        "the cat clawed the leather couch",
        "please do not whisper in class",
        "a friendly ghost story for Halloween",
        "drink hot green tea in winter",
        "check the weather forecast for tomorrow",
        "schedule a meeting at three o'clock",
        "open the files in the downloads folder",
        "close the window and turn off the lights",
        "did you buy milk and bread at the store",
        "the quick brown fox jumps over the lazy dog",
    ];

    let mut noisy_pass = 0usize;
    let mut noisy_failures = Vec::new();
    for (input, expected) in noisy_cases {
        let res = repairer.repair(input);
        if res.text == expected {
            noisy_pass += 1;
        } else {
            noisy_failures.push(format!(
                "  noisy: \"{input}\" -> \"{}\" (expected \"{expected}\")",
                res.text
            ));
        }
    }

    let mut false_positives = 0usize;
    let mut fp_details = Vec::new();
    for clean in clean_controls {
        let res = repairer.repair(clean);
        if res.text != clean || res.changed {
            false_positives += 1;
            fp_details.push(format!(
                "  clean: \"{clean}\" -> \"{}\" (edits={:?})",
                res.text, res.edits
            ));
        }
    }

    // Measure exact microseconds per utterance across all 80 cases.
    let all_inputs: Vec<&str> = noisy_cases
        .iter()
        .map(|(i, _)| *i)
        .chain(clean_controls.iter().copied())
        .collect();
    for &s in &all_inputs {
        let _ = std::hint::black_box(repairer.repair(s));
    }
    let rounds = 50usize;
    let t0 = Instant::now();
    for _ in 0..rounds {
        for &s in &all_inputs {
            let _ = std::hint::black_box(repairer.repair(s));
        }
    }
    let total_us = t0.elapsed().as_secs_f64() * 1e6;
    let us_per_utterance = total_us / ((rounds * all_inputs.len()) as f64);

    let noisy_acc = (noisy_pass as f64 / noisy_cases.len() as f64) * 100.0;
    let fp_rate = (false_positives as f64 / clean_controls.len() as f64) * 100.0;

    eprintln!("\n=== 80-Case Adversarial Context-Aware Phonetic ASR Repair Benchmark ===");
    eprintln!("  Noisy ASR mishearings repaired : {noisy_pass}/40 ({noisy_acc:.1}%)");
    eprintln!("  Clean English false positives  : {false_positives}/40 ({fp_rate:.1}%)");
    eprintln!("  Mean latency per utterance     : {us_per_utterance:.2} us/utterance ({} evals)", rounds * all_inputs.len());
    eprintln!("=======================================================================\n");

    assert!(
        noisy_failures.is_empty(),
        "noisy ASR repair failures:\n{}",
        noisy_failures.join("\n")
    );
    assert!(
        fp_details.is_empty(),
        "clean English false-positive corruptions:\n{}",
        fp_details.join("\n")
    );
    assert_eq!(noisy_pass, 40);
    assert_eq!(false_positives, 0);
    assert!(
        us_per_utterance < 50.0,
        "ASR repair latency exceeded 50 us/utterance: {us_per_utterance:.2} us"
    );
}

#[test]
fn desktop_homophones_and_dynamic_bias_updates() {
    let mut r = TranscriptRepairer::new();
    assert_eq!(r.repair_text("split the terminal pain"), "split the terminal pane");
    assert_eq!(r.repair_text("ask clawed to write a test"), "ask Claude to write a test");
    assert_eq!(r.repair_text("open hanzo mail"), "open hanzo mail");

    // Without "Zach King" in bias lexicon, "zach kind" is untouched.
    assert_eq!(r.repair_text("call zach kind"), "call zach kind");
    r.add_bias_term("Zach King");
    assert_eq!(r.repair_text("call zach kind"), "call Zach King");

    // App verb allows phonetic single-word repair even on common dictionary twin.
    r.add_bias_term("Alacritty");
    assert_eq!(r.repair_text("open alacrity"), "open Alacritty");
    assert_eq!(
        r.repair_text("she moved with alacrity"),
        "she moved with alacrity"
    );
}
