//! First-class Hanzo Model Zoo MCP tool (`zoo`, HIP-0300).
//!
//! Mirrors `src/tools/zoo.ts` 1-to-1 across all 10 AI species (`zen` 1-8, `kai`,
//! `enso`, `sekai`, `jin`, `satori`, `zoo`, `search`, `guard`, `agents`) over
//! `/v1/zoo/*`:
//!
//!   overview          GET  /v1/zoo/overview
//!   families          GET  /v1/zoo/families
//!   family            GET  /v1/zoo/families/:family
//!   generation        GET  /v1/zoo/families/:family/generations/:gen
//!   update_generation PUT  /v1/zoo/families/:family/generations/:gen
//!   post_update       POST /v1/zoo/families/:family/generations/:gen/updates
//!   claim             POST /v1/zoo/families/:family/generations/:gen/claim
//!   renew             POST /v1/zoo/families/:family/generations/:gen/renew
//!   release           POST /v1/zoo/families/:family/generations/:gen/release
//!   release_index     GET  /v1/zoo/release-index
//!   audit             POST /v1/zoo/families/:family/generations/:gen/audits
//!   confirm           POST /v1/zoo/families/:family/generations/:gen/confirm
//!   updates           GET  /v1/zoo/updates
//!   models            GET  /v1/zoo/models
//!   model             GET  /v1/zoo/models/:id
//!   runs              GET  /v1/zoo/runs
//!   datasets          GET  /v1/zoo/datasets
//!   commons           GET  /v1/zoo/commons or /v1/zoo/commons/:id
//!   memory_banks      GET  /v1/zoo/memory-banks or /v1/zoo/memory-banks/:id
//!   federated         GET  /v1/zoo/federated
//!   chain             GET  /v1/zoo/chain
//!   health            GET  /v1/zoo/health
//!   dashboard_url     local { dashboard_url, realtime: { protocol: "zap", endpoint, ws_endpoint, subjects: { public, private } } }

use anyhow::Result;
use async_trait::async_trait;
use reqwest::Method;
use serde_json::{json, Map, Value};

use super::zoo_schema::{zoo_schema, ZOO_DESCRIPTION};
use super::{envelope_err, envelope_ok};
use crate::hanzo_api::{self, HanzoApi, NO_KEY};
use crate::{MCPTool, ToolResult};

pub use super::zoo_schema::{ZOO_ACTIONS, ZOO_SPECIES};

const DEFAULT_ZOO_ORG: &str = "hanzo";

fn http_to_ws_base(base: &str) -> String {
    if base
        .get(..8)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("https://"))
    {
        format!("wss://{}", &base[8..])
    } else if base
        .get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("http://"))
    {
        format!("ws://{}", &base[7..])
    } else {
        base.to_string()
    }
}

fn encode_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn validate_segment(raw: &str, field: &str) -> std::result::Result<String, String> {
    let s = raw.trim();
    if s.is_empty() {
        return Err(format!("{field} required"));
    }
    if s.len() > 256
        || s.contains('/')
        || s.contains('\\')
        || s.contains('?')
        || s.contains('#')
        || s.contains("..")
        || s.chars().any(char::is_whitespace)
    {
        return Err(format!("invalid {field} {raw:?}"));
    }
    Ok(encode_segment(s))
}

fn validate_org(raw: &str) -> std::result::Result<String, String> {
    let org = raw.trim();
    if org.is_empty() {
        return Err("org cannot be empty".into());
    }
    if org.len() > 128
        || !org
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
    {
        return Err(format!(
            "invalid org slug {raw:?}: use letters, digits, '.', '_', or '-'"
        ));
    }
    Ok(org.to_string())
}

fn join_url(base: &str, path: &str) -> String {
    format!(
        "{}/{}",
        base.trim_end_matches('/'),
        path.trim_start_matches('/')
    )
}

fn str_param<'a>(params: &'a Value, keys: &[&str]) -> Option<&'a str> {
    for k in keys {
        if let Some(s) = params
            .get(*k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(s);
        }
    }
    None
}

