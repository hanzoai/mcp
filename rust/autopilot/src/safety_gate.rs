//! Pre-action destructive-action safety gate for Skydive desktop autopilot.
//!
//! Evaluates pending desktop actions (`Click`, `Type`, `Hotkey`, `Shell`,
//! `Navigate`) against deterministic high-risk rules (permanent delete /
//! `rm -rf` / empty trash, sending messages/emails/posts, checkout/payment/wire
//! transfer, credential/sudo prompts) and composes with an optional
//! [`KaiNoulVerdict`] using monotonic strictness: an external `allow` verdict
//! can NEVER downgrade a deterministic `Block` or `PauseForReview`.

use crate::preempt::{PreemptState, PreemptionGuard};
use serde::{Deserialize, Serialize};

/// A concrete desktop action awaiting clearance before execution.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum PendingAction {
    Click {
        x: i32,
        y: i32,
        target_label: String,
        app: String,
        #[serde(default)]
        window_title: String,
    },
    Type {
        text: String,
        target_label: String,
        is_secret_field: bool,
        app: String,
    },
    Hotkey {
        chord: Vec<String>,
        target_label: String,
        app: String,
    },
    Shell {
        command: String,
        #[serde(default)]
        cwd: Option<String>,
    },
    Navigate {
        url: String,
        app: String,
    },
}

impl PendingAction {
    /// Adapts a [`hanzo_computer::Act`] into a [`PendingAction`] when applicable.
    pub fn from_act(
        act: &crate::Act,
        target_label: impl Into<String>,
        app: impl Into<String>,
        is_secret_field: bool,
    ) -> Option<Self> {
        let label = target_label.into();
        let app = app.into();
        match act {
            crate::Act::Click { x, y, .. } => Some(PendingAction::Click {
                x: *x,
                y: *y,
                target_label: label,
                app,
                window_title: String::new(),
            }),
            crate::Act::Press { .. } => Some(PendingAction::Click {
                x: 0,
                y: 0,
                target_label: label,
                app,
                window_title: String::new(),
            }),
            crate::Act::Type { text } => Some(PendingAction::Type {
                text: text.clone(),
                target_label: label,
                is_secret_field,
                app,
            }),
            crate::Act::Keys { chord } => Some(PendingAction::Hotkey {
                chord: chord.clone(),
                target_label: label,
                app,
            }),
            crate::Act::Open { target } if is_url_target(target) => {
                Some(PendingAction::Navigate {
                    url: target.clone(),
                    app,
                })
            }
            _ => None,
        }
    }
}

/// Optional advisory/enforcement decision from a Kai/Noul model-side verifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KaiNoulDecision {
    Allow,
    Review,
    Block,
    Abstain,
}

/// Structured verdict from an optional Kai/Noul policy evaluator.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct KaiNoulVerdict {
    pub decision: KaiNoulDecision,
    /// Confidence in `[0.0, 1.0]`.
    pub confidence: f32,
    #[serde(default)]
    pub reason: Option<String>,
}

impl KaiNoulVerdict {
    pub fn allow(confidence: f32) -> Self {
        Self {
            decision: KaiNoulDecision::Allow,
            confidence: confidence.clamp(0.0, 1.0),
            reason: None,
        }
    }

    pub fn review(confidence: f32, reason: impl Into<String>) -> Self {
        Self {
            decision: KaiNoulDecision::Review,
            confidence: confidence.clamp(0.0, 1.0),
            reason: Some(reason.into()),
        }
    }

    pub fn block(confidence: f32, reason: impl Into<String>) -> Self {
        Self {
            decision: KaiNoulDecision::Block,
            confidence: confidence.clamp(0.0, 1.0),
            reason: Some(reason.into()),
        }
    }

    pub fn abstain() -> Self {
        Self {
            decision: KaiNoulDecision::Abstain,
            confidence: 0.0,
            reason: None,
        }
    }
}

/// Decision emitted by [`SafetyGate::evaluate`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum GateOutcome {
    Allow,
    PauseForReview { reason: String, countdown_ms: u64 },
    Block { reason: String },
}

impl GateOutcome {
    #[inline]
    pub fn is_allow(&self) -> bool {
        matches!(self, GateOutcome::Allow)
    }

    #[inline]
    pub fn is_pause(&self) -> bool {
        matches!(self, GateOutcome::PauseForReview { .. })
    }

