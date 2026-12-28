//! First-class Hanzo Model Zoo MCP tool (`zoo`, HIP-0300).
//!
//!   fleet                GET  /v1/zoo/fleet (private reports and optional Science roster)
//!   overview             GET  /v1/zoo/overview
//!   families             GET  /v1/zoo/families
//!   family               GET  /v1/zoo/families/:family
//!   generations          GET  /v1/zoo/generations
//!   generation           GET  /v1/zoo/generations/:gen or /v1/zoo/families/:family/generations/:gen
//!   update_generation    PUT  /v1/zoo/families/:family/generations/:gen
//!   post_update          POST /v1/zoo/families/:family/generations/:gen/updates
//!   claim             POST /v1/zoo/families/:family/generations/:gen/claim
//!   renew             POST /v1/zoo/families/:family/generations/:gen/renew
//!   release           POST /v1/zoo/families/:family/generations/:gen/release
//!   release_index     GET  /v1/zoo/release-index
//!   audit             POST /v1/zoo/families/:family/generations/:gen/audits
//!   confirm           POST /v1/zoo/families/:family/generations/:gen/confirm
//!   updates              GET  /v1/zoo/updates
//!   models               GET  /v1/zoo/models
//!   model                GET  /v1/zoo/models/:id
//!   agent_heartbeat      POST /v1/zoo/agents/heartbeat
//!   agent_delete         DELETE /v1/zoo/agents/:agent_id
//!   review               POST /v1/zoo/updates
//!   publish              POST /v1/zoo/models/:id/publish
//!   retract              DELETE /v1/zoo/models/:id/publish/:claim_id
//!   update_model         POST /v1/zoo/models/:id/status
//!   update_gate          POST /v1/zoo/models/:id/gates
//!   specimen             GET  /v1/zoo/specimens/:id
//!   specimen_ancestors   GET  /v1/zoo/specimens/:id/ancestors
//!   specimen_descendants GET  /v1/zoo/specimens/:id/descendants
//!   runs                 GET  /v1/zoo/runs
//!   datasets             GET  /v1/zoo/datasets
//!   commons              GET  /v1/zoo/commons or /v1/zoo/commons/:id
//!   memory_banks         GET  /v1/zoo/memory-banks or /v1/zoo/memory-banks/:id
//!   federated            GET  /v1/zoo/federated
//!   chain                GET  /v1/zoo/chain
//!   health               GET  /v1/zoo/health
//!   dashboard_url        local { dashboard_url, stream_url (app SSE), realtime (native ZAP) }

#[path = "zoo_generation.rs"]
mod generation;
use generation::{
    build_audit, build_claim, build_confirm, build_post_update, build_release, build_renew,
    build_update_generation,
};
#[path = "zoo_reports.rs"]
mod reports;
#[path = "zoo_research.rs"]
pub(super) mod research;

use anyhow::Result;
use async_trait::async_trait;
use reqwest::Method;
use serde_json::{json, Value};

use super::{envelope_err, envelope_ok};
use crate::hanzo_api::{self, HanzoApi, NO_KEY};
use crate::{MCPTool, ToolResult};

fn failed(content: Value) -> ToolResult {
    ToolResult {
        success: false,
        error: content["error"]["message"].as_str().map(str::to_owned),
        content,
    }
}

pub use super::zoo_schema::{
    zoo_schema, ZOO_ACTIONS, ZOO_DESCENDANT_RELATIONS, ZOO_DESCRIPTION, ZOO_GATE_STATUSES,
    ZOO_SPECIES,
};

const CERTIFIED_FORBIDDEN_MSG: &str = "certified cannot be set directly; certification is strictly derived server-side from G1..G12 receipts";

const DEFAULT_ZOO_ORG: &str = "hanzo";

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
        || s == "."
        || s.chars().any(char::is_control)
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

fn validate_descendant_relation(params: &Value) -> std::result::Result<Option<String>, String> {
    let Some(v) = params.get("relation") else {
        return Ok(None);
    };
    if v.is_null() {
        return Ok(None);
    }
    let s = v.as_str().ok_or_else(|| {
        format!(
            "relation must be one of: {}",
            ZOO_DESCENDANT_RELATIONS.join(", ")
        )
    })?;
    let trimmed = s.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if !ZOO_DESCENDANT_RELATIONS.contains(&trimmed.as_str()) {
        return Err(format!(
            "relation must be one of: {}",
            ZOO_DESCENDANT_RELATIONS.join(", ")
        ));
    }
    Ok(Some(trimmed))
}

