//! Attribution is a declaration, never a model attestation or an authorization.
use serde_json::{json, Map, Value};
use std::path::Path;

#[path = "research_registration.rs"]
pub(super) mod registration;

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
pub(super) fn detect_hostname() -> Option<String> {
    #[cfg(unix)]
    let raw = {
        let mut buf = [0u8; 256];
        let rc = unsafe { nix::libc::gethostname(buf.as_mut_ptr() as *mut nix::libc::c_char, buf.len()) };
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

/// Extracts the `@version` revision suffix from an MCP `clientInfo` string if present and valid.
pub(super) fn extract_client_revision(client_info: &str) -> Option<String> {
    let (_, ver) = client_info.trim().split_once('@')?;
    let v = ver.trim();
    if !is_sentinel(v) && valid_label(v) {
        Some(v.to_string())
    } else {
        None
    }
}

/// Canonicalizes a model identifier so runs never land as `unattributed` due to
/// harmless formatting variations (`models/` prefix, whitespace, `[1m]` context tags).
pub(super) fn canonicalize_model(raw: &str) -> Option<String> {
    let mut s = raw.trim();
    if is_sentinel(s) {
        return None;
    }
    if let Some(rest) = s.strip_prefix("models/").or_else(|| s.strip_prefix("MODELS/")) {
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
                        let m = val
                            .get("model")
                            .and_then(toml::Value::as_str)
                            .or_else(|| {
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

/// Reads optional reasoning effort from matching local harness config (`codex` / `claude-code`).
pub(super) fn detect_reasoning_effort_from_local_config(
    harness: &str,
    home_dir: Option<&Path>,
) -> Option<String> {
    let home = home_dir?;
    match harness {
        "codex" => {
            let text = std::fs::read_to_string(home.join(".codex/config.toml")).ok()?;
            let val: toml::Value = toml::from_str(&text).ok()?;
            val.get("model_reasoning_effort")
                .and_then(toml::Value::as_str)
                .map(str::trim)
                .filter(|s| !is_sentinel(s) && valid_label(s))
                .map(str::to_ascii_lowercase)
        }
        "claude-code" => {
            let text = std::fs::read_to_string(home.join(".claude/settings.json")).ok()?;
            let val: Value = serde_json::from_str(&text).ok()?;
            val.get("effortLevel")
                .or_else(|| val.get("reasoningEffort"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !is_sentinel(s) && valid_label(s))
                .map(str::to_ascii_lowercase)
        }
        _ => None,
    }
}

fn identity(raw: Option<&Value>) -> Result<Value, String> {
    if raw.is_some_and(|v| !v.is_object()) {
        return Err("scientist must be an object".into());
    }
    let mut out = json!({"schema":"scientist/v1","source":"declared","mcp_version":env!("CARGO_PKG_VERSION")});
    for key in [
        "agent_id",
        "model",
        "model_revision",
        "reasoning_effort",
        "harness",
        "harness_revision",
        "protocol",
        "trial",
    ] {
        let configured =
            std::env::var(format!("HANZO_SCIENTIST_{}", key.to_ascii_uppercase())).ok();
        let label = match raw.and_then(|v| v.get(key)) {
            Some(value) => value
                .as_str()
                .ok_or_else(|| format!("invalid scientist.{key}"))?,
            None => configured.as_deref().unwrap_or("unknown"),
        }
        .trim();
        if !valid_label(label) {
            return Err(format!("invalid scientist.{key}"));
        }
        out[key] = json!(label);
    }
    if let Some(host_val) = raw.and_then(|v| v.get("host")) {
        let host = host_val
            .as_str()
            .ok_or_else(|| "invalid scientist.host".to_string())?
            .trim();
        if !valid_label(host) {
            return Err("invalid scientist.host".into());
        }
        out["host"] = json!(host);
    } else if let Ok(env_host) = std::env::var("HANZO_SCIENTIST_HOST") {
        let host = env_host.trim();
        if !host.is_empty() {
            if !valid_label(host) {
                return Err("invalid scientist.host".into());
            }
            out["host"] = json!(host);
        }
    }
    Ok(out)
}

fn declared_identity(raw: Option<&Value>, row: &mut Map<String, Value>) -> Result<Value, String> {
    let mut who = raw.cloned().unwrap_or_else(|| json!({}));
    if let Some(obj) = who.as_object_mut() {
        for (key, source) in [
            ("model", "agent_model"),
            ("harness", "agent_harness"),
            ("host", "agent_host"),
        ] {
            if let Some(value) = row.get(source).and_then(Value::as_str) {
                if !is_sentinel(value) {
                    obj.entry(key).or_insert_with(|| json!(value));
                }
            }
        }
        if !obj.contains_key("harness_revision") {
            if let Some(rev) = row
                .get("mcp_client")
                .and_then(Value::as_str)
                .and_then(extract_client_revision)
            {
                obj.insert("harness_revision".into(), json!(rev));
            }
        }
        if !obj.contains_key("agent_id") {
            let harness = obj
                .get("harness")
                .and_then(Value::as_str)
                .filter(|s| !is_sentinel(s))
                .map(str::to_string);
            let host = obj
                .get("host")
                .and_then(Value::as_str)
                .filter(|s| !is_sentinel(s))
                .map(str::to_string);
            if let Some(h) = harness {
                let aid = match host {
                    Some(ho) => format!("{h}@{ho}"),
                    None => h,
                };
                if valid_label(&aid) {
                    obj.insert("agent_id".into(), json!(aid));
                }
            }
        }
    }
    let identity = identity(Some(&who))?;
    // Keep cloud correlation and the scientist receipt consistent on mixed batches.
    for (field, flat) in [
        ("model", "agent_model"),
        ("harness", "agent_harness"),
        ("host", "agent_host"),
    ] {
        if let Some(v) = identity.get(field).filter(|v| !v.is_null()) {
            if v != "unknown" || row.contains_key(flat) {
                row.insert(flat.into(), v.clone());
            }
        }
    }
    Ok(identity)
}

pub(super) fn prepare_job(
    input: &mut Map<String, Value>,
    kind: &str,
    who: Option<&Value>,
) -> Result<(), String> {
    if kind == "hanzod.run" {
        let n = input
            .get("memory_gb")
            .and_then(Value::as_f64)
            .filter(|v| *v >= 1. && *v <= u32::MAX as f64 && v.fract() == 0.)
            .ok_or("hanzod.run requires memory_gb in whole GiB")?;
        input.insert("memory_gb".into(), json!(n as u64));
    }
    let inline = input.remove("scientist");
    let metadata = declared_identity(who.or(inline.as_ref()), input)?;
    input.insert("scientist".into(), metadata);
    Ok(())
}

pub(super) fn record(
    endpoint: &str,
    mut body: Value,
    who: Option<&Value>,
    defaults: &Map<String, Value>,
) -> Result<Value, String> {
    let key = endpoint.rsplit('/').next().unwrap_or_default();
    if !body.is_object() {
        return Err("expected an object or an envelope".into());
    }
    if body.get(key).is_none() {
        if body
            .get("id")
            .and_then(Value::as_str)
            .is_none_or(|id| id.trim().is_empty())
        {
            return Err(format!("expected id or {key}"));
        }
        body = json!({(key):[body]});
    }
    if key == "runs" && body.as_object().is_none_or(|o| o.len() != 1) {
        return Err("Only runs belongs in the run registration envelope".into());
    }
    let rows = body[key]
        .as_array_mut()
        .filter(|rows| !rows.is_empty() && (key != "runs" || rows.len() <= 20_000))
        .ok_or("empty or invalid envelope")?;
    if key == "runs" && rows.len() != 1 && rows.iter().any(|r| r.get("assignment").is_some()) {
        return Err("Register one assigned run at a time".into());
    }
    for value in rows {
        let row = value.as_object_mut().ok_or("invalid row")?;
        if key == "runs" {
            registration::project(row, who, defaults)?;
        }
    }
    Ok(body)
}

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
    let mut declarations = vec![];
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
            if let Some(identity) = registration::declared(row) {
                declarations.push(json!({"run_id":row["id"],"scientist":identity}));
                continue;
            }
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
        json!({"scope":"observed_only","identity":"declared","ranking":false,"groups":groups.into_values().collect::<Vec<_>>(),"unattributed_run_ids":missing,"partial_declarations":declarations}),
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn raw_study_and_wrapped_replay_match() {
        let study = json!({"id":"trial"});
        let req = record("/v1/research/studies", study.clone(), None, &Map::new()).unwrap();
        assert_eq!(req, json!({"studies":[study]}));
        assert_eq!(
            record("/v1/research/studies", req.clone(), None, &Map::new()).unwrap(),
            req
        );
        assert!(record("/v1/research/runs", json!({"runs":[]}), None, &Map::new()).is_err());
    }
    #[test]
    fn scientists_are_distinct_from_subjects() {
        let args = json!({"runs":[{"id":"a","benchmark":"task","system":"zen7","scientist":{"model":"fable-5.2"}},{"id":"b","benchmark":"task","system":"zen7","scientist":{"model":"gpt6.3-astra"}}]});
        let req = record("/v1/research/runs", args, None, &Map::new()).unwrap();
        for (i, name) in ["fable-5.2", "gpt6.3-astra"].iter().enumerate() {
            let row = &req["runs"][i];
            assert_eq!(row["system"], "zen7");
            assert!(row.get("by").is_none());
            let meta=&row["scientist"];
            assert_eq!(meta["model"], *name);
            assert_eq!(row["agent_model"], *name);
            assert_eq!(meta.as_object().unwrap().len(), 1);
        }
        assert_eq!(record("/v1/research/runs", req.clone(), None, &Map::new()).unwrap(), req);
    }
    #[test]
    fn effort_splits_otherwise_identical_attempts() {
        // Read-only legacy reports can carry complete scientist/v1 provenance.
        let mut actor = json!({"schema":"scientist/v1","agent_id":"science","model":"m","harness":"h","mcp_version":"1","model_revision":"1","harness_revision":"2","protocol":"p","trial":"t"});
        let mut rows = Vec::new();
        for effort in ["high", "low"] {
            actor["reasoning_effort"] = json!(effort);
            rows.push(json!({"id":effort,"study":"s","benchmark":"b","by":actor.to_string()}));
        }
        rows.push(json!({"id":"typed","study":"s","benchmark":"b","scientist":{"model":"m","harness":"h"}}));
        let result = report(&json!({"total":3,"data":rows}), "s", "b").unwrap();
        assert_eq!(result["partial_declarations"][0]["run_id"], "typed");
        assert_eq!(result["groups"].as_array().unwrap().len(), 2);
        assert_eq!(result["groups"][0]["key"]["model"], "m");
    }
    #[test]
    fn jobs_match_worker_contract() {
        let mut job = Map::new();
        assert!(prepare_job(&mut job, "hanzod.run", None).is_err());
        job.insert("memory_gb".into(), json!(1.5));
        assert!(prepare_job(&mut job, "hanzod.run", None).is_err());
        job.insert("memory_gb".into(), json!(2.0));
        let who =
            json!({"agent_id":"codex","model":"unknown","harness":"gen","unknown_field":"discard"});
        prepare_job(&mut job, "hanzod.run", Some(&who)).unwrap();
        assert_eq!(job["memory_gb"].as_u64(), Some(2));
        assert_eq!(job["scientist"]["model"], "unknown");
        assert!(job["scientist"].get("unknown_field").is_none());
        assert!(identity(Some(&json!({"model":"bad\ninput"}))).is_err());
    }

    #[test]
    fn harness_and_model_canonicalization() {
        assert_eq!(
            canonicalize_harness("antigravity-client@v1.0.0").as_deref(),
            Some("antigravity")
        );
        assert_eq!(
            canonicalize_harness("claude-code@1.0.24").as_deref(),
            Some("claude-code")
        );
        assert_eq!(
            canonicalize_harness("codex-cli@0.180.0").as_deref(),
            Some("codex")
        );
        assert_eq!(
            canonicalize_harness("hanzo-dev@8.6.4").as_deref(),
            Some("hanzo-dev")
        );
        assert_eq!(canonicalize_harness("hanzo-mcp@1.1.45"), None);
        assert_eq!(canonicalize_harness("unattributed"), None);
        assert_eq!(canonicalize_harness("unknown"), None);

        assert_eq!(
            extract_client_revision("antigravity-client@v1.0.0").as_deref(),
            Some("v1.0.0")
        );
        assert_eq!(extract_client_revision("codex"), None);

        assert_eq!(
            canonicalize_model("models/Gemini-2.5-Pro").as_deref(),
            Some("gemini-2.5-pro")
        );
        assert_eq!(
            canonicalize_model("claude-opus-4-6[1m]").as_deref(),
            Some("claude-opus-4-6")
        );
        assert_eq!(
            canonicalize_model("gpt-6.2-astra").as_deref(),
            Some("gpt-6.2-astra")
        );
        assert_eq!(canonicalize_model("fable").as_deref(), Some("fable"));
        assert_eq!(canonicalize_model("unattributed"), None);
        assert_eq!(canonicalize_model("unknown"), None);
        assert_eq!(sanitize_host("ra.local").as_deref(), Some("ra"));
        assert_eq!(sanitize_host("DGX.hanzo.zt").as_deref(), Some("dgx"));
    }

    #[test]
    fn local_config_model_detection_is_strictly_harness_scoped() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join(".claude")).unwrap();
        std::fs::create_dir_all(tmp.path().join(".codex")).unwrap();
        std::fs::write(
            tmp.path().join(".claude/settings.json"),
            r#"{"model":"claude-opus-4-6[1m]","effortLevel":"high"}"#,
        )
        .unwrap();
        std::fs::write(
            tmp.path().join(".codex/config.toml"),
            "model = \"gpt-6.2-astra\"\nmodel_reasoning_effort = \"low\"\n",
        )
        .unwrap();

        assert_eq!(
            detect_model_from_local_config("claude-code", Some(tmp.path())).as_deref(),
            Some("claude-opus-4-6")
        );
        assert_eq!(
            detect_reasoning_effort_from_local_config("claude-code", Some(tmp.path())).as_deref(),
            Some("high")
        );
        assert_eq!(
            detect_model_from_local_config("codex", Some(tmp.path())).as_deref(),
            Some("gpt-6.2-astra")
        );
        assert_eq!(
            detect_reasoning_effort_from_local_config("codex", Some(tmp.path())).as_deref(),
            Some("low")
        );
        // Antigravity must never borrow claude or codex configs.
        assert_eq!(
            detect_model_from_local_config("antigravity", Some(tmp.path())),
            None
        );
    }

    #[test]
    fn declared_identity_derives_agent_id_host_and_revision() {
        let mut row = Map::new();
        row.insert("agent_harness".into(), json!("claude-code"));
        row.insert("agent_model".into(), json!("claude-opus-4-6"));
        row.insert("agent_host".into(), json!("ra"));
        row.insert("mcp_client".into(), json!("claude-code@1.0.24"));
        let id = declared_identity(None, &mut row).unwrap();
        assert_eq!(id["harness"], "claude-code");
        assert_eq!(id["model"], "claude-opus-4-6");
        assert_eq!(id["host"], "ra");
        assert_eq!(id["harness_revision"], "1.0.24");
        assert_eq!(id["agent_id"], "claude-code@ra");
    }
}
