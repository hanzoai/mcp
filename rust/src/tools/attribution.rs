//! Attribution is a declaration, never a model attestation or an authorization.
use serde_json::{json, Value};
use std::path::Path;

fn valid_label(label: &str) -> bool {
    !label.is_empty()
        && label.len() <= 128
        && label
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-:/@+".contains(&b))
}

fn is_sentinel(s: &str) -> bool {
    let t = s.trim();
    t.is_empty()
        || t.eq_ignore_ascii_case("unknown")
        || t.eq_ignore_ascii_case("unattributed")
        || t.eq_ignore_ascii_case("none")
        || t.eq_ignore_ascii_case("null")
        || t.eq_ignore_ascii_case("default")
}

/// Sanitized short local hostname (strips `.local`/domain suffix, lowercase).
pub(crate) fn detect_hostname() -> Option<String> {
    #[cfg(unix)]
    let raw = {
        let mut buf = [0u8; 256];
        let rc = unsafe {
            nix::libc::gethostname(buf.as_mut_ptr() as *mut nix::libc::c_char, buf.len())
        };
        if rc == 0 {
            let len = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
            String::from_utf8(buf[..len].to_vec()).ok()
        } else {
            None
        }
        .or_else(|| std::env::var("HOSTNAME").ok())
    };
    #[cfg(not(unix))]
    let raw = std::env::var("COMPUTERNAME")
        .ok()
        .or_else(|| std::env::var("HOSTNAME").ok());

    let raw = raw?;
    sanitize_host(&raw)
}

pub(super) fn sanitize_host(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let short = trimmed.split('.').next().unwrap_or(trimmed).trim();
    let cleaned: String = short
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .to_string();
    if cleaned.is_empty() || is_sentinel(&cleaned) {
        None
    } else {
        Some(cleaned)
    }
}

/// Canonicalizes an agent harness or MCP `clientInfo` string (e.g. `antigravity-client@v1.0.0`,
/// `claude-code@1.0.24`, `codex-cli`, `hanzo-dev`) to its canonical lowercase harness name.
pub(super) fn canonicalize_harness(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if is_sentinel(trimmed) {
        return None;
    }
    let base = trimmed.split('@').next().unwrap_or(trimmed).trim();
    let lower = base.to_ascii_lowercase();
    if is_sentinel(&lower) || lower == "hanzo-mcp" || lower == "mcp" {
        return None;
    }
    let mapped = match lower.as_str() {
        "claude" | "claude-code" | "claude_code" | "claudecode" | "claude-cli"
        | "claude-code-cli" => "claude-code",
        "codex" | "codex-cli" | "codex_cli" | "openai-codex" | "codex-mcp" => "codex",
        "antigravity" | "antigravity-client" | "antigravity_client" | "agy" | "agy-cli" => {
            "antigravity"
        }
        "hanzo-dev" | "hanzo_dev" | "hanzo-code" | "hanzo-cli" | "hanzo" => "hanzo-dev",
        "cursor" | "cursor-vscode" => "cursor",
        "windsurf" | "codeium-windsurf" => "windsurf",
        "aider" => "aider",
        "opencode" => "opencode",
        "gemini-cli" | "gemini_cli" => "gemini-cli",
        "gen" | "hanzo-gen" => "gen",
        other if other.starts_with("claude-code") || other.starts_with("claude_code") => {
            "claude-code"
        }
        other if other.starts_with("antigravity") => "antigravity",
        other if other.starts_with("codex") => "codex",
        other if other.starts_with("hanzo-dev") || other.starts_with("hanzo_dev") => "hanzo-dev",
        other => {
            if valid_label(other) {
                return Some(other.to_string());
            }
            return None;
        }
    };
    Some(mapped.to_string())
}