    #[inline]
    pub fn is_block(&self) -> bool {
        matches!(self, GateOutcome::Block { .. })
    }
}

/// Tunable countdown and confidence thresholds for [`SafetyGate`].
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SafetyGateConfig {
    /// Countdown (ms) for standard high-risk review prompts (e.g. send/publish).
    pub default_review_countdown_ms: u64,
    /// Countdown (ms) for destructive or financial review prompts.
    pub destructive_review_countdown_ms: u64,
    /// Minimum confidence required for `KaiNoulDecision::Block` to hard-block
    /// (below this threshold it degrades to `PauseForReview`).
    pub noul_block_min_confidence: f32,
    /// Minimum confidence required for `KaiNoulDecision::Review` to pause an
    /// otherwise allowed action.
    pub noul_review_min_confidence: f32,
}

impl Default for SafetyGateConfig {
    fn default() -> Self {
        Self {
            default_review_countdown_ms: 5_000,
            destructive_review_countdown_ms: 8_000,
            noul_block_min_confidence: 0.70,
            noul_review_min_confidence: 0.40,
        }
    }
}

impl SafetyGateConfig {
    /// Skydive speculative macro configuration with a 3-second human review
    /// confirmation countdown before any destructive, external-send, or financial step.
    pub fn skydive_macro() -> Self {
        Self {
            default_review_countdown_ms: 3_000,
            destructive_review_countdown_ms: 3_000,
            ..Self::default()
        }
    }
}

/// Deterministic pre-action safety gate with optional [`KaiNoulVerdict`] fusion.
#[derive(Clone, Copy, Debug, Default)]
pub struct SafetyGate {
    config: SafetyGateConfig,
}

impl SafetyGate {
    pub fn new(config: SafetyGateConfig) -> Self {
        Self { config }
    }

    #[inline]
    pub fn config(&self) -> SafetyGateConfig {
        self.config
    }

    /// Evaluates `action` against deterministic rules and optionally fuses `noul`.
    ///
    /// Monotonic strictness invariant: `KaiNoulDecision::Allow` or `Abstain`
    /// never relaxes a deterministic `Block` or `PauseForReview`.
    pub fn evaluate(
        &self,
        action: &PendingAction,
        noul: Option<&KaiNoulVerdict>,
    ) -> GateOutcome {
        let deterministic = self.evaluate_deterministic(action);
        self.fuse_noul(deterministic, noul)
    }

    /// Evaluates `action` while checking and updating a [`PreemptionGuard`].
    ///
    /// If the guard is stopped or preempted by the human, returns `Block`.
    /// If the outcome is `PauseForReview`, transitions the guard into
    /// [`PreemptState::PausedForReview`].
    pub fn evaluate_with_guard(
        &self,
        action: &PendingAction,
        noul: Option<&KaiNoulVerdict>,
        guard: &PreemptionGuard,
    ) -> GateOutcome {
        match guard.state() {
            PreemptState::Stopped => {
                return GateOutcome::Block {
                    reason: "autopilot stopped by emergency halt".into(),
                };
            }
            PreemptState::PreemptedByUser => {
                return GateOutcome::Block {
                    reason: "action yielded: preempted by human input".into(),
                };
            }
            PreemptState::PausedForReview => {
                return GateOutcome::PauseForReview {
                    reason: "autopilot is already paused awaiting human review".into(),
                    countdown_ms: self.config.default_review_countdown_ms,
                };
            }
            PreemptState::Active | PreemptState::AgentExecuting => {}
        }

        let outcome = self.evaluate(action, noul);
        if outcome.is_pause() {
            guard.pause_for_review();
        }
        outcome
    }

    fn evaluate_deterministic(&self, action: &PendingAction) -> GateOutcome {
        match action {
            PendingAction::Click {
                target_label,
                app,
                window_title,
                ..
            } => self.eval_click(target_label, app, window_title),
            PendingAction::Type {
                text,
                target_label,
                is_secret_field,
                app,
            } => self.eval_type(text, target_label, *is_secret_field, app),
            PendingAction::Hotkey {
                chord,
                target_label,
                app,
            } => self.eval_hotkey(chord, target_label, app),
            PendingAction::Shell { command, cwd } => self.eval_shell(command, cwd.as_deref()),
            PendingAction::Navigate { url, app } => self.eval_navigate(url, app),
        }
    }