fn copy_str_fields(params: &Value, body: &mut Map<String, Value>, fields: &[&str]) {
    for field in fields {
        if let Some(s) = str_param(params, &[field]) {
            body.insert((*field).into(), json!(s));
        }
    }
}

fn opt_bool(params: &Value, key: &str) -> std::result::Result<Option<bool>, String> {
    let Some(v) = params.get(key) else {
        return Ok(None);
    };
    if v.is_null() {
        return Ok(None);
    }
    if let Some(b) = v.as_bool() {
        return Ok(Some(b));
    }
    if let Some(s) = v.as_str() {
        match s.trim().to_ascii_lowercase().as_str() {
            "true" | "1" => return Ok(Some(true)),
            "false" | "0" => return Ok(Some(false)),
            _ => {}
        }
    }
    Err(format!("{key} must be a boolean"))
}

fn opt_u64(params: &Value, key: &str) -> std::result::Result<Option<u64>, String> {
    let Some(v) = params.get(key) else {
        return Ok(None);
    };
    if v.is_null() {
        return Ok(None);
    }
    if let Some(n) = v.as_u64() {
        return Ok(Some(n));
    }
    if let Some(s) = v.as_str() {
        let t = s.trim();
        if t.is_empty() {
            return Ok(None);
        }
        if let Ok(n) = t.parse::<u64>() {
            return Ok(Some(n));
        }
    }
    Err(format!("{key} must be a non-negative integer"))
}

fn opt_f64(params: &Value, key: &str) -> std::result::Result<Option<f64>, String> {
    let Some(v) = params.get(key) else {
        return Ok(None);
    };
    if v.is_null() {
        return Ok(None);
    }
    if let Some(n) = v.as_f64() {
        if n.is_finite() && n >= 0.0 {
            return Ok(Some(n));
        }
    } else if let Some(s) = v.as_str() {
        let t = s.trim();
        if t.is_empty() {
            return Ok(None);
        }
        if let Ok(n) = t.parse::<f64>() {
            if n.is_finite() && n >= 0.0 {
                return Ok(Some(n));
            }
        }
    }
    Err(format!("{key} must be a non-negative number"))
}

fn opt_fencing_token(params: &Value) -> std::result::Result<Option<Value>, String> {
    let Some(v) = params.get("fencing_token") else {
        return Ok(None);
    };
    if v.is_null() {
        return Ok(None);
    }
    if let Some(n) = v.as_u64() {
        return Ok(Some(json!(n)));
    }
    if let Some(s) = v.as_str() {
        let t = s.trim();
        if t.is_empty() {
            return Ok(None);
        }
        return Ok(Some(json!(t)));
    }
    Err("fencing_token must be a non-negative integer or non-empty string".into())
}

fn resolve_family_gen(params: &Value) -> std::result::Result<(String, String), String> {
    let fam_raw = str_param(params, &["family", "species"]).unwrap_or("");
    let gen_raw = str_param(params, &["generation", "gen"]).unwrap_or("");
    let fam = validate_segment(fam_raw, "family")?;
    let gen = validate_segment(gen_raw, "generation")?;
    Ok((fam, gen))
}

fn extract_error_message(body: &Value, raw_text: &str) -> String {
    for candidate in [
        &body["error"]["message"],
        &body["message"],
        &body["msg"],
        &body["error"],
    ] {
        if let Some(s) = candidate.as_str().filter(|s| !s.is_empty()) {
            return s.to_string();
        }
    }
    let trimmed = raw_text.trim();
    if trimmed.is_empty() {
        "request failed".into()
    } else {
        trimmed.chars().take(240).collect()
    }
}