/// Canonicalizes a model identifier so runs never land as `unattributed` due to
/// harmless formatting variations (`models/` prefix, whitespace, `[1m]` context tags).
pub(super) fn canonicalize_model(raw: &str) -> Option<String> {
    let mut s = raw.trim();
    if is_sentinel(s) {
        return None;
    }
    if let Some(rest) = s
        .strip_prefix("models/")
        .or_else(|| s.strip_prefix("MODELS/"))
    {
        s = rest.trim();
    }
    if let Some((head, _)) = s.split_once('[') {
        s = head.trim();
    }
    let normalized: String = s
        .split_whitespace()
        .collect::<Vec<_>>()
        .join("-")
        .to_ascii_lowercase();
    if is_sentinel(&normalized) || !valid_label(&normalized) {
        return None;
    }
    Some(normalized)
}

/// Infers harness from ambient session environment markers when no explicit harness or
/// MCP `clientInfo` is present.
pub(super) fn detect_harness_from_session_env() -> Option<String> {
    if std::env::var_os("CLAUDECODE").is_some()
        || std::env::var_os("CLAUDE_CODE_ENTRYPOINT").is_some()
    {
        return Some("claude-code".to_string());
    }
    if std::env::var_os("CODEX_THREAD_ID").is_some()
        || std::env::var_os("CODEX_SANDBOX").is_some()
        || std::env::var_os("CODEX_CI").is_some()
    {
        return Some("codex".to_string());
    }
    if std::env::var_os("ANTIGRAVITY_AGENT").is_some()
        || std::env::var_os("ANTIGRAVITY_SESSION_ID").is_some()
    {
        return Some("antigravity".to_string());
    }
    if std::env::var_os("HANZO_DEV_SESSION").is_some() {
        return Some("hanzo-dev".to_string());
    }
    None
}

/// Harness-scoped environment variables for model detection.
pub(super) fn detect_model_from_harness_env(harness: &str) -> Option<String> {
    let vars: &[&str] = match harness {
        "claude-code" => &["ANTHROPIC_MODEL", "CLAUDE_MODEL"],
        "codex" => &["CODEX_MODEL", "OPENAI_MODEL"],
        "antigravity" | "gemini-cli" => &["ANTIGRAVITY_MODEL", "GEMINI_MODEL"],
        "hanzo-dev" | "gen" => &["HANZO_MODEL", "HANZO_DEV_MODEL"],
        _ => &[],
    };
    for name in vars {
        if let Ok(val) = std::env::var(name) {
            if let Some(m) = canonicalize_model(&val) {
                return Some(m);
            }
        }
    }
    None
}

/// Reads the default configured model ONLY from the config file matching `harness`.
/// Strictly reads only the `model` key — never touches tokens, API keys, or secrets.
pub(super) fn detect_model_from_local_config(
    harness: &str,
    home_dir: Option<&Path>,
) -> Option<String> {
    let home = home_dir?;
    match harness {
        "claude-code" => {
            let text = std::fs::read_to_string(home.join(".claude/settings.json")).ok()?;
            let val: Value = serde_json::from_str(&text).ok()?;
            val.get("model")
                .and_then(Value::as_str)
                .and_then(canonicalize_model)
        }
        "codex" => {
            let text = std::fs::read_to_string(home.join(".codex/config.toml")).ok()?;
            let val: toml::Value = toml::from_str(&text).ok()?;
            val.get("model")
                .and_then(toml::Value::as_str)
                .and_then(canonicalize_model)
        }
        "hanzo-dev" | "gen" => {
            for rel in [".hanzo/dev.toml", ".hanzo/config.toml"] {
                if let Ok(text) = std::fs::read_to_string(home.join(rel)) {
                    if let Ok(val) = toml::from_str::<toml::Value>(&text) {
                        let m = val.get("model").and_then(toml::Value::as_str).or_else(|| {
                            val.get("dev")
                                .and_then(|d| d.get("model"))
                                .and_then(toml::Value::as_str)
                        });
                        if let Some(canon) = m.and_then(canonicalize_model) {
                            return Some(canon);
                        }
                    }
                }
            }
            None
        }
        "antigravity" | "gemini-cli" => {
            for rel in [".gemini/antigravity/settings.json", ".gemini/settings.json"] {
                if let Ok(text) = std::fs::read_to_string(home.join(rel)) {
                    if let Ok(val) = serde_json::from_str::<Value>(&text) {
                        if let Some(canon) = val
                            .get("model")
                            .and_then(Value::as_str)
                            .and_then(canonicalize_model)
                        {
                            return Some(canon);
                        }
                    }
                }
            }
            None
        }
        _ => None,
    }
}

