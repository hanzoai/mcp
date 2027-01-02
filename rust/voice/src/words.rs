//! What voice reads in words by itself, in six languages: yes, no and stop,
//! whether a sentence is finished, what language it is in, and the words the
//! recognizer is known to get wrong. For yes, no and stop only a whole
//! utterance counts: "stop the music" is a request, not "stop".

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
                "autopilot stop",
                "auto pilot stop",
                "auto-pilot stop",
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

/// Last words that leave a sentence open, and endings of more than one word.
fn open_ends(language: Language) -> (&'static [&'static str], &'static [&'static str]) {
    match language {
        Language::En => (
            &[
                "a", "an", "the", "my", "your", "our", "their", "its", "to", "for", "of", "and",
                "or", "but", "with", "about", "from", "into",
            ],
            &[
                "show me", "give me", "tell me", "find me", "get me", "bring me", "and then",
            ],
        ),
        Language::Fr => (
            &[
                "le",
                "la",
                "les",
                "un",
                "une",
                "des",
                "du",
                "de",
                "au",
                "aux",
                "à",
                "et",
                "ou",
                "mais",
                "pour",
                "avec",
                "sur",
                "dans",
                "mon",
                "ma",
                "mes",
                "montre-moi",
                "donne-moi",
                "dis-moi",
                "trouve-moi",
            ],
            &["montre moi", "donne moi", "dis moi", "et puis"],
        ),
        Language::Es => (
            &[
                "el",
                "la",
                "los",
                "las",
                "un",
                "una",
                "unos",
                "unas",
                "de",
                "del",
                "al",
                "a",
                "y",
                "o",
                "pero",
                "para",
                "con",
                "por",
                "mi",
                "mis",
                "tu",
                "tus",
                "su",
                "sus",
                "muéstrame",
                "enséñame",
                "dame",
                "dime",
                "búscame",
            ],
            &["y luego"],
        ),
        Language::Pl => (
            &[
                "i", "oraz", "lub", "albo", "ale", "do", "dla", "z", "ze", "w", "we", "o", "od",
                "po", "przez", "przy", "na", "mój", "moja", "moje", "twój", "twoja", "twoje",
                "nasz", "nasza", "nasze",
            ],
            &["pokaż mi", "daj mi", "powiedz mi", "znajdź mi"],
        ),
        Language::Zh => (
            &[],
            &[
                "给我看",
                "给我找",
                "帮我",
                "告诉我",
                "然后",
                "以及",
                "和",
                "跟",
                "或者",
                "还有",
                "但是",
                "并且",
                "把",
            ],
        ),
        Language::Ko => (
            &[
                "그리고",
                "그래서",
                "하지만",
                "근데",
                "또",
                "나한테",
                "저한테",
            ],
            // Particles that leave the verb still to come.
            &["을", "를", "에서", "한테"],
        ),
    }
}

/// Whether the words stop where no sentence does: "show me", "open the". A
/// question is finished, whatever it ends in.
pub(crate) fn unfinished(language: Language, text: &str) -> bool {
    if text.trim_end().ends_with(['?', '？']) {
        return false;
    }
    let said = plain(text);
    let (words, endings) = open_ends(language);
    let last = said.rsplit(' ').next().unwrap_or_default();
    words.contains(&last)
        || match language {
            // Endings are part of the last word, or no spaces divide them.
            Language::Zh | Language::Ko => {
                let said = said.replace(' ', "");
                endings.iter().any(|end| said.ends_with(end))
            }
            _ => endings.iter().any(|end| {
                said.strip_suffix(end)
                    .is_some_and(|before| before.is_empty() || before.ends_with(' '))
            }),
        }
}

