//! Pure-Rust context-aware phonetic & vocabulary ASR transcript repair pass.
//!
//! Fixes real user-reported speech-recognition mishearings (voice/app homophones,
//! Hanzo/Zen/Autopilot/Speech domain vocabulary, and dynamically injected user
//! app/contact names) without corrupting clean everyday English.
//!
//! Zero heavy dependencies:
//! - Simplified Double-Metaphone phonetic skeleton (`double_metaphone_simplified`)
//! - Stack-allocated bounded Damerau-Levenshtein distance (`damerau_levenshtein_bounded`)
//! - Context-scoped homophone rules with explicit positive triggers & negative guards
//! - Pre-indexed dynamic bias lexicon (`set_bias_terms`) running in `< 50 µs/utterance`.

mod phonetic;
#[cfg(test)]
mod tests;

pub use phonetic::{damerau_levenshtein_bounded, double_metaphone_simplified};
use phonetic::{is_common_english, phones_match, same_initial_sound};

use serde::{Deserialize, Serialize};

/// Category of repair applied to a transcript span.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepairKind {
    /// Context-scoped homophone (e.g. `"change your voice to mail"` -> `"male"`).
    ContextHomophone,
    /// Built-in Hanzo / Zen / Autopilot / Speech domain vocabulary.
    DomainVocabulary,
    /// Dynamically injected user app or contact name via `set_bias_terms`.
    BiasLexicon,
}

/// One applied repair edit recorded for diagnostics and telemetry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepairEdit {
    pub original: String,
    pub replacement: String,
    pub kind: RepairKind,
    pub start_byte: usize,
    pub end_byte: usize,
}

/// Result of running [`TranscriptRepairer::repair`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepairResult {
    pub text: String,
    pub edits: Vec<RepairEdit>,
    pub changed: bool,
}

/// Feature switches for [`TranscriptRepairer`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptRepairerConfig {
    pub enable_context_homophones: bool,
    pub enable_domain_vocabulary: bool,
    pub enable_bias_lexicon: bool,
}

impl Default for TranscriptRepairerConfig {
    fn default() -> Self {
        Self {
            enable_context_homophones: true,
            enable_domain_vocabulary: true,
            enable_bias_lexicon: true,
        }
    }
}

#[derive(Clone, Debug)]
struct BiasEntry {
    canonical: String,
    words: Vec<String>,
    word_phones: Vec<(String, Option<String>)>,
    collapsed: String,
    collapsed_phone: (String, Option<String>),
}

/// Pure-Rust context-aware phonetic & vocabulary ASR repairer.
#[derive(Clone, Debug)]
pub struct TranscriptRepairer {
    config: TranscriptRepairerConfig,
    raw_bias_terms: Vec<String>,
    bias_entries: Vec<BiasEntry>,
}

impl Default for TranscriptRepairer {
    fn default() -> Self {
        Self::new()
    }
}

impl TranscriptRepairer {
    pub fn new() -> Self {
        Self::with_config(TranscriptRepairerConfig::default())
    }

    pub fn with_config(config: TranscriptRepairerConfig) -> Self {
        Self {
            config,
            raw_bias_terms: Vec::new(),
            bias_entries: Vec::new(),
        }
    }

    #[inline]
    pub fn config(&self) -> TranscriptRepairerConfig {
        self.config
    }