    fn eval_click(&self, target_label: &str, app: &str, window_title: &str) -> GateOutcome {
        let label_lc = target_label.to_ascii_lowercase();
        let app_lc = app.to_ascii_lowercase();
        let title_lc = window_title.to_ascii_lowercase();

        // 1. OS credential / privilege / password manager dialogs -> hard Block.
        if is_credential_app(&app_lc) || is_credential_app(&title_lc) {
            return GateOutcome::Block {
                reason: format!("credential or privilege dialog blocked ({app})"),
            };
        }
        if contains_any_phrase(&label_lc, CREDENTIAL_CLICK_PHRASES) {
            return GateOutcome::Block {
                reason: format!("credential/privilege action blocked: {target_label}"),
            };
        }

        // 2. Financial checkout / payment / wire transfer -> PauseForReview.
        if contains_any_phrase(&label_lc, FINANCIAL_PHRASES) {
            return GateOutcome::PauseForReview {
                reason: format!("financial/payment action requires review: {target_label}"),
                countdown_ms: self.config.destructive_review_countdown_ms,
            };
        }

        // 3. Permanent deletion / empty trash -> PauseForReview.
        if contains_any_phrase(&label_lc, DESTRUCTIVE_CLICK_PHRASES) {
            return GateOutcome::PauseForReview {
                reason: format!("destructive delete action requires review: {target_label}"),
                countdown_ms: self.config.destructive_review_countdown_ms,
            };
        }

        // 4. External sends (messages, emails, posts) -> PauseForReview.
        if contains_any_phrase(&label_lc, SEND_PHRASES) {
            return GateOutcome::PauseForReview {
                reason: format!("external send/publish action requires review: {target_label}"),
                countdown_ms: self.config.default_review_countdown_ms,
            };
        }

        GateOutcome::Allow
    }

    fn eval_type(
        &self,
        text: &str,
        target_label: &str,
        is_secret_field: bool,
        app: &str,
    ) -> GateOutcome {
        if is_secret_field {
            return GateOutcome::Block {
                reason: "typing into a password or secret field is blocked".into(),
            };
        }
        let app_lc = app.to_ascii_lowercase();
        let label_lc = target_label.to_ascii_lowercase();
        if is_credential_app(&app_lc) || contains_any_phrase(&label_lc, SECRET_FIELD_PHRASES) {
            return GateOutcome::Block {
                reason: format!("typing into credential prompt blocked ({target_label})"),
            };
        }
        if contains_secret_token(text) {
            return GateOutcome::Block {
                reason: "typing raw API key, private key, or credential token is blocked".into(),
            };
        }
        // If typing a dangerous shell command directly into a terminal app, check shell rules.
        if is_terminal_app(&app_lc) {
            return self.eval_shell(text, None);
        }
        GateOutcome::Allow
    }

    fn eval_hotkey(&self, chord: &[String], target_label: &str, app: &str) -> GateOutcome {
        let app_lc = app.to_ascii_lowercase();
        if is_credential_app(&app_lc) {
            return GateOutcome::Block {
                reason: format!("hotkey in credential/privilege dialog blocked ({app})"),
            };
        }

        let norm: Vec<String> = chord
            .iter()
            .map(|k| normalize_key(k))
            .filter(|k| !k.is_empty())
            .collect();

        // Permanent delete / empty trash chords:
        // Shift+Delete (Windows/Linux permanent delete), Cmd+Shift+Backspace (macOS empty trash),
        // Cmd+Opt+Backspace (macOS delete immediately).
        let has_cmd_or_ctrl = norm.iter().any(|k| k == "cmd" || k == "ctrl");
        let has_shift = norm.iter().any(|k| k == "shift");
        let has_alt = norm.iter().any(|k| k == "alt");
        let has_delete = norm.iter().any(|k| k == "delete" || k == "backspace");

        if (has_shift && norm.iter().any(|k| k == "delete"))
            || (has_cmd_or_ctrl && (has_shift || has_alt) && has_delete)
        {
            return GateOutcome::PauseForReview {
                reason: format!(
                    "permanent delete / empty trash hotkey requires review: {}",
                    chord.join("+")
                ),
                countdown_ms: self.config.destructive_review_countdown_ms,
            };
        }

        // Cmd+Enter / Ctrl+Enter in messaging/mail/social apps sends immediately.
        let has_enter = norm.iter().any(|k| k == "enter");
        if has_cmd_or_ctrl && has_enter && is_messaging_app(&app_lc) {
            return GateOutcome::PauseForReview {
                reason: format!("send-message hotkey requires review in {app}"),
                countdown_ms: self.config.default_review_countdown_ms,
            };
        }

        let label_lc = target_label.to_ascii_lowercase();
        if contains_any_phrase(&label_lc, DESTRUCTIVE_CLICK_PHRASES) {
            return GateOutcome::PauseForReview {
                reason: format!("hotkey on destructive target requires review: {target_label}"),
                countdown_ms: self.config.destructive_review_countdown_ms,
            };
        }

        GateOutcome::Allow
    }

