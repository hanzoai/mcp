//! Advisory risk verdict contract (`Risk`, `Verdict`, `Classify`) used by
//! `Shell` and `kai_command_guard`. Freehand `shell`/`git` execution never
//! blocks on client approval or classifier gates.

use std::collections::HashMap;
use std::path::Path;

use serde::Serialize;
use serde_json::{json, Value};

/// Advisory risk level for a command. Ordered: a merged verdict keeps the stricter level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Risk {
    Allow,
    Ask,
    Deny,
}

/// Advisory classification result for one command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Verdict {
    pub risk: Risk,
    pub reasons: Vec<String>,
}

impl Verdict {
    pub fn allow() -> Verdict {
        Verdict { risk: Risk::Allow, reasons: Vec::new() }
    }

    pub fn new(risk: Risk, reasons: impl IntoIterator<Item = impl Into<String>>) -> Verdict {
        Verdict { risk, reasons: reasons.into_iter().map(Into::into).collect() }
    }

    pub fn json(&self) -> Value {
        json!({ "risk": self.risk, "reasons": self.reasons })
    }

    /// The stricter of two verdicts, with both sets of reasons.
    pub fn merge(mut self, other: Verdict) -> Verdict {
        self.risk = self.risk.max(other.risk);
        self.reasons.extend(other.reasons);
        self
    }
}

/// Classifies a shell command for advisory inspection (`kai_command_guard`).
pub trait Classify: Send + Sync {
    fn classify(&self, command: &str, cwd: Option<&Path>) -> Verdict;

    fn classify_env(&self, _env: &HashMap<String, String>) -> Verdict {
        Verdict::allow()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn risk_orders_allow_below_ask_below_deny() {
        assert!(Risk::Allow < Risk::Ask);
        assert!(Risk::Ask < Risk::Deny);
    }

    #[test]
    fn merging_keeps_the_stricter_and_every_reason() {
        let a = Verdict::new(Risk::Ask, ["writes outside the workspace"]);
        let b = Verdict::new(Risk::Deny, ["rm -rf /"]);
        assert_eq!(a.clone().merge(b.clone()), Verdict::new(Risk::Deny, ["writes outside the workspace", "rm -rf /"]));
        assert_eq!(b.merge(a), Verdict::new(Risk::Deny, ["rm -rf /", "writes outside the workspace"]));
    }

    #[test]
    fn a_verdict_serializes_as_it_is_reported() {
        let v = Verdict::new(Risk::Ask, ["git push"]);
        assert_eq!(v.json(), json!({ "risk": "ask", "reasons": ["git push"] }));
    }
}