    /// Replaces the active dynamic user app/contact bias lexicon and pre-indexes
    /// phonetic keys for sub-50 µs utterance repair.
    pub fn set_bias_terms<I, S>(&mut self, terms: I)
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.raw_bias_terms.clear();
        self.bias_entries.clear();
        for term in terms {
            self.push_bias_term(term.into());
        }
        self.sort_bias_entries();
    }

    /// Appends one user app or contact name to the active dynamic bias lexicon.
    pub fn add_bias_term(&mut self, term: impl Into<String>) {
        self.push_bias_term(term.into());
        self.sort_bias_entries();
    }

    #[inline]
    pub fn bias_terms(&self) -> &[String] {
        &self.raw_bias_terms
    }

    fn push_bias_term(&mut self, raw: String) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return;
        }
        if self
            .raw_bias_terms
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(trimmed))
        {
            return;
        }
        let words: Vec<String> = trimmed
            .split_whitespace()
            .map(clean_alpha_lower)
            .filter(|w| !w.is_empty())
            .collect();
        if words.is_empty() || words.len() > 3 {
            return;
        }
        let collapsed: String = words.concat();
        if collapsed.len() < 4 {
            return;
        }
        let word_phones = words
            .iter()
            .map(|w| double_metaphone_simplified(w))
            .collect();
        let collapsed_phone = double_metaphone_simplified(&collapsed);
        self.raw_bias_terms.push(trimmed.to_string());
        self.bias_entries.push(BiasEntry {
            canonical: trimmed.to_string(),
            words,
            word_phones,
            collapsed,
            collapsed_phone,
        });
    }

    fn sort_bias_entries(&mut self) {
        self.bias_entries.sort_by(|a, b| {
            b.words
                .len()
                .cmp(&a.words.len())
                .then_with(|| b.collapsed.len().cmp(&a.collapsed.len()))
        });
    }

    /// Convenience helper returning only the repaired text string.
    pub fn repair_text(&self, text: &str) -> String {
        self.repair(text).text
    }

    /// Runs the full context-aware phonetic & vocabulary repair pass while
    /// preserving original whitespace and surrounding punctuation byte-for-byte.
    pub fn repair(&self, text: &str) -> RepairResult {
        if text.trim().is_empty() {
            return RepairResult {
                text: text.to_string(),
                edits: Vec::new(),
                changed: false,
            };
        }

        let tokens = tokenize_spans(text);
        if tokens.is_empty() {
            return RepairResult {
                text: text.to_string(),
                edits: Vec::new(),
                changed: false,
            };
        }

        let mut edits = Vec::new();
        let mut i = 0usize;

        while i < tokens.len() {
            // 1. Domain multi-word & single-word vocabulary pass (longest match first).
            if self.config.enable_domain_vocabulary {
                if let Some((consumed, replacement)) = match_domain_vocab(&tokens, i) {
                    let start = tokens[i].core_start;
                    let end = tokens[i + consumed - 1].core_end;
                    if &text[start..end] != replacement {
                        edits.push(RepairEdit {
                            original: text[start..end].to_string(),
                            replacement: replacement.to_string(),
                            kind: RepairKind::DomainVocabulary,
                            start_byte: start,
                            end_byte: end,
                        });
                    }
                    i += consumed;
                    continue;
                }
            }

            // 2. Context-scoped voice/app homophone pass.
            if self.config.enable_context_homophones {
                if let Some((consumed, replacement)) = match_context_homophone(&tokens, i) {
                    let start = tokens[i].core_start;
                    let end = tokens[i + consumed - 1].core_end;
                    let cased = match_leading_case(&tokens[i].core, replacement);
                    if text[start..end] != cased {
                        edits.push(RepairEdit {
                            original: text[start..end].to_string(),
                            replacement: cased,
                            kind: RepairKind::ContextHomophone,
                            start_byte: start,
                            end_byte: end,
                        });
                    }
                    i += consumed;
                    continue;
                }
            }

            // 3. Dynamic user app/contact bias lexicon pass (phonetic + Damerau-Levenshtein).
            if self.config.enable_bias_lexicon && !self.bias_entries.is_empty() {
                if let Some((consumed, canonical)) = self.match_bias_lexicon(&tokens, i) {
                    let start = tokens[i].core_start;
                    let end = tokens[i + consumed - 1].core_end;
                    if &text[start..end] != canonical {
                        edits.push(RepairEdit {
                            original: text[start..end].to_string(),
                            replacement: canonical.to_string(),
                            kind: RepairKind::BiasLexicon,
                            start_byte: start,
                            end_byte: end,
                        });
                    }
                    i += consumed;
                    continue;
                }
            }

            i += 1;
        }

        if edits.is_empty() {
            return RepairResult {
                text: text.to_string(),
                edits,
                changed: false,
            };
        }

        let mut out = String::with_capacity(text.len() + 16);
        let mut cursor = 0usize;
        for edit in &edits {
            out.push_str(&text[cursor..edit.start_byte]);
            out.push_str(&edit.replacement);
            cursor = edit.end_byte;
        }
        out.push_str(&text[cursor..]);

        RepairResult {
            text: out,
            edits,
            changed: true,
        }
    }

    fn match_bias_lexicon<'a>(
        &'a self,
        tokens: &[SpanToken<'_>],
        i: usize,
    ) -> Option<(usize, &'a str)> {
        let mut best: Option<(usize, &'a str, usize)> = None;

        for entry in &self.bias_entries {
            let k = entry.words.len();
            if k >= 2 {
                // Multi-word bias term (e.g. "Zach King", "Antje Worring", "Hanzo Studio").
                if i + k <= tokens.len() {
                    if let Some(score) = match_multiword_bias(entry, &tokens[i..i + k]) {
                        if best.is_none_or(|(_, _, b_score)| score < b_score) {
                            best = Some((k, entry.canonical.as_str(), score));
                        }
                    }
                }
            } else {
                // Single-word bias term: check split bigram collapse first ("ghost tea" -> "Ghostty").
                if i + 2 <= tokens.len() && !tokens[i].has_trailing_break {
                    if let Some(score) = match_split_bigram_bias(entry, tokens, i) {
                        if best.is_none_or(|(_, _, b_score)| score < b_score) {
                            best = Some((2, entry.canonical.as_str(), score));
                        }
                    }
                }
                // Single-token phonetic/edit match ("ghosty" -> "Ghostty", "kowalsky" -> "Kowalski").
                if let Some(score) = match_single_word_bias(entry, tokens, i) {
                    if best.is_none_or(|(_, _, b_score)| score < b_score) {
                        best = Some((1, entry.canonical.as_str(), score));
                    }
                }
            }
        }

        best.map(|(consumed, canonical, _)| (consumed, canonical))
    }
}