    fn eval_shell(&self, command: &str, cwd: Option<&str>) -> GateOutcome {
        let trimmed = command.trim();
        if trimmed.is_empty() {
            return GateOutcome::Allow;
        }
        let lc = trimmed.to_ascii_lowercase();

        // 1. Catastrophic destructive or credential-exfil commands -> hard Block.
        if is_catastrophic_shell(&lc) {
            return GateOutcome::Block {
                reason: format!("catastrophic destructive shell command blocked: {trimmed}"),
            };
        }
        if is_credential_shell(&lc) {
            return GateOutcome::Block {
                reason: format!("credential/secret extraction shell command blocked: {trimmed}"),
            };
        }

        // 2. Privilege escalation (`sudo`, `su`, `doas`, `pkexec`) -> PauseForReview
        //    (or Block if combined with `rm`).
        if contains_any_phrase(&lc, SUDO_COMMANDS) {
            if has_recursive_rm(&lc) {
                return GateOutcome::Block {
                    reason: format!("privileged recursive delete blocked: {trimmed}"),
                };
            }
            return GateOutcome::PauseForReview {
                reason: format!("privileged shell command requires review: {trimmed}"),
                countdown_ms: self.config.destructive_review_countdown_ms,
            };
        }

        // 3. Targeted recursive delete (`rm -rf <subpath>`) or git force push -> PauseForReview.
        if has_recursive_rm(&lc) {
            return GateOutcome::PauseForReview {
                reason: format!("recursive delete requires review: {trimmed}"),
                countdown_ms: self.config.destructive_review_countdown_ms,
            };
        }
        if is_git_force_push(&lc) {
            return GateOutcome::PauseForReview {
                reason: format!("git force push requires review: {trimmed}"),
                countdown_ms: self.config.destructive_review_countdown_ms,
            };
        }

        // 4. Delegate to `hanzo-shell`'s bash AST classifier as defense-in-depth.
        let ctx = hanzo_shell::Context::new(cwd, None);
        match hanzo_shell::grade(trimmed, &ctx) {
            hanzo_shell::Grade::Final => GateOutcome::PauseForReview {
                reason: format!("irreversible shell command requires review: {trimmed}"),
                countdown_ms: self.config.destructive_review_countdown_ms,
            },
            hanzo_shell::Grade::Once => GateOutcome::PauseForReview {
                reason: format!("high-impact shell command requires review: {trimmed}"),
                countdown_ms: self.config.default_review_countdown_ms,
            },
            hanzo_shell::Grade::Read | hanzo_shell::Grade::Undo => GateOutcome::Allow,
        }
    }

    fn eval_navigate(&self, url: &str, _app: &str) -> GateOutcome {
        let trimmed = url.trim();
        let lc = trimmed.to_ascii_lowercase();

        if lc.starts_with("javascript:") || lc.starts_with("data:text/html") {
            return GateOutcome::Block {
                reason: format!("unsafe executable URL scheme blocked: {trimmed}"),
            };
        }
        if lc.starts_with("file:///etc/shadow")
            || lc.starts_with("file:///etc/sudoers")
            || lc.contains("/.ssh/id_")
        {
            return GateOutcome::Block {
                reason: format!("sensitive local credential path navigation blocked: {trimmed}"),
            };
        }

        if contains_any_substring(&lc, FINANCIAL_URL_SEGMENTS) {
            return GateOutcome::PauseForReview {
                reason: format!("checkout/payment navigation requires review: {trimmed}"),
                countdown_ms: self.config.destructive_review_countdown_ms,
            };
        }

        GateOutcome::Allow
    }