#[path = "zoo_writes.rs"]
mod writes;
use writes::{build_update_gate_payload, build_update_model_payload};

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

fn extract_error_message(body: &Value) -> String {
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
    "request failed".into()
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
        if let Some(raw) = fallback
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
        {
            return validate_org(&raw);
        }
        Ok(DEFAULT_ZOO_ORG.to_string())
    }

    fn resolve_context(
        &self,
        params: &Value,
        require_auth: bool,
    ) -> std::result::Result<
        (String, Option<String>, Option<String>, Option<String>),
        (&'static str, String),
    > {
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

    fn request(
        method: Method,
        base: &str,
        path: &str,
        token: Option<&str>,
        org: Option<&str>,
    ) -> reqwest::RequestBuilder {
        let mut req = crate::hanzo_api::shared_http_client_ref()
            .request(method, join_url(base, path))
            .header(reqwest::header::ACCEPT, "application/json");
        if let Some(t) = token.filter(|s| !s.is_empty()) {
            req = req.bearer_auth(t);
        }
        if let Some(o) = org {
            req = req.header("X-Org-Id", o);
        }
        req
    }

    async fn check_release<T>(
        action: &str,
        base: &str,
        path: &str,
        after: bool,
        token: Option<&str>,
        org: Option<&str>,
        check: impl FnOnce(&Value) -> Option<T>,
    ) -> std::result::Result<T, ToolResult> {
        let read = Self::request(Method::GET, base, path, token, org)
            .query(&[("include_private", "true")])
            .header(reqwest::header::CACHE_CONTROL, "no-store")
            .send()
            .await;
        if let Ok(response) = read {
            if response.status().as_u16() == 401 && !after {
                return Err(failed(envelope_err(
                    "zoo",
                    action,
                    "SIGNED_OUT",
                    hanzo_api::SIGNED_OUT_TEXT,
                )));
            }
            if response.status().is_success() {
                if let Ok(bytes) = response.bytes().await {
                    if let Some(value) = serde_json::from_slice::<Value>(&bytes)
                        .ok()
                        .as_ref()
                        .and_then(check)
                    {
                        return Ok(value);
                    }
                }
            }
        }
        let (code, msg) = if after {
            (
                "INCOMPLETE",
                "Approval could not be confirmed. Inspect private gates before retrying.",
            )
        } else {
            ("REVIEW_REQUIRED", "No matching private release evidence. Review the current digest before proceeding.")
        };
        Err(failed(envelope_err("zoo", action, code, msg)))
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
        let private = method != Method::GET
            || query
                .iter()
                .any(|(k, v)| *k == "include_private" && v == "true");
        let subject = match reports::release(action, path, body.as_ref()) {
            Ok(value) => value,
            Err(e) => return Ok(failed(envelope_err("zoo", action, "INVALID_ARGS", e))),
        };
        let audit = matches!(action, "audit" | "confirm");
        let mut revision = None;
        if action == "confirm" {
            match Self::check_release(
                action,
                base_url,
                path.trim_end_matches("/confirm"),
                false,
                token,
                header_org,
                |row| reports::reviewed_artifact(path, body.as_ref()?, row),
            )
            .await
            {
                Ok(value) => revision = Some(value),
                Err(failure) => return Ok(failure),
            }
        }
        if let Some(release) = &subject {
            let resource = format!("/v1/zoo/models/{}", encode_segment(&release.id));
            if let Err(failure) = Self::check_release(
                action,
                base_url,
                &resource,
                false,
                token,
                header_org,
                |row| release.matches(row, release.approved).then_some(()),
            )
            .await
            {
                return Ok(failure);
            }
        }
        let mut req = Self::request(method, base_url, path, token, header_org);
        if !query.is_empty() {
            req = req.query(query);
        }
        if let Some(b) = &body {
            req = req.json(b);
        }

        let resp = match req.send().await {
            Ok(r) => r,
            Err(e) => {
                return Ok(failed(envelope_err(
                    "zoo",
                    action,
                    "UPSTREAM",
                    e.without_url().to_string(),
                )))
            }
        };
        let status = resp.status().as_u16();
        if status == 401 {
            return Ok(failed(envelope_err(
                "zoo",
                action,
                "SIGNED_OUT",
                hanzo_api::SIGNED_OUT_TEXT,
            )));
        }
        let text = match resp.text().await {
            Ok(t) => t,
            Err(e) => {
                return Ok(failed(envelope_err(
                    "zoo",
                    action,
                    "UPSTREAM",
                    e.without_url().to_string(),
                )))
            }
        };
        let parsed = serde_json::from_str::<Value>(&text).unwrap_or_default();
        if action == "fleet" && (200..300).contains(&status) {
            return Ok(match research::fleet_result(parsed, query, header_org) {
                Ok(row) => ToolResult::ok(envelope_ok("zoo", action, row)),
                Err(e) => failed(envelope_err("zoo", action, "INCOMPLETE", e)),
            });
        }
        let valid = if audit {
            body.as_ref()
                .is_some_and(|b| reports::valid_audit(path, b, revision.as_deref(), &parsed))
        } else if reports::handles(action) {
            reports::valid_result(action, path, body.as_ref(), &parsed)
        } else {
            research::valid_result(action, &parsed, private)
        };
        if (200..300).contains(&status) && !valid {
            if reports::handles(action) || audit {
                return Ok(failed(envelope_err(
                    "zoo",
                    action,
                    "INCOMPLETE",
                    "The response did not match the requested change. Inspect the record before retrying.",
                )));
            }
            return Ok(failed(envelope_err(
                "zoo",
                action,
                "UPSTREAM",
                "Zoo returned an invalid response",
            )));
        }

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
            if let Some(release) = subject.filter(|_| action == "review") {
                let resource = format!("/v1/zoo/models/{}", encode_segment(&release.id));
                if let Err(failure) = Self::check_release(
                    action,
                    base_url,
                    &resource,
                    true,
                    token,
                    header_org,
                    |row| release.matches(row, true).then_some(()),
                )
                .await
                {
                    return Ok(failure);
                }
            }
            return Ok(ToolResult::ok(envelope_ok("zoo", action, parsed)));
        }

        let msg = extract_error_message(&parsed);
        Ok(failed(envelope_err(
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
                return Ok(failed(envelope_err(
                    "zoo",
                    other,
                    "INVALID_ARGS",
                    format!("action must be one of: {}", ZOO_ACTIONS.join(", ")),
                )));
            }
            None => {
                return Ok(failed(envelope_err(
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
                    return Ok(failed(envelope_err("zoo", action, "INVALID_ARGS", e)));
                }
            };
            let links = research::dashboard_links(&self.resolve_base_url(), &org);
            return Ok(ToolResult::ok(envelope_ok("zoo", action, links)));
        }

        let mut include_private = match opt_bool(&params, "include_private") {
            Ok(v) => v,
            Err(e) => return Ok(failed(envelope_err("zoo", action, "INVALID_ARGS", e))),
        };
        if params
            .get("track")
            .is_some_and(|v| !v.is_null() && !v.is_string())
        {
            return Ok(failed(envelope_err(
                "zoo",
                action,
                "INVALID_ARGS",
                "track must be a string",
            )));
        }
        if action == "generation" && str_param(&params, &["track"]).is_some() {
            if include_private == Some(false)
                || str_param(&params, &["family", "species"]).is_none()
            {
                return Ok(failed(envelope_err(
                    "zoo",
                    action,
                    "INVALID_ARGS",
                    "Reading a generation track requires a family and private access",
                )));
            }
            include_private = Some(true);
        }

        let is_write = reports::handles(action)
            || matches!(
                action,
                "update_generation"
                    | "post_update"
                    | "update_model"
                    | "update_gate"
                    | "claim"
                    | "renew"
                    | "release"
                    | "audit"
                    | "confirm"
            );
        let (base_url, token, explicit_org, header_org) = match self.resolve_context(
            &params,
            is_write || research::needs_iam(action) || include_private == Some(true),
        ) {
            Ok(v) => v,
            Err((code, msg)) => {
                return Ok(failed(envelope_err("zoo", action, code, msg)));
            }
        };

        if (is_write || action == "add_revision")
            && params.get("visibility").is_some_and(|v| v != "private")
        {
            return Ok(failed(envelope_err(
                "zoo",
                action,
                "INVALID_ARGS",
                "Publication requires independent review",
            )));
        }
        if matches!(action, "update_model" | "update_gate")
            && str_param(&params, &["id"]).is_some_and(research::is_generation)
        {
            return Ok(failed(envelope_err(
                "zoo",
                action,
                "INVALID_ARGS",
                "An exact model ID is required",
            )));
        }
        let mut query: Vec<(&'static str, String)> = Vec::new();
        let req = match action {
            kind if reports::handles(kind) => {
                reports::request(kind, &params, explicit_org.as_deref(), &mut query)
            }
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
            "generations" => {
                push_scope_query(&mut query, explicit_org.as_deref(), include_private);
                Ok((Method::GET, "/v1/zoo/generations".to_string(), None))
            }
            "generation" => {
                let fam_val = params.get("family").or_else(|| params.get("species"));
                let has_fam = match fam_val {
                    None | Some(Value::Null) => false,
                    Some(Value::String(s)) => !s.trim().is_empty(),
                    Some(_) => true,
                };
                if has_fam {
                    let fam_raw = str_param(&params, &["family", "species"]).unwrap_or("");
                    let gen_raw = str_param(&params, &["generation", "gen"]).unwrap_or("");
                    validate_segment(fam_raw, "family").and_then(|fam| {
                        validate_segment(gen_raw, "generation").map(|gen| {
                            push_scope_query(&mut query, explicit_org.as_deref(), include_private);
                            if let Some(track) = str_param(&params, &["track"]) {
                                query.push(("track", track.to_owned()));
                            }
                            (
                                Method::GET,
                                format!("/v1/zoo/families/{fam}/generations/{gen}"),
                                None,
                            )
                        })
                    })
                } else {
                    let gen_raw = str_param(&params, &["generation", "gen", "id"]).unwrap_or("");
                    validate_segment(gen_raw, "generation").map(|gen| {
                        push_scope_query(&mut query, explicit_org.as_deref(), include_private);
                        (Method::GET, format!("/v1/zoo/generations/{gen}"), None)
                    })
                }
            }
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
                    let kind = if research::is_generation(&id) {
                        "generations"
                    } else {
                        "models"
                    };
                    (Method::GET, format!("/v1/zoo/{kind}/{id}"), None)
                })
            }
            "update_model" => {
                let raw = str_param(&params, &["id"]).unwrap_or("");
                validate_segment(raw, "id").and_then(|id| {
                    build_update_model_payload(&params).map(|body| {
                        (
                            Method::POST,
                            format!("/v1/zoo/models/{id}/status"),
                            Some(body),
                        )
                    })
                })
            }
            "update_gate" => {
                let raw = str_param(&params, &["id"]).unwrap_or("");
                validate_segment(raw, "id").and_then(|id| {
                    build_update_gate_payload(&params).map(|body| {
                        (
                            Method::POST,
                            format!("/v1/zoo/models/{id}/gates"),
                            Some(body),
                        )
                    })
                })
            }
            "specimen" => {
                let raw = str_param(&params, &["id"]).unwrap_or("");
                validate_segment(raw, "id").map(|id| {
                    push_scope_query(&mut query, explicit_org.as_deref(), include_private);
                    (Method::GET, format!("/v1/zoo/specimens/{id}"), None)
                })
            }
            "specimen_ancestors" => {
                let raw = str_param(&params, &["id"]).unwrap_or("");
                validate_segment(raw, "id").map(|id| {
                    push_scope_query(&mut query, explicit_org.as_deref(), include_private);
                    (
                        Method::GET,
                        format!("/v1/zoo/specimens/{id}/ancestors"),
                        None,
                    )
                })
            }
            "specimen_descendants" => {
                let raw = str_param(&params, &["id"]).unwrap_or("");
                validate_segment(raw, "id").and_then(|id| {
                    validate_descendant_relation(&params).map(|rel| {
                        if let Some(r) = rel {
                            query.push(("relation", r));
                        }
                        push_scope_query(&mut query, explicit_org.as_deref(), include_private);
                        (
                            Method::GET,
                            format!("/v1/zoo/specimens/{id}/descendants"),
                            None,
                        )
                    })
                })
            }
            "runs" => opt_u64(&params, "limit").map(|limit| {
                if let Some(s) = str_param(&params, &["study"]) {
                    query.push(("study", s.to_string()));
                }
                if let Some(s) = str_param(&params, &["model", "system"]) {
                    query.push(("model", s.to_string()));
                }
                if let Some(s) = str_param(&params, &["domain"]) {
                    query.push(("domain", s.to_string()));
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
            _ => research::request(
                action,
                &params,
                explicit_org.as_deref(),
                include_private,
                &mut query,
            ),
        };

        let (method, path, body) = match req {
            Ok(v) => v,
            Err(e) => return Ok(failed(envelope_err("zoo", action, "INVALID_ARGS", e))),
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
