//! Semantic token normalization and backchannel / stop / redirect / command lexicons
//! for [`super::BargeInController`].

pub(super) fn clean_word(raw: &str) -> String {
    let trimmed = raw.trim_matches(|c: char| !c.is_alphanumeric() && c != '\'' && c != '-');
    let mut out = String::with_capacity(trimmed.len());
    for c in trimmed.chars() {
        if c.is_alphanumeric() || c == '\'' || c == '-' {
            for lc in c.to_lowercase() {
                out.push(lc);
            }
        }
    }
    out.trim_matches('-').to_string()
}

pub(super) fn has_stop_command(tokens: &[String]) -> bool {
    const SINGLE_STOPS: &[&str] = &[
        "stop", "wait", "pause", "cancel", "abort", "quiet", "hush", "shh", "shhh", "freeze",
        "nevermind", "enough", "skip",
    ];
    for (idx, tok) in tokens.iter().enumerate() {
        if tok == "enough" && idx > 0 && tokens[idx - 1] == "fair" {
            continue;
        }
        if SINGLE_STOPS.contains(&tok.as_str()) {
            return true;
        }
    }
    for win in tokens.windows(2) {
        let pair = (win[0].as_str(), win[1].as_str());
        if matches!(
            pair,
            ("hold", "on" | "up" | "it")
                | ("hang", "on")
                | ("never", "mind")
                | ("shut", "up")
                | ("one", "sec" | "second" | "moment")
                | ("just", "a")
                | ("cut", "it")
                | ("forget", "it")
                | ("scratch", "that")
                | ("that's", "enough")
                | ("excuse", "me")
        ) {
            return true;
        }
    }
    false
}

pub(super) fn is_pure_backchannel_utterance(tokens: &[String]) -> bool {
    if tokens.is_empty() || tokens.len() > 4 {
        return false;
    }
    let refs: [&str; 4] = [
        tokens.first().map_or("", String::as_str),
        tokens.get(1).map_or("", String::as_str),
        tokens.get(2).map_or("", String::as_str),
        tokens.get(3).map_or("", String::as_str),
    ];
    match tokens.len() {
        2 => {
            if matches!(
                (refs[0], refs[1]),
                ("uh", "huh")
                    | ("mm", "hmm" | "hm")
                    | ("got", "it")
                    | ("i", "see")
                    | ("makes", "sense")
                    | ("sounds", "good" | "great")
                    | ("all", "right")
                    | ("fair", "enough")
                    | ("for", "sure")
                    | ("of", "course")
                    | ("sure", "thing")
                    | ("good", "point")
                    | ("no", "worries" | "problem")
                    | ("thank", "you")
                    | ("oh", "really")
                    | ("you", "bet")
                    | ("copy", "that")
            ) {
                return true;
            }
        }
        3 => {
            if matches!(
                (refs[0], refs[1], refs[2]),
                ("that", "makes", "sense")
                    | ("oh", "i", "see")
                    | ("oh", "got", "it")
                    | ("oh", "makes", "sense")
                    | ("oh", "no", "worries")
                    | ("yeah", "got", "it")
                    | ("yeah", "makes", "sense")
                    | ("yeah", "sounds", "good")
                    | ("yeah", "for", "sure")
                    | ("yeah", "of", "course")
                    | ("yeah", "all", "right")
                    | ("yeah", "uh", "huh")
                    | ("yeah", "mm", "hmm")
                    | ("okay", "got", "it")
                    | ("okay", "sounds", "good")
                    | ("okay", "makes", "sense")
                    | ("ok", "got", "it")
                    | ("yep", "got", "it")
                    | ("right", "got", "it")
                    | ("right", "makes", "sense")
                    | ("mm", "got", "it")
                    | ("uh", "huh", "okay" | "ok" | "yeah" | "right" | "sure")
                    | ("mm", "hmm", "okay" | "ok" | "yeah" | "right" | "sure")
            ) {
                return true;
            }
        }
        4 => {
            if matches!(
                (refs[0], refs[1], refs[2], refs[3]),
                ("yeah", "that", "makes", "sense")
                    | ("okay", "that", "makes", "sense")
                    | ("oh", "that", "makes", "sense")
                    | ("right", "that", "makes", "sense")
            ) {
                return true;
            }
        }
        _ => {}
    }
    tokens.len() <= 3 && tokens.iter().all(|t| is_single_backchannel_word(t))
}

#[inline]
fn is_single_backchannel_word(w: &str) -> bool {
    matches!(
        w,
        "yeah"
            | "yep"
            | "yup"
            | "yes"
            | "ya"
            | "uh-huh"
            | "uhhuh"
            | "mm-hmm"
            | "mmhmm"
            | "mhm"
            | "mhmm"
            | "aha"
            | "okay"
            | "ok"
            | "k"
            | "right"
            | "sure"
            | "cool"
            | "nice"
            | "great"
            | "good"
            | "fine"
            | "true"
            | "totally"
            | "exactly"
            | "definitely"
            | "absolutely"
            | "interesting"
            | "wow"
            | "oh"
            | "ah"
            | "hmm"
            | "hm"
            | "mm"
            | "mmm"
            | "alright"
            | "gotcha"
            | "thanks"
            | "cheers"
            | "awesome"
            | "perfect"
            | "neat"
            | "sweet"
            | "word"
            | "haha"
            | "hehe"
            | "heh"
            | "ha"
            | "phew"
            | "roger"
            | "understood"
            | "noted"
    )
}

pub(super) fn has_redirect_intent(tokens: &[String]) -> bool {
    const REDIRECT_WORDS: &[&str] = &[
        "no", "nope", "nah", "actually", "instead", "wrong", "sorry", "pardon", "but", "however",
        "except", "rather", "correction", "different", "don't", "dont", "never", "not", "meant",
        "change", "switch", "undo", "redo",
    ];
    if tokens.iter().any(|t| REDIRECT_WORDS.contains(&t.as_str())) {
        return true;
    }
    for win in tokens.windows(2) {
        let pair = (win[0].as_str(), win[1].as_str());
        if matches!(
            pair,
            ("other", "one")
                | ("do", "not")
                | ("i", "meant" | "want" | "need" | "prefer" | "think")
                | ("before", "you")
                | ("let", "me")
                | ("can", "we" | "you")
                | ("could", "you" | "we")
                | ("what", "about")
                | ("how", "about")
        ) {
            return true;
        }
    }
    false
}

pub(super) fn is_command_intent(tokens: &[String]) -> bool {
    const SINGLE_COMMANDS: &[&str] = &[
        "open", "close", "click", "scroll", "search", "find", "check", "show", "tell", "read",
        "write", "type", "send", "email", "call", "delete", "remove", "repeat", "replay", "louder",
        "quieter", "faster", "slower", "explain", "summarize", "translate", "run", "start",
        "launch", "quit", "exit", "save", "copy", "paste", "mute", "unmute", "next", "back",
        "previous", "reload", "refresh", "restart", "help", "set", "use", "try", "make", "create",
        "move", "focus", "zoom", "lock", "unlock", "approve", "deny", "why", "where", "which",
        "what", "when", "who",
    ];
    if tokens.iter().any(|t| SINGLE_COMMANDS.contains(&t.as_str())) {
        return true;
    }
    let substantive = tokens.iter().filter(|t| !is_pure_filler(t)).count();
    substantive >= 2
}

#[inline]
fn is_pure_filler(w: &str) -> bool {
    matches!(w, "um" | "uh" | "uhm" | "uhh" | "er" | "err" | "erm" | "euh" | "eh")
}