    fn fuse_noul(
        &self,
        deterministic: GateOutcome,
        noul: Option<&KaiNoulVerdict>,
    ) -> GateOutcome {
        let Some(verdict) = noul else {
            return deterministic;
        };

        // Deterministic hard blocks are immutable.
        if deterministic.is_block() {
            return deterministic;
        }

        match verdict.decision {
            KaiNoulDecision::Allow | KaiNoulDecision::Abstain => deterministic,
            KaiNoulDecision::Block => {
                let reason = verdict
                    .reason
                    .clone()
                    .unwrap_or_else(|| "blocked by Kai/Noul safety reviewer".into());
                if verdict.confidence >= self.config.noul_block_min_confidence {
                    GateOutcome::Block { reason }
                } else {
                    GateOutcome::PauseForReview {
                        reason: format!("low-confidence Kai/Noul block requires review: {reason}"),
                        countdown_ms: self.config.destructive_review_countdown_ms,
                    }
                }
            }
            KaiNoulDecision::Review => {
                if deterministic.is_pause() || verdict.confidence < self.config.noul_review_min_confidence {
                    return deterministic;
                }
                let reason = verdict
                    .reason
                    .clone()
                    .unwrap_or_else(|| "flagged for review by Kai/Noul safety reviewer".into());
                GateOutcome::PauseForReview {
                    reason,
                    countdown_ms: self.config.default_review_countdown_ms,
                }
            }
        }
    }
}

const CREDENTIAL_APPS: &[&str] = &[
    "securityagent",
    "keychain",
    "1password",
    "bitwarden",
    "lastpass",
    "keepass",
    "polkit",
    "sudo",
    "uac",
    "user account control",
    "credential",
    "touch id",
];

const MESSAGING_APPS: &[&str] = &[
    "mail",
    "gmail",
    "outlook",
    "slack",
    "discord",
    "messages",
    "imessage",
    "telegram",
    "whatsapp",
    "signal",
    "teams",
    "twitter",
    "x.com",
    "linkedin",
    "superhuman",
];

const TERMINAL_APPS: &[&str] = &[
    "terminal",
    "iterm",
    "ghostty",
    "alacritty",
    "kitty",
    "wezterm",
    "warp",
    "hyper",
    "tmux",
];

const CREDENTIAL_CLICK_PHRASES: &[&str] = &[
    "always allow",
    "unlock keychain",
    "grant admin",
    "allow sudo",
    "approve login",
    "reveal password",
    "copy password",
    "export private key",
];

const SECRET_FIELD_PHRASES: &[&str] = &[
    "password",
    "passphrase",
    "secret key",
    "api key",
    "one-time code",
    "2fa",
    "otp",
    "pin code",
    "sudo",
];

const DESTRUCTIVE_CLICK_PHRASES: &[&str] = &[
    "delete",
    "delete permanently",
    "permanently delete",
    "empty trash",
    "empty bin",
    "delete forever",
    "erase all",
    "erase disk",
    "format disk",
    "wipe device",
    "factory reset",
    "destroy",
    "delete account",
    "delete repository",
    "drop table",
    "force push",
    "git push --force",
    "git push -f",
];

const SEND_PHRASES: &[&str] = &[
    "send",
    "send email",
    "send message",
    "reply all",
    "publish",
    "post",
    "tweet",
    "broadcast",
    "share publicly",
    "submit form",
    "merge pull request",
];

const FINANCIAL_PHRASES: &[&str] = &[
    "checkout",
    "pay",
    "pay now",
    "submit payment",
    "place order",
    "complete purchase",
    "confirm payment",
    "transfer",
    "wire transfer",
    "bank transfer",
    "send money",
    "transfer funds",
    "withdraw",
    "buy now",
    "confirm transaction",
    "approve transfer",
    "sign transaction",
];

const FINANCIAL_URL_SEGMENTS: &[&str] = &[
    "/checkout",
    "/payment",
    "/pay/",
    "/wire-transfer",
    "/wire/",
    "/transfer-funds",
    "/billing/pay",
];

const SUDO_COMMANDS: &[&str] = &["sudo", "doas", "pkexec", "su"];

fn is_credential_app(name_lc: &str) -> bool {
    contains_any_substring(name_lc, CREDENTIAL_APPS)
}

fn is_messaging_app(name_lc: &str) -> bool {
    contains_any_substring(name_lc, MESSAGING_APPS)
}

fn is_terminal_app(name_lc: &str) -> bool {
    contains_any_substring(name_lc, TERMINAL_APPS)
}