/// The language `text` is written in; `chosen` where it does not say.
pub fn language(text: &str, chosen: Language) -> Language {
    let count = |from: char, to: char| text.chars().filter(|c| (from..=to).contains(c)).count();
    let letters = text.chars().filter(|c| c.is_alphabetic()).count();
    // No voice reads Japanese.
    if count('\u{3040}', '\u{30ff}') > 0 {
        return chosen;
    }
    // App names in Latin letters do not change what a reply is in.
    let much = |n: usize| n > 0 && n * 5 >= letters;
    if much(count('\u{ac00}', '\u{d7a3}')) {
        return Language::Ko;
    }
    if much(count('\u{3400}', '\u{9fff}')) {
        return Language::Zh;
    }
    let said = plain(text);
    let score = |language: Language| {
        let (common, accents) = telling(language);
        said.split(' ')
            .filter(|w| common.contains(w) || w.contains(|c: char| accents.contains(c)))
            .count()
    };
    [Language::En, Language::Fr, Language::Pl, Language::Es]
        .into_iter()
        .map(|l| (score(l), l))
        .max_by_key(|&(n, _)| n)
        .filter(|&(n, _)| n > score(chosen))
        .map_or(chosen, |(_, l)| l)
}

/// Common words and letters that tell the Latin languages apart.
fn telling(language: Language) -> (&'static [&'static str], &'static str) {
    match language {
        Language::En => (
            &[
                "the", "and", "is", "are", "you", "your", "of", "it", "that", "this", "with",
                "have", "for", "was", "done", "opened", "not", "can", "what", "my", "i'm",
            ],
            "",
        ),
        Language::Fr => (
            &[
                "le", "les", "des", "est", "et", "vous", "une", "pas", "je", "c'est", "dans",
                "pour", "avec", "sur", "voici", "bonjour", "j'ai", "ouvert", "votre",
            ],
            "èêëçœîïùû",
        ),
        Language::Pl => (
            &[
                "jest",
                "się",
                "nie",
                "że",
                "z",
                "w",
                "oraz",
                "dla",
                "czy",
                "tak",
                "masz",
                "otworzyłem",
                "są",
                "gotowe",
            ],
            "ąćęłńśźż",
        ),
        Language::Es => (
            &[
                "el", "los", "las", "una", "es", "y", "que", "está", "por", "para", "con", "hola",
                "abierto", "tienes", "hoy", "del",
            ],
            "ñáíú",
        ),
        Language::Zh | Language::Ko => (&[], ""),
    }
}

/// One word, or a few, the recognizer gets wrong.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Correction {
    pub heard: String,
    pub meant: String,
}

/// `text` with the words heard wrong put right: whole words only, in any case,
/// the longest first. What the person asked to have typed stays as heard.
pub fn correct(text: &str, words: &[Correction]) -> String {
    let (said, typed) = text.split_at(typing(text));
    let said = papers(said, text);
    let mut known: Vec<(String, &str)> = words
        .iter()
        .map(|w| (plain(&w.heard), w.meant.trim()))
        .filter(|(heard, _)| !heard.is_empty())
        .collect();
    known.sort_by_key(|(heard, _)| std::cmp::Reverse(heard.chars().count()));
    let said = replace(&said, |at| {
        known
            .iter()
            .find_map(|(heard, meant)| Some((found(&said, at, heard)?, meant.to_string())))
    });
    said + typed
}

/// `text` with every stretch `rule` names from its first byte put in its place.
fn replace(text: &str, rule: impl Fn(usize) -> Option<(usize, String)>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while let Some(c) = text[at..].chars().next() {
        match rule(at) {
            Some((end, with)) if end > at => {
                out.push_str(&with);
                at = end;
            }
            _ => {
                out.push(c);
                at += c.len_utf8();
            }
        }
    }
    out
}

/// Where `heard`, in plain form, ends if it stands whole at byte `at`.
fn found(text: &str, at: usize, heard: &str) -> Option<usize> {
    if !edge(text, at) {
        return None;
    }
    let mut rest = text[at..].chars().peekable();
    let mut end = at;
    for h in heard.chars() {
        if h == ' ' {
            let from = end;
            while let Some(c) = rest.next_if(|c| !c.is_alphanumeric()) {
                end += c.len_utf8();
            }
            if end == from {
                return None;
            }
        } else {
            let c = rest.next().filter(|c| c.to_lowercase().eq(h.to_lowercase()))?;
            end += c.len_utf8();
        }
    }
    edge(text, end).then_some(end)
}