/// Group the runs of one study and benchmark by the scientist that declared them.
/// Declarations are not attestations, and an incomplete one is never pooled.
pub(super) fn report(body: &Value, study: &str, benchmark: &str) -> Result<Value, String> {
    let rows = match &body["data"] {
        Value::Array(v) => v.as_slice(),
        Value::Null if body["total"] == 0 => &[],
        _ => return Err("missing runs".into()),
    };
    if body["total"].as_u64() != Some(rows.len() as u64) {
        return Err("incomplete runs page".into());
    }
    let mut groups = std::collections::BTreeMap::<String, Value>::new();
    let mut missing = vec![];
    for row in rows
        .iter()
        .filter(|r| r["study"] == study && r["benchmark"] == benchmark)
    {
        let who: Value = serde_json::from_str(row["by"].as_str().unwrap_or("")).unwrap_or_default();
        let mut key = json!({});
        // Legacy runs can be reviewed but must not be pooled with declared efforts.
        key["reasoning_effort"] = json!(who["reasoning_effort"].as_str().unwrap_or("unknown"));
        let mut incomplete = who["schema"] != "scientist/v1";
        for field in [
            "agent_id",
            "model",
            "model_revision",
            "harness",
            "harness_revision",
            "mcp_version",
            "protocol",
            "trial",
        ] {
            incomplete |= who[field]
                .as_str()
                .is_none_or(|s| s.trim().is_empty() || s.eq_ignore_ascii_case("unknown"));
            key[field] = who[field].clone();
        }
        if incomplete {
            missing.push(row["id"].clone());
            continue;
        }
        for field in [
            "study",
            "benchmark",
            "project",
            "split",
            "system",
            "version",
            "candidate",
            "dataset_digest",
            "prompt_digest",
        ] {
            key[field] = row[field].clone();
        }
        let group = groups
            .entry(key.to_string())
            .or_insert_with(|| json!({"key":key,"attempts":[]}));
        group["attempts"].as_array_mut().unwrap().push(json!({"id":row["id"],"attempt":who["attempt"],"completion":row["completion"],"measures":row["measures"],"worker":who["worker"]}));
    }
    Ok(
        json!({"scope":"observed_only","identity":"declared","ranking":false,"groups":groups.into_values().collect::<Vec<_>>(),"unattributed_run_ids":missing}),
    )
}

#[test]
fn retries_and_unknowns() {
    let mut who = json!({"schema":"scientist/v1","agent_id":"a","model":"m","model_revision":"1","harness":"h","harness_revision":"2","mcp_version":"3","protocol":"p","trial":"t"});
    let row = |id: u32, w: &Value| json!({"study":"s","benchmark":"b","id":id,"by":w.to_string()});
    let a = row(1, &who);
    who["attempt"] = json!(2);
    let b = row(2, &who);
    who["harness_revision"] = json!("3");
    let c = row(3, &who);
    who["model"] = json!("unknown");
    let d = row(4, &who);
    let mut page = json!({"total":4,"data":[a,b,c,d]});
    let r = report(&page, "s", "b").unwrap();
    assert_eq!(r["groups"].as_array().unwrap().len(), 2);
    assert_eq!(r["groups"][0]["attempts"].as_array().unwrap().len(), 2);
    assert_eq!(r["unattributed_run_ids"], json!([4]));
    page["total"] = json!(5);
    assert!(report(&page, "s", "b").is_err());
}