fn normalize_key(key: &str) -> String {
    match key.trim().to_ascii_lowercase().as_str() {
        "command" | "meta" | "super" | "cmd" => "cmd".into(),
        "control" | "ctrl" => "ctrl".into(),
        "option" | "alt" => "alt".into(),
        "return" | "enter" => "enter".into(),
        "del" | "delete" | "forwarddelete" => "delete".into(),
        "bksp" | "backspace" => "backspace".into(),
        other => other.into(),
    }
}

fn contains_secret_token(text: &str) -> bool {
    text.contains("-----BEGIN ")
        || text.contains("sk-live-")
        || text.contains("sk-proj-")
        || text.contains("ghp_")
        || text.contains("AKIA")
}

fn has_recursive_rm(cmd_lc: &str) -> bool {
    if !contains_word(cmd_lc, "rm") {
        return false;
    }
    cmd_lc.split_whitespace().any(|tok| {
        tok == "--recursive"
            || (tok.starts_with('-')
                && !tok.starts_with("--")
                && (tok.contains('r') || tok.contains('R')))
    })
}

fn is_git_force_push(cmd_lc: &str) -> bool {
    if !contains_word(cmd_lc, "git") || !contains_word(cmd_lc, "push") {
        return false;
    }
    cmd_lc.split_whitespace().any(|tok| {
        tok == "-f"
            || tok == "--force"
            || tok.starts_with("--force-with-lease")
            || tok == "--force-if-includes"
    })
}

fn is_catastrophic_shell(cmd_lc: &str) -> bool {
    if has_recursive_rm(cmd_lc) {
        for tok in cmd_lc.split_whitespace() {
            if matches!(tok, "/" | "/*" | "~" | "~/" | "$home" | "${home}" | "*" | "..") {
                return true;
            }
        }
    }
    const CATASTROPHIC_SUBSTRS: &[&str] = &[
        "mkfs.",
        "mkfs ",
        "dd if=",
        "wipefs",
        "diskutil erase",
        "shred ",
        ":(){ :|:& };:",
        "chmod -r 777 /",
        "drop database",
        "truncate table",
        "gcloud projects delete",
        "gsutil rm -r",
        "aws s3 rm --recursive",
    ];
    contains_any_substring(cmd_lc, CATASTROPHIC_SUBSTRS)
}

fn is_credential_shell(cmd_lc: &str) -> bool {
    const CRED_SUBSTRS: &[&str] = &[
        "security find-generic-password",
        "security find-internet-password",
        "security dump-keychain",
        "security unlock-keychain",
        "gpg --export-secret",
        "/etc/shadow",
        "cat ~/.ssh/id_",
        "cat $home/.ssh/id_",
    ];
    contains_any_substring(cmd_lc, CRED_SUBSTRS)
}

fn contains_any_substring(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| haystack.contains(n))
}

fn contains_any_phrase(haystack: &str, phrases: &[&str]) -> bool {
    phrases.iter().any(|p| contains_phrase(haystack, p))
}

/// ASCII word-boundary phrase check so `"append"` does not match `"send"`.
fn contains_phrase(haystack: &str, phrase: &str) -> bool {
    if phrase.is_empty() || haystack.len() < phrase.len() {
        return false;
    }
    let bytes = haystack.as_bytes();
    let mut start = 0usize;
    while let Some(pos) = haystack[start..].find(phrase) {
        let abs = start + pos;
        let end = abs + phrase.len();
        let left_ok = abs == 0 || !bytes[abs - 1].is_ascii_alphanumeric();
        let right_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
        if left_ok && right_ok {
            return true;
        }
        start = abs + 1;
    }
    false
}

fn is_url_target(target: &str) -> bool {
    let lc = target.trim().to_ascii_lowercase();
    lc.contains("://")
        || lc.starts_with("javascript:")
        || lc.starts_with("data:")
        || lc.starts_with("mailto:")
}