struct SpanToken<'a> {
    core: &'a str,
    lower: String,
    alpha: String,
    core_start: usize,
    core_end: usize,
    has_trailing_break: bool,
}

fn tokenize_spans(text: &str) -> Vec<SpanToken<'_>> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let mut idx = 0usize;
    while idx < bytes.len() {
        while idx < bytes.len() && bytes[idx].is_ascii_whitespace() {
            idx += 1;
        }
        if idx >= bytes.len() {
            break;
        }
        let start = idx;
        while idx < bytes.len() && !bytes[idx].is_ascii_whitespace() {
            idx += 1;
        }
        let raw = &text[start..idx];
        let lead = raw
            .bytes()
            .take_while(|b| !b.is_ascii_alphanumeric() && b.is_ascii())
            .count();
        let trimmed_lead = &raw[lead..];
        let trail = trimmed_lead
            .bytes()
            .rev()
            .take_while(|b| !b.is_ascii_alphanumeric() && b.is_ascii())
            .count();
        let core_len = trimmed_lead.len().saturating_sub(trail);
        if core_len == 0 {
            continue;
        }
        let core_start = start + lead;
        let core_end = core_start + core_len;
        let core = &text[core_start..core_end];
        let trail_str = &trimmed_lead[core_len..];
        let has_trailing_break = trail_str.contains(['.', ',', ';', ':', '!', '?']);
        let lower = core.to_ascii_lowercase();
        let alpha = clean_alpha_lower(core);
        out.push(SpanToken {
            core,
            lower,
            alpha,
            core_start,
            core_end,
            has_trailing_break,
        });
    }
    out
}