/// Whether a word may begin or end at byte `at`. Scripts written without
/// spaces, and Korean with its endings on the word, show no such place: there
/// any place will do.
fn edge(text: &str, at: usize) -> bool {
    let spaced = |c: char| {
        c.is_alphanumeric()
            && !matches!(c, '\u{0e00}'..='\u{109f}' | '\u{1100}'..='\u{11ff}'
                | '\u{1780}'..='\u{17ff}' | '\u{2e80}'..='\u{d7ff}' | '\u{20000}'..='\u{3ffff}')
    };
    // "don't" and "kube.org" are one word.
    let inner = |c: char| matches!(c, '\'' | '’' | '-' | '.');
    let mut before = text[..at].chars().rev();
    let mut after = text[at..].chars();
    let (Some(a), Some(b)) = (before.next(), after.next()) else {
        return true;
    };
    let one = (spaced(a) && spaced(b))
        || (spaced(a) && inner(b) && after.next().is_some_and(spaced))
        || (inner(a) && spaced(b) && before.next().is_some_and(spaced));
    !one
}

/// The byte where the words to be typed may begin: the length of `text` when
/// nothing is to be typed.
fn typing(text: &str) -> usize {
    // Korean puts the verb after what is typed.
    if ["입력", "타이핑", "써 줘", "써줘", "적어"]
        .iter()
        .any(|v| text.contains(v))
    {
        return 0;
    }
    if let Some(at) = ["输入", "輸入", "键入", "打字", "写下"]
        .iter()
        .filter_map(|v| text.find(v))
        .min()
    {
        // "把 … 输入" says what to type before the verb.
        return if text[..at].contains(['把', '将']) {
            0
        } else {
            at
        };
    }
    const VERBS: [&str; 14] = [
        "type", "write", "enter", "dictate", "tape", "tapez", "écris", "écrivez", "saisis",
        "escribe", "teclea", "introduce", "wpisz", "napisz",
    ];
    const BEFORE: [&str; 11] = [
        "please", "and", "then", "now", "you", "et", "puis", "y", "luego", "i", "potem",
    ];
    let mut last: Option<&str> = None;
    for word in text.split_whitespace() {
        // A verb opens a clause; "what type of file" is no typing.
        let opens = last.is_none_or(|w| {
            w.ends_with([',', '.', ';', ':', '!', '?']) || BEFORE.contains(&plain(w).as_str())
        });
        if opens && VERBS.contains(&plain(word).as_str()) {
            return word.as_ptr() as usize - text.as_ptr() as usize;
        }
        last = Some(word);
    }
    text.len()
}