fn push_scope_query(
    query: &mut Vec<(&'static str, String)>,
    explicit_org: Option<&str>,
    include_private: Option<bool>,
) {
    if let Some(o) = explicit_org {
        query.push(("org", o.to_string()));
    }
    if let Some(p) = include_private {
        query.push(("include_private", p.to_string()));
    }
}

fn build_update_generation(
    params: &Value,
    explicit_org: Option<&str>,
) -> std::result::Result<(Method, String, Option<Value>), String> {
    let (fam, gen) = resolve_family_gen(params)?;
    let mut body = Map::new();
    if let Some(o) = explicit_org {
        body.insert("org".into(), json!(o));
    }
    for field in ["stage", "summary", "owner", "visibility", "gate_program", "notes"] {
        if let Some(v) = params.get(field) {
            if !v.is_null() {
                let s = v
                    .as_str()
                    .ok_or_else(|| format!("{field} must be a string"))?;
                body.insert(field.into(), json!(s));
            }
        }
    }
    if let Some(v) = params.get("holder") {
        if !v.is_null() {
            let s = v
                .as_str()
                .ok_or_else(|| "holder must be a string".to_string())?
                .trim();
            if !s.is_empty() {
                body.insert("holder".into(), json!(s));
            }
        }
    }
    if let Some(tok) = opt_fencing_token(params)? {
        body.insert("fencing_token".into(), tok);
    }
    for field in ["bf16_gates_passed", "quant_gates_passed", "gate_total"] {
        if let Some(n) = opt_u64(params, field)? {
            body.insert(field.into(), json!(n));
        }
    }
    if let Some(b) = opt_bool(params, "sha256_verified")? {
        body.insert("sha256_verified".into(), json!(b));
    }
    if let Some(v) = params.get("blockers") {
        if !v.is_null() {
            let arr = v
                .as_array()
                .ok_or_else(|| "blockers must be an array of strings".to_string())?;
            if !arr.iter().all(Value::is_string) {
                return Err("blockers must be an array of strings".into());
            }
            body.insert("blockers".into(), Value::Array(arr.clone()));
        }
    }
    if let Some(v) = params.get("formats") {
        if !v.is_null() {
            if !v.is_array() && !v.is_object() {
                return Err("formats must be an array or object".into());
            }
            body.insert("formats".into(), v.clone());
        }
    }
    if let Some(v) = params.get("links") {
        if !v.is_null() {
            if !v.is_object() {
                return Err("links must be an object".into());
            }
            body.insert("links".into(), v.clone());
        }
    }
    let update_keys = body
        .keys()
        .filter(|k| !matches!(k.as_str(), "org" | "fencing_token" | "holder"))
        .count();
    if update_keys == 0 {
        return Err("update_generation requires at least one updatable field".into());
    }
    Ok((
        Method::PUT,
        format!("/v1/zoo/families/{fam}/generations/{gen}"),
        Some(Value::Object(body)),
    ))
}

fn build_post_update(
    params: &Value,
    explicit_org: Option<&str>,
) -> std::result::Result<(Method, String, Option<Value>), String> {
    let (fam, gen) = resolve_family_gen(params)?;
    let mut body = Map::new();
    if let Some(o) = explicit_org {
        body.insert("org".into(), json!(o));
    }
    copy_str_fields(
        params,
        &mut body,
        &["kind", "title", "body", "commit_sha", "receipt_url", "visibility"],
    );
    if let Some(v) = params.get("metrics") {
        if !v.is_null() {
            if !v.is_object() {
                return Err("metrics must be an object".into());
            }
            body.insert("metrics".into(), v.clone());
        }
    }
    if !body.contains_key("title") && !body.contains_key("body") {
        return Err("post_update requires title or body".into());
    }
    Ok((
        Method::POST,
        format!("/v1/zoo/families/{fam}/generations/{gen}/updates"),
        Some(Value::Object(body)),
    ))
}

fn build_claim(
    params: &Value,
    explicit_org: Option<&str>,
) -> std::result::Result<(Method, String, Option<Value>), String> {
    let (fam, gen) = resolve_family_gen(params)?;
    let mut body = Map::new();
    if let Some(o) = explicit_org {
        body.insert("org".into(), json!(o));
    }
    copy_str_fields(params, &mut body, &["holder", "work", "node", "job_id", "track"]);
    if let Some(ttl) = opt_u64(params, "ttl_seconds")? {
        body.insert("ttl_seconds".into(), json!(ttl));
    }
    if let Some(force) = opt_bool(params, "force")? {
        body.insert("force".into(), json!(force));
    }
    Ok((
        Method::POST,
        format!("/v1/zoo/families/{fam}/generations/{gen}/claim"),
        Some(Value::Object(body)),
    ))
}

fn build_renew(
    params: &Value,
    explicit_org: Option<&str>,
) -> std::result::Result<(Method, String, Option<Value>), String> {
    let (fam, gen) = resolve_family_gen(params)?;
    let tok = opt_fencing_token(params)?.ok_or_else(|| "renew requires fencing_token".to_string())?;
    let mut body = Map::new();
    body.insert("fencing_token".into(), tok);
    if let Some(o) = explicit_org {
        body.insert("org".into(), json!(o));
    }
    copy_str_fields(params, &mut body, &["holder", "work", "job_id", "track"]);
    if let Some(ttl) = opt_u64(params, "ttl_seconds")? {
        body.insert("ttl_seconds".into(), json!(ttl));
    }
    Ok((
        Method::POST,
        format!("/v1/zoo/families/{fam}/generations/{gen}/renew"),
        Some(Value::Object(body)),
    ))
}

fn build_release(
    params: &Value,
    explicit_org: Option<&str>,
) -> std::result::Result<(Method, String, Option<Value>), String> {
    let (fam, gen) = resolve_family_gen(params)?;
    let mut body = Map::new();
    if let Some(o) = explicit_org {
        body.insert("org".into(), json!(o));
    }
    copy_str_fields(params, &mut body, &["holder", "track"]);
    if let Some(tok) = opt_fencing_token(params)? {
        body.insert("fencing_token".into(), tok);
    }
    if let Some(force) = opt_bool(params, "force")? {
        body.insert("force".into(), json!(force));
    }
    Ok((
        Method::POST,
        format!("/v1/zoo/families/{fam}/generations/{gen}/release"),
        Some(Value::Object(body)),
    ))
}

fn build_audit(
    params: &Value,
    explicit_org: Option<&str>,
) -> std::result::Result<(Method, String, Option<Value>), String> {
    let (fam, gen) = resolve_family_gen(params)?;
    let artifact_key =
        str_param(params, &["artifact_key"]).ok_or_else(|| "artifact_key required".to_string())?;
    let weight_sha256 =
        str_param(params, &["weight_sha256"]).ok_or_else(|| "weight_sha256 required".to_string())?;
    let mut body = Map::new();
    body.insert("artifact_key".into(), json!(artifact_key));
    body.insert("weight_sha256".into(), json!(weight_sha256));
    if let Some(o) = explicit_org {
        body.insert("org".into(), json!(o));
    }
    copy_str_fields(
        params,
        &mut body,
        &["format", "hf_repo", "hf_revision", "gate_program", "track"],
    );
    if let Some(b) = opt_bool(params, "hf_sha256_match")? {
        body.insert("hf_sha256_match".into(), json!(b));
    }
    for field in ["gates_passed", "gates_total"] {
        if let Some(n) = opt_u64(params, field)? {
            body.insert(field.into(), json!(n));
        }
    }
    for field in ["decode_tok_s", "ttft_ms", "peak_vram_gib"] {
        if let Some(n) = opt_f64(params, field)? {
            body.insert(field.into(), json!(n));
        }
    }
    if let Some(v) = params.get("checks") {
        if !v.is_null() {
            if !v.is_array() && !v.is_object() {
                return Err("checks must be an array or object".into());
            }
            body.insert("checks".into(), v.clone());
        }
    }
    Ok((
        Method::POST,
        format!("/v1/zoo/families/{fam}/generations/{gen}/audits"),
        Some(Value::Object(body)),
    ))
}

fn build_confirm(
    params: &Value,
    explicit_org: Option<&str>,
) -> std::result::Result<(Method, String, Option<Value>), String> {
    let (fam, gen) = resolve_family_gen(params)?;
    let artifact_key =
        str_param(params, &["artifact_key"]).ok_or_else(|| "artifact_key required".to_string())?;
    let weight_sha256 =
        str_param(params, &["weight_sha256"]).ok_or_else(|| "weight_sha256 required".to_string())?;
    let mut body = Map::new();
    body.insert("artifact_key".into(), json!(artifact_key));
    body.insert("weight_sha256".into(), json!(weight_sha256));
    if let Some(o) = explicit_org {
        body.insert("org".into(), json!(o));
    }
    if let Some(b) = opt_bool(params, "confirmed")? {
        body.insert("confirmed".into(), json!(b));
    }
    copy_str_fields(params, &mut body, &["note"]);
    Ok((
        Method::POST,
        format!("/v1/zoo/families/{fam}/generations/{gen}/confirm"),
        Some(Value::Object(body)),
    ))
}

#[derive(Clone, Debug)]
struct ZooOverride {
    base_url: String,
    token: Option<String>,
    default_org: Option<String>,
}

/// First-class Hanzo Model Zoo MCP tool (`/v1/zoo/*`).
pub struct ZooTool {
    override_cfg: Option<ZooOverride>,
}

impl ZooTool {
    pub fn new() -> Self {
        Self { override_cfg: None }
    }

    /// Construct a `ZooTool` pinned to a specific endpoint/token/org (for deterministic tests).
    pub fn with_endpoint(
        base_url: impl Into<String>,
        token: Option<String>,
        default_org: Option<String>,
    ) -> Self {
        let cleaned = base_url.into().trim().trim_end_matches('/').to_string();
        let cleaned = cleaned
            .strip_suffix("/v1")
            .map(str::to_string)
            .unwrap_or(cleaned);
        Self {
            override_cfg: Some(ZooOverride {
                base_url: cleaned,
                token,
                default_org,
            }),
        }
    }

    pub fn schema() -> Value {
        zoo_schema()
    }

    fn resolve_base_url(&self) -> String {
        if let Some(cfg) = &self.override_cfg {
            cfg.base_url.clone()
        } else {
            HanzoApi::from_env().base_url().to_string()
        }
    }

    fn resolve_realtime_org(&self, params: &Value) -> std::result::Result<String, String> {
        if let Some(raw) = params.get("org").and_then(Value::as_str) {
            if !raw.trim().is_empty() {
                return validate_org(raw);
            }
        }
        let fallback = if let Some(cfg) = &self.override_cfg {
            cfg.default_org.clone()
        } else {
            std::env::var("HANZO_ORG").ok()
        };
        if let Some(raw) = fallback.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
            return validate_org(&raw);
        }
        Ok(DEFAULT_ZOO_ORG.to_string())
    }

    fn resolve_context(
        &self,
        params: &Value,
        require_auth: bool,
    ) -> std::result::Result<(String, Option<String>, Option<String>, Option<String>), (&'static str, String)>
    {
        let explicit_org = match params.get("org").and_then(Value::as_str) {
            Some(raw) if !raw.trim().is_empty() => {
                Some(validate_org(raw).map_err(|e| ("INVALID_ARGS", e))?)
            }
            _ => None,
        };

        let header_org = match &explicit_org {
            Some(o) => Some(o.clone()),
            None => {
                let fallback = self
                    .override_cfg
                    .as_ref()
                    .and_then(|c| c.default_org.clone())
                    .or_else(|| std::env::var("HANZO_ORG").ok())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                match fallback {
                    Some(o) => Some(validate_org(&o).map_err(|e| ("INVALID_ARGS", e))?),
                    None => None,
                }
            }
        };

        if let Some(cfg) = &self.override_cfg {
            let token = cfg
                .token
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            if require_auth && token.is_none() {
                return Err(("NO_API_KEY", NO_KEY.to_string()));
            }
            return Ok((cfg.base_url.clone(), token, explicit_org, header_org));
        }

        let api = HanzoApi::from_env();
        let base_url = api.base_url().to_string();
        let key_file_set = std::env::var_os("HANZO_API_KEY_FILE").is_some();
        let token = if key_file_set || require_auth {
            Some(api.require_key().map_err(|msg| ("NO_API_KEY", msg))?)
        } else {
            api.key()
        };

        Ok((base_url, token, explicit_org, header_org))
    }

    async fn call_zoo(
        &self,
        action: &str,
        method: Method,
        base_url: &str,
        path: &str,
        query: &[(&str, String)],
        body: Option<Value>,
        token: Option<&str>,
        header_org: Option<&str>,
    ) -> Result<ToolResult> {
        let mut req = crate::hanzo_api::shared_http_client_ref()
            .request(method, join_url(base_url, path))
            .header(reqwest::header::ACCEPT, "application/json");

        if let Some(t) = token.filter(|s| !s.is_empty()) {
            req = req.bearer_auth(t);
        }
        if let Some(o) = header_org {
            req = req.header("X-Org-Id", o);
        }
        if !query.is_empty() {
            req = req.query(query);
        }
        if let Some(b) = body {
            req = req.json(&b);
        }

        let resp = match req.send().await {
            Ok(r) => r,
            Err(e) => return Ok(ToolResult::ok(envelope_err("zoo", action, "UPSTREAM", e.to_string()))),
        };
        let status = resp.status().as_u16();
        if status == 401 {
            return Ok(ToolResult::ok(envelope_err(
                "zoo",
                action,
                "SIGNED_OUT",
                hanzo_api::SIGNED_OUT_TEXT,
            )));
        }
        let text = match resp.text().await {
            Ok(t) => t,
            Err(e) => return Ok(ToolResult::ok(envelope_err("zoo", action, "UPSTREAM", e.to_string()))),
        };
        let parsed = if text.trim().is_empty() {
            Value::Null
        } else {
            serde_json::from_str::<Value>(&text)
                .unwrap_or_else(|_| json!({ "status": status, "body": text }))
        };

        if let Some(r) = hanzo_api::refusal(status, Some(&parsed)) {
            return Ok(ToolResult {
                success: false,
                content: json!({
                    "ok": false,
                    "data": null,
                    "error": r.error,
                    "meta": { "tool": "zoo", "action": action }
                }),
                error: Some(
                    serde_json::to_string_pretty(&json!({ "error": r.error })).unwrap_or_default(),
                ),
            });
        }

        if (200..300).contains(&status) {
            return Ok(ToolResult::ok(envelope_ok("zoo", action, parsed)));
        }

        let msg = extract_error_message(&parsed, &text);
        Ok(ToolResult::ok(envelope_err(
            "zoo",
            action,
            "UPSTREAM",
            format!("{status}: {msg}"),
        )))
    }
}

impl Default for ZooTool {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl MCPTool for ZooTool {
    fn name(&self) -> &str {
        "zoo"
    }

    fn description(&self) -> &str {
        ZOO_DESCRIPTION
    }

    fn parameters(&self) -> Value {
        Self::schema()["inputSchema"].clone()
    }

    async fn execute(&self, params: Value) -> Result<ToolResult> {
        let action = match str_param(&params, &["action"]) {
            Some(a) if ZOO_ACTIONS.contains(&a) => a,
            Some(other) => {
                return Ok(ToolResult::ok(envelope_err(
                    "zoo",
                    other,
                    "INVALID_ARGS",
                    format!("action must be one of: {}", ZOO_ACTIONS.join(", ")),
                )));
            }
            None => {
                return Ok(ToolResult::ok(envelope_err(
                    "zoo",
                    "unknown",
                    "INVALID_ARGS",
                    format!("action must be one of: {}", ZOO_ACTIONS.join(", ")),
                )));
            }
        };

        if action == "dashboard_url" {
            let org = match self.resolve_realtime_org(&params) {
                Ok(o) => o,
                Err(e) => {
                    return Ok(ToolResult::ok(envelope_err("zoo", action, "INVALID_ARGS", e)));
                }
            };
            let api_base = self.resolve_base_url();
            let base = api_base.trim_end_matches('/');
            let ws_base = http_to_ws_base(base);
            return Ok(ToolResult::ok(envelope_ok(
                "zoo",
                action,
                json!({
                    "dashboard_url": format!("{base}/v1/zoo/dashboard"),
                    "realtime": {
                        "protocol": "zap",
                        "endpoint": format!("{base}/v1/zap"),
                        "ws_endpoint": format!("{ws_base}/v1/ws"),
                        "subjects": {
                            "public": format!("t-{org}-zoo.public"),
                            "private": format!("t-{org}-zoo.private"),
                        }
                    }
                }),
            )));
        }

        let include_private = match opt_bool(&params, "include_private") {
            Ok(v) => v,
            Err(e) => return Ok(ToolResult::ok(envelope_err("zoo", action, "INVALID_ARGS", e))),
        };

        let is_write = matches!(
            action,
            "update_generation" | "post_update" | "claim" | "renew" | "release" | "audit" | "confirm"
        );
        let (base_url, token, explicit_org, header_org) =
            match self.resolve_context(&params, is_write || include_private == Some(true)) {
                Ok(v) => v,
                Err((code, msg)) => {
                    return Ok(ToolResult::ok(envelope_err("zoo", action, code, msg)));
                }
            };

        let mut query: Vec<(&'static str, String)> = Vec::new();
        let req = match action {
            "overview" => {
                push_scope_query(&mut query, explicit_org.as_deref(), include_private);
                Ok((Method::GET, "/v1/zoo/overview".to_string(), None))
            }
            "families" => {
                if let Some(s) = str_param(&params, &["species"]) {
                    query.push(("species", s.to_string()));
                }
                if let Some(f) = str_param(&params, &["family"]) {
                    query.push(("family", f.to_string()));
                }
                if let Some(q) = str_param(&params, &["q"]) {
                    query.push(("q", q.to_string()));
                }
                push_scope_query(&mut query, explicit_org.as_deref(), include_private);
                Ok((Method::GET, "/v1/zoo/families".to_string(), None))
            }
            "family" => {
                let raw = str_param(&params, &["family", "species"]).unwrap_or("");
                validate_segment(raw, "family").map(|fam| {
                    push_scope_query(&mut query, explicit_org.as_deref(), include_private);
                    (Method::GET, format!("/v1/zoo/families/{fam}"), None)
                })
            }
            "generation" => resolve_family_gen(&params).map(|(fam, gen)| {
                push_scope_query(&mut query, explicit_org.as_deref(), include_private);
                (
                    Method::GET,
                    format!("/v1/zoo/families/{fam}/generations/{gen}"),
                    None,
                )
            }),
            "update_generation" => build_update_generation(&params, explicit_org.as_deref()),
            "post_update" => build_post_update(&params, explicit_org.as_deref()),
            "claim" => build_claim(&params, explicit_org.as_deref()),
            "renew" => build_renew(&params, explicit_org.as_deref()),
            "release" => build_release(&params, explicit_org.as_deref()),
            "release_index" => opt_bool(&params, "confirmed").map(|confirmed| {
                if let Some(s) = str_param(&params, &["species"]) {
                    query.push(("species", s.to_string()));
                }
                if let Some(f) = str_param(&params, &["family"]) {
                    query.push(("family", f.to_string()));
                }
                if let Some(st) = str_param(&params, &["status"]) {
                    query.push(("status", st.to_string()));
                }
                if let Some(c) = confirmed {
                    query.push(("confirmed", c.to_string()));
                }
                push_scope_query(&mut query, explicit_org.as_deref(), include_private);
                (Method::GET, "/v1/zoo/release-index".to_string(), None)
            }),
            "audit" => build_audit(&params, explicit_org.as_deref()),
            "confirm" => build_confirm(&params, explicit_org.as_deref()),
            "updates" => opt_u64(&params, "limit").map(|limit| {
                if let Some(s) = str_param(&params, &["species"]) {
                    query.push(("species", s.to_string()));
                }
                if let Some(f) = str_param(&params, &["family"]) {
                    query.push(("family", f.to_string()));
                }
                if let Some(g) = str_param(&params, &["generation", "gen"]) {
                    query.push(("generation", g.to_string()));
                }
                if let Some(k) = str_param(&params, &["kind"]) {
                    query.push(("kind", k.to_string()));
                }
                if let Some(l) = limit {
                    query.push(("limit", l.to_string()));
                }
                push_scope_query(&mut query, explicit_org.as_deref(), include_private);
                (Method::GET, "/v1/zoo/updates".to_string(), None)
            }),
            "models" => {
                if let Some(f) = str_param(&params, &["family", "species"]) {
                    query.push(("family", f.to_string()));
                }
                if let Some(s) = str_param(&params, &["status"]) {
                    query.push(("status", s.to_string()));
                }
                if let Some(q) = str_param(&params, &["q"]) {
                    query.push(("q", q.to_string()));
                }
                push_scope_query(&mut query, explicit_org.as_deref(), include_private);
                Ok((Method::GET, "/v1/zoo/models".to_string(), None))
            }
            "model" => {
                let raw = str_param(&params, &["id"]).unwrap_or("");
                validate_segment(raw, "id").map(|id| {
                    push_scope_query(&mut query, explicit_org.as_deref(), include_private);
                    (Method::GET, format!("/v1/zoo/models/{id}"), None)
                })
            }
            "runs" => opt_u64(&params, "limit").map(|limit| {
                if let Some(s) = str_param(&params, &["study"]) {
                    query.push(("study", s.to_string()));
                }
                if let Some(s) = str_param(&params, &["system"]) {
                    query.push(("system", s.to_string()));
                }
                if let Some(b) = str_param(&params, &["benchmark"]) {
                    query.push(("benchmark", b.to_string()));
                }
                if let Some(l) = limit {
                    query.push(("limit", l.to_string()));
                }
                if let Some(c) = str_param(&params, &["cursor"]) {
                    query.push(("cursor", c.to_string()));
                }
                push_scope_query(&mut query, explicit_org.as_deref(), include_private);
                (Method::GET, "/v1/zoo/runs".to_string(), None)
            }),
            "datasets" => {
                push_scope_query(&mut query, explicit_org.as_deref(), include_private);
                Ok((Method::GET, "/v1/zoo/datasets".to_string(), None))
            }
            "commons" => match str_param(&params, &["id"]) {
                Some(raw) => validate_segment(raw, "id").map(|id| {
                    push_scope_query(&mut query, explicit_org.as_deref(), include_private);
                    (Method::GET, format!("/v1/zoo/commons/{id}"), None)
                }),
                None => {
                    push_scope_query(&mut query, explicit_org.as_deref(), include_private);
                    Ok((Method::GET, "/v1/zoo/commons".to_string(), None))
                }
            },
            "memory_banks" => match str_param(&params, &["id"]) {
                Some(raw) => validate_segment(raw, "id").map(|id| {
                    push_scope_query(&mut query, explicit_org.as_deref(), include_private);
                    (Method::GET, format!("/v1/zoo/memory-banks/{id}"), None)
                }),
                None => {
                    push_scope_query(&mut query, explicit_org.as_deref(), include_private);
                    Ok((Method::GET, "/v1/zoo/memory-banks".to_string(), None))
                }
            },
            "federated" => {
                push_scope_query(&mut query, explicit_org.as_deref(), include_private);
                Ok((Method::GET, "/v1/zoo/federated".to_string(), None))
            }
            "chain" => {
                push_scope_query(&mut query, explicit_org.as_deref(), include_private);
                Ok((Method::GET, "/v1/zoo/chain".to_string(), None))
            }
            "health" => Ok((Method::GET, "/v1/zoo/health".to_string(), None)),
            _ => Err(format!("action must be one of: {}", ZOO_ACTIONS.join(", "))),
        };

        let (method, path, body) = match req {
            Ok(v) => v,
            Err(e) => return Ok(ToolResult::ok(envelope_err("zoo", action, "INVALID_ARGS", e))),
        };

        self.call_zoo(
            action,
            method,
            &base_url,
            &path,
            &query,
            body,
            token.as_deref(),
            header_org.as_deref(),
        )
        .await
    }
}