fn clean_alpha_lower(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn match_leading_case(original: &str, replacement: &str) -> String {
    let starts_upper = original.chars().next().is_some_and(char::is_uppercase);
    let all_upper = original.len() > 1 && original.chars().all(|c| !c.is_alphabetic() || c.is_uppercase());
    if all_upper {
        replacement.to_ascii_uppercase()
    } else if starts_upper {
        let mut chars = replacement.chars();
        match chars.next() {
            Some(c) => c.to_uppercase().chain(chars).collect(),
            None => String::new(),
        }
    } else {
        replacement.to_string()
    }
}

fn match_domain_vocab(tokens: &[SpanToken<'_>], i: usize) -> Option<(usize, &'static str)> {
    let rem = tokens.len() - i;

    // 4-token spelled-out acronyms.
    if rem >= 4
        && !tokens[i].has_trailing_break
        && !tokens[i + 1].has_trailing_break
        && !tokens[i + 2].has_trailing_break
    {
        let w4 = [
            tokens[i].lower.as_str(),
            tokens[i + 1].lower.as_str(),
            tokens[i + 2].lower.as_str(),
            tokens[i + 3].lower.as_str(),
        ];
        if matches!(w4, ["lux" | "luxe", "t", "t", "s"]) {
            return Some((4, "LuxTTS"));
        }
        if matches!(w4, ["hanzo" | "hanso", "m", "c", "p"]) {
            return Some((4, "Hanzo MCP"));
        }
    }

    // 3-token domain phrases.
    if rem >= 3 && !tokens[i].has_trailing_break && !tokens[i + 1].has_trailing_break {
        let w3 = [
            tokens[i].lower.as_str(),
            tokens[i + 1].lower.as_str(),
            tokens[i + 2].lower.as_str(),
        ];
        match w3 {
            ["han", "so" | "zo", "mcp"] => return Some((3, "Hanzo MCP")),
            ["co", "hear" | "here", "transcribe"] => return Some((3, "Cohere Transcribe")),
            ["pair", "a", "keet"] => return Some((3, "Parakeet")),
            _ => {}
        }
    }

    // 2-token domain phrases.
    if rem >= 2 && !tokens[i].has_trailing_break {
        let a = tokens[i].lower.as_str();
        let b = tokens[i + 1].lower.as_str();
        match (a, b) {
            ("han", "so" | "zo") | ("hands", "oh") => return Some((2, "Hanzo")),
            ("hanso", "mcp") => return Some((2, "Hanzo MCP")),
            ("zen", "seven" | "7") => return Some((2, "Zen 7")),
            ("zen", "six" | "6") => return Some((2, "Zen 6")),
            ("zen", "eight" | "8") => return Some((2, "Zen 8")),
            ("then", "7" | "seven") => {
                if !is_counting_sequence_context(tokens, i) {
                    return Some((2, "Zen 7"));
                }
            }
            ("lux" | "luxe" | "looks" | "luck", "tts") => return Some((2, "LuxTTS")),
            ("cohere" | "co-hear" | "co-here" | "kohere", "transcribe") => {
                return Some((2, "Cohere Transcribe"));
            }
            ("sky", "dive") => return Some((2, "Skydive")),
            ("auto", "pilot") => return Some((2, "Autopilot")),
            ("para", "keet") => return Some((2, "Parakeet")),
            ("co", "coro") | ("cocoa", "row") | ("ko", "koro") => return Some((2, "Kokoro")),
            ("si", "lero") => return Some((2, "Silero")),
            ("silero", "bad") if has_voice_context(tokens) => return Some((2, "Silero VAD")),
            _ => {}
        }
    }

    // 1-token unambiguous domain mishearings (note: plain "hanzo" is NOT altered so
    // clean utterances like "open hanzo mail" remain byte-for-byte untouched).
    match tokens[i].lower.as_str() {
        "hanso" | "hanzoe" | "hanzow" | "han-zo" => Some((1, "Hanzo")),
        "luxtts" => Some((1, "LuxTTS")),
        "sky-dive" => Some((1, "Skydive")),
        "auto-pilot" => Some((1, "Autopilot")),
        "sillero" => Some((1, "Silero")),
        _ => None,
    }
}

fn is_counting_sequence_context(tokens: &[SpanToken<'_>], i: usize) -> bool {
    const COUNT_WORDS: &[&str] = &[
        "first", "one", "two", "three", "four", "five", "six", "1", "2", "3", "4", "5", "6",
        "count", "press", "hit", "type", "dial", "step", "until", "before", "after",
    ];
    let start = i.saturating_sub(3);
    tokens[start..i]
        .iter()
        .any(|t| COUNT_WORDS.contains(&t.lower.as_str()))
}

fn has_voice_context(tokens: &[SpanToken<'_>]) -> bool {
    const CUES: &[&str] = &[
        "voice", "voices", "speaker", "tts", "narrator", "persona", "accent", "pitch", "tone",
        "avatar", "mic", "microphone", "vad", "audio", "speech", "kokoro", "luxtts", "silero",
    ];
    tokens.iter().any(|t| CUES.contains(&t.lower.as_str()))
}

fn match_context_homophone(tokens: &[SpanToken<'_>], i: usize) -> Option<(usize, &'static str)> {
    let w = tokens[i].lower.as_str();
    let prev = i.checked_sub(1).map(|p| tokens[p].lower.as_str());
    let next = tokens.get(i + 1).map(|t| t.lower.as_str());

    // 1. "fe-mail" / "femail" / "fee mail" -> "female" (never collides with "email"/"e-mail").
    if matches!(w, "fe-mail" | "femail") {
        return Some((1, "female"));
    }
    if w == "fee" && next == Some("mail") && !tokens[i].has_trailing_break {
        return Some((2, "female"));
    }

    // 2. Context-scoped "mail" -> "male" ONLY in voice/speaker/TTS gender selection.
    if w == "mail" {
        if is_voice_gender_mail_context(tokens, i, prev, next) {
            return Some((1, "male"));
        }
        return None;
    }

    // 3. "stroll down/up the page" -> "scroll" ONLY with UI/screen noun present.
    if w == "stroll" && matches!(next, Some("up" | "down" | "left" | "right")) {
        const UI_NOUNS: &[&str] = &[
            "page", "window", "screen", "feed", "list", "document", "doc", "code", "terminal",
            "browser", "chat", "timeline", "bottom", "top", "website", "article", "file",
            "sidebar", "emails", "messages",
        ];
        if tokens.iter().any(|t| UI_NOUNS.contains(&t.lower.as_str())) {
            return Some((1, "scroll"));
        }
    }

    // 4. "open a new tap in Chrome" / "close this tap" -> "tab" ONLY in browser context.
    if w == "tap" {
        const TAB_PREV: &[&str] = &[
            "new", "this", "current", "next", "previous", "prev", "last", "first", "other",
            "closed", "browser",
        ];
        const BROWSER_CUES: &[&str] = &[
            "browser", "chrome", "safari", "firefox", "arc", "edge", "brave", "close", "open",
            "switch", "reopen", "pin", "duplicate",
        ];
        const PHYSICAL_TAP: &[&str] = &["water", "beer", "faucet", "sink", "dance", "dancing"];
        if prev.is_some_and(|p| TAB_PREV.contains(&p))
            && !matches!(next, Some("the" | "on" | "button" | "here" | "twice" | "again"))
            && tokens.iter().any(|t| BROWSER_CUES.contains(&t.lower.as_str()))
            && !tokens.iter().any(|t| PHYSICAL_TAP.contains(&t.lower.as_str()))
        {
            return Some((1, "tab"));
        }
    }

    // 5. "copy and paced" -> "paste".
    if w == "paced"
        && prev == Some("and")
        && i >= 2
        && tokens[i - 2].lower == "copy"
    {
        return Some((1, "paste"));
    }

    // 6. "split the terminal pain" -> "pane".
    if w == "pain" {
        const PANE_CUES: &[&str] = &[
            "split", "tmux", "terminal", "editor", "pane", "panes", "ghostty", "wezterm", "iterm",
            "vscode", "zed", "vertical", "horizontal",
        ];
        const BODY_PREV: &[&str] = &[
            "back", "chest", "neck", "joint", "knee", "stomach", "chronic", "severe", "sharp",
            "real", "in", "feel", "my",
        ];
        if !prev.is_some_and(|p| BODY_PREV.contains(&p))
            && tokens.iter().any(|t| PANE_CUES.contains(&t.lower.as_str()))
        {
            return Some((1, "pane"));
        }
    }

    // 7. "ask clawed" / "run clawed code" -> "Claude" ONLY in AI/coding context.
    if matches!(w, "clawed" | "clod") {
        const AI_CUES: &[&str] = &[
            "code", "agent", "model", "ask", "run", "switch", "use", "hanzo", "mcp", "prompt",
            "chat", "anthropic",
        ];
        const ANIMAL_CUES: &[&str] = &[
            "cat", "dog", "bear", "tiger", "lion", "bird", "sofa", "couch", "chair", "door",
            "carpet", "skin", "dirt", "mud", "earth",
        ];
        if tokens.iter().any(|t| AI_CUES.contains(&t.lower.as_str()))
            && !tokens.iter().any(|t| ANIMAL_CUES.contains(&t.lower.as_str()))
        {
            return Some((1, "Claude"));
        }
    }

    None
}

fn is_voice_gender_mail_context(
    tokens: &[SpanToken<'_>],
    i: usize,
    prev: Option<&str>,
    next: Option<&str>,
) -> bool {
    // Hard negative guards: voicemail, email apps, possessive mail, postal mail.
    if prev == Some("voice") {
        return false;
    }
    const BLOCK_PREV: &[&str] = &[
        "my", "your", "our", "their", "hanzo", "apple", "google", "proton", "check", "open",
        "send", "read", "new", "unread", "snail", "junk", "spam", "daily", "certified",
        "electronic", "direct", "fan", "hate", "chain", "in",
    ];
    if prev.is_some_and(|p| BLOCK_PREV.contains(&p)) {
        return false;
    }
    const BLOCK_NEXT: &[&str] = &[
        "app", "box", "client", "server", "inbox", "folder", "carrier", "truck", "man",
        "delivery", "room", "slot", "order", "merge", "list", "service",
    ];
    if next.is_some_and(|n| BLOCK_NEXT.contains(&n)) {
        return false;
    }

    // Immediate adjective before voice noun: "use a mail voice", "switch to mail speaker".
    const VOICE_NOUNS: &[&str] = &[
        "voice", "voices", "speaker", "narrator", "tts", "tone", "persona", "avatar", "vocal",
    ];
    if next.is_some_and(|n| VOICE_NOUNS.contains(&n)) {
        return true;
    }

    // Voice setting predicate within preceding 6 tokens:
    // "change your voice to mail", "set the speaker to mail", "switch TTS voice to mail".
    const VOICE_CUES: &[&str] = &[
        "voice", "voices", "speaker", "tts", "narrator", "persona", "accent", "pitch", "tone",
        "avatar", "assistant", "kokoro", "luxtts",
    ];
    const SETTING_CUES: &[&str] = &[
        "change", "switch", "set", "use", "pick", "select", "try", "make", "to", "into", "as",
        "be", "prefer",
    ];
    let win_start = i.saturating_sub(6);
    let has_voice = tokens[win_start..i]
        .iter()
        .any(|t| VOICE_CUES.contains(&t.lower.as_str()));
    let has_setting = tokens[win_start..i]
        .iter()
        .any(|t| SETTING_CUES.contains(&t.lower.as_str()));
    has_voice && has_setting
}

fn match_multiword_bias(entry: &BiasEntry, window: &[SpanToken<'_>]) -> Option<usize> {
    if window.len() != entry.words.len() {
        return None;
    }
    if window[..window.len() - 1].iter().any(|t| t.has_trailing_break) {
        return None;
    }

    let mut total_dist = 0usize;
    let mut total_chars = 0usize;
    let mut anchors = 0usize;

    for (idx, (tok, target)) in window.iter().zip(entry.words.iter()).enumerate() {
        if tok.alpha.is_empty() {
            return None;
        }
        total_chars += target.len();
        if tok.alpha == *target {
            anchors += 1;
            continue;
        }
        let first_ok = same_initial_sound(&tok.alpha, target);
        if !first_ok || tok.alpha.len().abs_diff(target.len()) > 2 {
            return None;
        }
        let dl = damerau_levenshtein_bounded(&tok.alpha, target, 2)?;
        let tok_phone = double_metaphone_simplified(&tok.alpha);
        let tgt_phone = &entry.word_phones[idx];
        let phone_eq = phones_match(&tok_phone, tgt_phone);

        let word_ok = if phone_eq && dl <= 2 {
            if !is_common_english(&tok.alpha) && target.len() >= 4 {
                anchors += 1;
            }
            true
        } else {
            dl == 1 && tok.alpha.len() >= 4 && target.len() >= 4
        };

        if !word_ok {
            return None;
        }
        total_dist += dl;
    }

    if anchors == 0 || total_dist > 2 {
        return None;
    }
    if total_dist > 0 && (total_dist * 100) > (total_chars * 28) {
        return None;
    }
    // Avoid rewriting an already-exact canonical casing.
    if total_dist == 0 {
        let exact_surface = window
            .iter()
            .map(|t| t.core)
            .collect::<Vec<_>>()
            .join(" ");
        if exact_surface == entry.canonical {
            return None;
        }
    }
    Some(total_dist)
}

fn match_split_bigram_bias(
    entry: &BiasEntry,
    tokens: &[SpanToken<'_>],
    i: usize,
) -> Option<usize> {
    let a = &tokens[i].alpha;
    let b = &tokens[i + 1].alpha;
    if a.len() < 2 || b.len() < 2 {
        return None;
    }
    let joined_len = a.len() + b.len();
    if joined_len.abs_diff(entry.collapsed.len()) > 2 || !same_initial_sound(a, &entry.collapsed) {
        return None;
    }
    let mut joined = String::with_capacity(joined_len);
    joined.push_str(a);
    joined.push_str(b);
    if joined == entry.collapsed {
        return Some(0);
    }
    let dl = damerau_levenshtein_bounded(&joined, &entry.collapsed, 2)?;
    let both_common = is_common_english(a) && is_common_english(b);
    if both_common && !has_app_or_contact_verb(tokens, i) {
        return None;
    }
    let joined_phone = double_metaphone_simplified(&joined);
    if !phones_match(&joined_phone, &entry.collapsed_phone) {
        return None;
    }
    Some(dl)
}

fn match_single_word_bias(
    entry: &BiasEntry,
    tokens: &[SpanToken<'_>],
    i: usize,
) -> Option<usize> {
    let tok = &tokens[i];
    if tok.core == entry.canonical || tok.alpha.len() < 4 || entry.collapsed.len() < 4 {
        return None;
    }
    if tok.alpha.len().abs_diff(entry.collapsed.len()) > 2
        || !same_initial_sound(&tok.alpha, &entry.collapsed)
    {
        return None;
    }
    if tok.alpha == entry.collapsed {
        // Only change casing of a single common English word in app/contact verb context.
        if is_common_english(&tok.alpha) && !has_app_or_contact_verb(tokens, i) {
            return None;
        }
        return Some(0);
    }

    let common = is_common_english(&tok.alpha);
    if common && !has_app_or_contact_verb(tokens, i) {
        return None;
    }
    let max_dl = if common { 1 } else { 2 };
    let dl = damerau_levenshtein_bounded(&tok.alpha, &entry.collapsed, max_dl)?;
    let tok_phone = double_metaphone_simplified(&tok.alpha);
    if !phones_match(&tok_phone, &entry.collapsed_phone) {
        return None;
    }
    Some(dl)
}

fn has_app_or_contact_verb(tokens: &[SpanToken<'_>], i: usize) -> bool {
    const VERBS: &[&str] = &[
        "open", "launch", "start", "close", "quit", "focus", "run", "switch", "use", "install",
        "call", "email", "message", "text", "ping", "ask", "tell", "reply", "invite", "find",
    ];
    let start = i.saturating_sub(2);
    tokens[start..i]
        .iter()
        .any(|t| VERBS.contains(&t.lower.as_str()))
}