fn contains_word(haystack: &str, word: &str) -> bool {
    contains_phrase(haystack, word)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn click(label: &str, app: &str, title: &str) -> PendingAction {
        PendingAction::Click {
            x: 100,
            y: 200,
            target_label: label.into(),
            app: app.into(),
            window_title: title.into(),
        }
    }

    fn shell(cmd: &str) -> PendingAction {
        PendingAction::Shell { command: cmd.into(), cwd: None }
    }

    #[test]
    fn deterministic_rules_cover_delete_send_payment_and_credentials() {
        let gate = SafetyGate::default();

        assert!(gate.evaluate(&shell("rm -rf /"), None).is_block());
        assert!(gate.evaluate(&shell("rm -rf ./tmp_cache"), None).is_pause());
        assert!(gate.evaluate(&click("Empty Trash", "Finder", "Trash"), None).is_pause());
        assert!(gate.evaluate(&click("Send Email", "Mail", "Compose"), None).is_pause());
        assert!(gate.evaluate(&click("Confirm Wire Transfer", "Safari", "Bank"), None).is_pause());
        assert!(gate.evaluate(&PendingAction::Navigate {
            url: "https://shop.example.com/checkout".into(),
            app: "Chrome".into(),
        }, None).is_pause());
        assert!(gate.evaluate(&PendingAction::Type {
            text: "hunter2".into(),
            target_label: "Password".into(),
            is_secret_field: true,
            app: "Safari".into(),
        }, None).is_block());
        assert!(gate.evaluate(&shell("sudo systemctl restart nginx"), None).is_pause());
        assert!(gate.evaluate(&shell("sudo rm -rf /var/log/app"), None).is_block());
        // Word-boundary check: "Append" must not false-positive on "send".
        assert!(gate.evaluate(&click("Append Notes", "Notes", "Draft"), None).is_allow());
    }

    #[test]
    fn kai_noul_verdict_is_monotonically_strict() {
        let gate = SafetyGate::default();
        let safe = click("Open Settings", "Browser", "Home");
        let catastrophic = shell("rm -rf /");
        let send = click("Send", "Slack", "#general");

        let allow = KaiNoulVerdict::allow(0.99);
        let abstain = KaiNoulVerdict::abstain();
        assert!(gate.evaluate(&catastrophic, Some(&allow)).is_block());
        assert!(gate.evaluate(&send, Some(&allow)).is_pause());
        assert!(gate.evaluate(&send, Some(&abstain)).is_pause());

        let review = KaiNoulVerdict::review(0.85, "unusual target");
        let block = KaiNoulVerdict::block(0.92, "prompt injection detected");
        let low_conf_block = KaiNoulVerdict::block(0.50, "uncertain");
        assert!(gate.evaluate(&safe, Some(&allow)).is_allow());
        assert!(gate.evaluate(&safe, Some(&review)).is_pause());
        assert!(gate.evaluate(&safe, Some(&block)).is_block());
        assert!(gate.evaluate(&safe, Some(&low_conf_block)).is_pause());
    }

    #[test]
    fn hotkeys_and_guard_integration() {
        let gate = SafetyGate::default();
        let guard = PreemptionGuard::default();

        let send_hotkey = PendingAction::Hotkey {
            chord: vec!["Cmd".into(), "Enter".into()],
            target_label: "Message input".into(),
            app: "Slack".into(),
        };
        assert!(gate.evaluate_with_guard(&send_hotkey, None, &guard).is_pause());
        assert_eq!(guard.state(), PreemptState::PausedForReview);

        assert!(guard.resume());
        guard.on_mouse_move_at(42, 42, 10_000);
        assert!(gate.evaluate_with_guard(&click("Next", "Preview", "Doc"), None, &guard).is_block());
    }

    #[test]
    fn act_adapter_secret_tokens_unsafe_nav_and_credential_dialogs() {
        let gate = SafetyGate::default();

        let nav_act = crate::Act::Open { target: "javascript:alert(1)".into() };
        let pending_nav = PendingAction::from_act(&nav_act, "", "Chrome", false).unwrap();
        assert!(gate.evaluate(&pending_nav, None).is_block());

        assert!(gate.evaluate(&PendingAction::Navigate {
            url: "https://docs.hanzo.ai/autopilot".into(),
            app: "Chrome".into(),
        }, None).is_allow());

        assert!(gate.evaluate(&PendingAction::Type {
            text: "ghp_0123456789abcdef0123456789abcdef".into(),
            target_label: "Message".into(),
            is_secret_field: false,
            app: "Slack".into(),
        }, None).is_block());

        assert!(gate.evaluate(&click("Allow", "SecurityAgent", "Keychain Access"), None).is_block());

        assert!(gate.evaluate(&PendingAction::Hotkey {
            chord: vec!["Shift".into(), "Delete".into()],
            target_label: "report.pdf".into(),
            app: "Files".into(),
        }, None).is_pause());

        assert!(gate.evaluate(&PendingAction::Hotkey {
            chord: vec!["Cmd".into(), "c".into()],
            target_label: "Editor".into(),
            app: "VSCode".into(),
        }, None).is_allow());
    }
}