/// "archive" heard where a paper is meant is arXiv. `whole` is the request
/// `said` is the start of.
fn papers(said: &str, whole: &str) -> String {
    const PAPER: [&str; 10] = [
        "paper",
        "papers",
        "preprint",
        "preprints",
        "artículo",
        "artículos",
        "publikacja",
        "publikację",
        "publikacje",
        "artykuł",
    ];
    let all = plain(whole);
    let paper = all.split(' ').any(|w| PAPER.contains(&w))
        || ["论文", "論文", "논문"].iter().any(|w| all.contains(w));
    if !paper || all.contains("internet archive") || all.contains("wayback") {
        return said.to_string();
    }
    replace(said, |at| {
        for site in ["archive dot org", "archives org", "archive org"] {
            if let Some(end) = found(said, at, site) {
                return Some((end, "arxiv.org".to_string()));
            }
        }
        let end = found(said, at, "archives").or_else(|| found(said, at, "archive"))?;
        let (before, after) = (said[..at].trim_end(), said[end..].trim_start());
        let lead = plain(before);
        let lead = lead.rsplit(' ').next().unwrap_or_default();
        let next = plain(after);
        let next = next.split(' ').next().unwrap_or_default();
        // "archive the paper" and "move it to the archive" are not arXiv.
        let meant = ["on", "from", "sur", "en", "na", "search"].contains(&lead)
            || before.ends_with(['在', '从'])
            || after.starts_with('上')
            || after.starts_with("에")
            || (["the", "this", "that", "an", "a"].contains(&lead) && PAPER.contains(&next));
        meant.then(|| (end, "arXiv".to_string()))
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

const FILLERS: &[&str] = &[
    "um", "uh", "uhm", "uhh", "er", "err", "erm", "ah", "ahh", "hmm", "hm", "euh", "eh", "em",
    "yyy", "eee", "那个", "呃", "嗯", "음", "어",
];

const REPAIR_MARKERS: &[&str] = &[
    "scratch that",
    "never mind",
    "nevermind",
    "no wait",
    "wait no",
    "wait actually",
    "i mean",
    "or rather",
    "actually",
    "rather",
    "sorry",
    "en fait",
    "je veux dire",
    "plutôt",
    "pardon",
    "nie czekaj",
    "właściwie",
    "znaczy",
    "mejor dicho",
    "quiero decir",
    "o sea",
    "perdón",
    "我是说",
    "不对",
    "还是",
    "아니면",
    "아니",
    "다시",
];

const ACTION_HEADS: &[&str] = &[
    "open", "close", "quit", "click", "press", "tap", "hit", "type", "write", "enter", "scroll",
    "show", "find", "search", "go", "switch", "focus", "turn", "set", "make", "create", "delete",
    "remove", "move", "reply", "send", "answer", "read", "ouvre", "ferme", "clique", "tape",
    "otwórz", "zamknij", "kliknij", "wpisz", "abre", "cierra", "escribe", "打开", "关闭", "点击",
    "输入", "열어", "닫아", "눌러",
];

fn is_filler_word(word: &str) -> bool {
    let low = plain(word);
    !low.is_empty() && FILLERS.contains(&low.as_str())
}

/// Whether `text` is pure hesitation/filler sounds with no substantive words.
pub fn filler_only(text: &str) -> bool {
    let tokens: Vec<String> = plain(text)
        .split_whitespace()
        .map(str::to_string)
        .collect();
    !tokens.is_empty() && tokens.iter().all(|t| FILLERS.contains(&t.as_str()))
}

/// Removes standalone filler hesitations unless the utterance is a literal
/// typing instruction.
pub fn strip_fillers(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let low = plain(trimmed);
    if low.starts_with("type ") || low.starts_with("write ") || low.starts_with("enter ") {
        return trimmed.to_string();
    }
    let kept: Vec<&str> = trimmed
        .split_whitespace()
        .filter(|tok| !is_filler_word(tok))
        .collect();
    kept.join(" ")
}

/// Whether `text` ends mid-thought or on a hesitation/pause cue where the
/// speaker is likely to continue after a thinking pause.
pub fn thinking_pause(language: Language, text: &str) -> bool {
    let trimmed = text.trim_end();
    if trimmed.ends_with("...") || trimmed.ends_with('…') || trimmed.ends_with([',', '，', '—']) {
        return true;
    }
    if let Some(last) = trimmed.split_whitespace().last() {
        if is_filler_word(last) {
            return true;
        }
    }
    unfinished(language, trimmed)
}

fn replace_tail_target(previous: &str, target: &str) -> String {
    let prev = strip_fillers(previous);
    let head = prev
        .split_whitespace()
        .next()
        .map(plain)
        .unwrap_or_default();
    let target_first = target
        .split_whitespace()
        .next()
        .map(plain)
        .unwrap_or_default();
    let target_words = target.split_whitespace().count();
    if ACTION_HEADS.contains(&head.as_str())
        && !ACTION_HEADS.contains(&target_first.as_str())
        && target_words <= 3
    {
        if let Some(first_word) = prev.split_whitespace().next() {
            return format!("{first_word} {}", target.trim());
        }
    }
    target.trim().to_string()
}

fn strip_leading_repair(text: &str) -> Option<&str> {
    let trimmed = text.trim_start();
    let folded = trimmed.nfkc().flat_map(char::to_lowercase).collect::<String>();
    for marker in REPAIR_MARKERS {
        if let Some(rest) = folded.strip_prefix(marker) {
            let boundary = rest.is_empty()
                || rest.starts_with(|c: char| !c.is_alphanumeric());
            if boundary {
                let offset: usize = trimmed
                    .chars()
                    .take(marker.chars().count())
                    .map(char::len_utf8)
                    .sum();
                let after = trimmed[offset..].trim_start_matches(|c: char| {
                    matches!(c, ',' | '，' | '.' | ':' | ';' | '—' | '-') || c.is_whitespace()
                });
                if !after.is_empty() {
                    return Some(after);
                }
            }
        }
    }
    None
}

fn apply_inline_repair(text: &str) -> String {
    let trimmed = text.trim();
    let low = trimmed.nfkc().flat_map(char::to_lowercase).collect::<String>();
    let mut best: Option<(usize, usize)> = None;
    for marker in REPAIR_MARKERS {
        for (idx, _) in low.match_indices(marker) {
            if idx == 0 {
                continue;
            }
            let before = &low[..idx];
            let prev_ok = before.ends_with([' ', ',', '，', ';', '.', '—']);
            let after_slice = &low[idx + marker.len()..];
            let next_ok = after_slice.starts_with([' ', ',', '，', ':', ';', '—']);
            if !prev_ok || !next_ok {
                continue;
            }
            let char_idx = low[..idx].chars().count();
            let byte_idx: usize = trimmed
                .chars()
                .take(char_idx)
                .map(char::len_utf8)
                .sum();
            let marker_bytes: usize = trimmed[byte_idx..]
                .chars()
                .take(marker.chars().count())
                .map(char::len_utf8)
                .sum();
            if best.is_none_or(|(b, _)| byte_idx > b) {
                best = Some((byte_idx, byte_idx + marker_bytes));
            }
        }
    }
    let Some((start, end)) = best else {
        return trimmed.to_string();
    };
    let head = trimmed[..start]
        .trim_end_matches(|c: char| matches!(c, ',' | '，' | ';' | '.' | '—' | '-') || c.is_whitespace());
    let tail = trimmed[end..]
        .trim_start_matches(|c: char| matches!(c, ',' | '，' | ':' | ';' | '.' | '—' | '-') || c.is_whitespace());
    if head.is_empty() || tail.is_empty() {
        return trimmed.to_string();
    }
    // Recurse in case of multiple chained repairs, then apply target/full replacement.
    let resolved_tail = apply_inline_repair(tail);
    replace_tail_target(head, &resolved_tail)
}

/// Resolves hesitations, thinking pauses, and explicit self-corrections across
/// `previous` (if waiting in `RequestGate`) and `current`, returning a clean
/// merged request string.
pub fn resolve_repair(language: Language, previous: Option<&str>, current: &str) -> String {
    let cleaned = strip_fillers(current);
    let cleaned = apply_inline_repair(&cleaned);
    let Some(prev) = previous.map(strip_fillers).filter(|p| !p.is_empty()) else {
        return cleaned;
    };
    if let Some(after) = strip_leading_repair(&cleaned) {
        return replace_tail_target(&prev, after);
    }
    let first = prev
        .trim_end()
        .trim_end_matches(['.', ',', ';', '…', '。', '，']);
    let space = if language == Language::Zh { "" } else { " " };
    apply_inline_repair(&format!("{first}{space}{cleaned}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fillers_and_self_corrections_merge_cleanly() {
        assert!(filler_only("um..."));
        assert!(filler_only("Uh, hmm"));
        assert!(!filler_only("open safari"));
        assert_eq!(strip_fillers("um open uh Safari"), "open Safari");
        assert!(thinking_pause(Language::En, "open um"));
        assert!(thinking_pause(Language::En, "open Safari..."));
        assert_eq!(
            resolve_repair(Language::En, None, "open Safari, I mean Mail."),
            "open Mail."
        );
        assert_eq!(
            resolve_repair(Language::En, Some("open Safari"), "actually open Mail"),
            "open Mail"
        );
        assert_eq!(
            resolve_repair(Language::En, Some("press 7"), "no wait 8"),
            "press 8"
        );
    }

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
    fn a_sentence_left_open_is_known_in_every_language() {
        for (language, open, done) in [
            (Language::En, "Show me.", "Show me the files."),
            (Language::En, "Open Notes and", "What is this for?"),
            (Language::En, "Send it to", "Turn it on."),
            (Language::En, "Open the", "Call her."),
            (Language::Fr, "Montre-moi.", "Fais-le."),
            (Language::Fr, "Ouvre le dossier et", "Coupe le son."),
            (Language::Es, "Abre la", "Sí."),
            (Language::Pl, "Pokaż mi", "Zrób to."),
            (Language::Zh, "给我看。", "打开日历。"),
            (Language::Ko, "메일을", "메일 보여 줘."),
        ] {
            assert!(unfinished(language, open), "{language:?} {open}");
            assert!(!unfinished(language, done), "{language:?} {done}");
        }
    }

    #[test]
    fn a_reply_is_in_the_language_it_is_written_in() {
        use Language::{En, Es, Fr, Ko, Pl, Zh};
        for (text, chosen, wanted) in [
            ("Voici les lettres que vous avez reçues.", En, Fr),
            ("Tienes tres cartas del banco y una hoy.", En, Es),
            ("Masz trzy listy, są z banku.", En, Pl),
            ("You have three letters from the bank.", Fr, En),
            ("你有三封来自银行的信。", En, Zh),
            ("은행에서 온 편지가 있어요.", En, Ko),
            ("打开了 Visual Studio。", En, Zh),
            ("Zed", Pl, Pl),
            ("The file is open.", Zh, En),
            ("Zed", Zh, Zh),
        ] {
            assert_eq!(language(text, chosen), wanted, "{text}");
        }
    }

    fn known(pairs: &[(&str, &str)]) -> Vec<Correction> {
        pairs
            .iter()
            .map(|(heard, meant)| Correction {
                heard: heard.to_string(),
                meant: meant.to_string(),
            })
            .collect()
    }

    #[test]
    fn words_heard_wrong_are_put_right_whole() {
        let words = known(&[
            ("cube", "kube"),
            ("cube control", "kubectl"),
            ("Han so", "Hanzo"),
            ("微信", "WeChat"),
        ]);
        assert_eq!(
            correct("Run Cube, control, then ask han so.", &words),
            "Run kubectl, then ask Hanzo."
        );
        assert_eq!(correct("the cubes are cube.", &words), "the cubes are kube.");
        assert_eq!(correct("see cube.org", &words), "see cube.org");
        assert_eq!(correct("打开微信看看", &words), "打开WeChat看看");
        assert_eq!(correct("open my files", &[]), "open my files");
    }

    #[test]
    fn what_is_to_be_typed_stays_as_heard() {
        let words = known(&[("cube", "kube"), ("微信", "WeChat")]);
        assert_eq!(correct("Type cube", &words), "Type cube");
        assert_eq!(
            correct("open cube and type cube", &words),
            "open kube and type cube"
        );
        assert_eq!(correct("what type of cube", &words), "what type of kube");
        assert_eq!(correct("打开微信输入微信", &words), "打开WeChat输入微信");
        assert_eq!(correct("把微信输入进去", &words), "把微信输入进去");
    }

    #[test]
    fn archive_is_arxiv_where_a_paper_is_meant() {
        for (heard, meant) in [
            ("find the paper on archive", "find the paper on arXiv"),
            ("open archive.org for this paper", "open arxiv.org for this paper"),
            ("open the archive paper", "open the arXiv paper"),
            ("在archive上找这篇论文", "在arXiv上找这篇论文"),
            ("archive the paper", "archive the paper"),
            ("move the paper to the archive", "move the paper to the archive"),
            ("archive this email", "archive this email"),
            (
                "find the paper on the internet archive",
                "find the paper on the internet archive",
            ),
        ] {
            assert_eq!(correct(heard, &[]), meant, "{heard}");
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
    fn autopilot_and_hanzo_stop_phrases_are_recognized() {
        for phrase in [
            "autopilot stop",
            "Autopilot, stop.",
            "auto pilot stop",
            "auto-pilot stop",
            "hanzo stop",
        ] {
            assert_eq!(read(Language::En, phrase), Some(Word::Stop), "{phrase}");
            assert!(stops(Language::En, phrase), "{phrase}");
        }
        assert_eq!(read(Language::En, "stop the music"), None);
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
