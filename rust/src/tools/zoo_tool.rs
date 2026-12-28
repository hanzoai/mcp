//! First-class Hanzo Model Zoo MCP tool (`zoo`, HIP-0300).
//!
//! Mirrors `src/tools/zoo.ts` 1-to-1 across all 10 AI species (`zen` 1-8, `kai`,
//! `enso`, `sekai`, `jin`, `satori`, `zoo`, `search`, `guard`, `agents`) over
//! `/v1/zoo/*`:
//!
//!   overview             GET  /v1/zoo/overview
//!   families             GET  /v1/zoo/families
//!   family               GET  /v1/zoo/families/:family
//!   generations          GET  /v1/zoo/generations
//!   generation           GET  /v1/zoo/generations/:gen or /v1/zoo/families/:family/generations/:gen
//!   update_generation    PUT  /v1/zoo/families/:family/generations/:gen
//!   post_update          POST /v1/zoo/families/:family/generations/:gen/updates
//!   claim                POST /v1/zoo/families/:family/generations/:gen/claim
//!   renew                POST /v1/zoo/families/:family/generations/:gen/renew
//!   release              POST /v1/zoo/families/:family/generations/:gen/release
//!   release_index        GET  /v1/zoo/release-index
//!   audit                POST /v1/zoo/families/:family/generations/:gen/audits
//!   confirm              POST /v1/zoo/families/:family/generations/:gen/confirm
//!   updates              GET  /v1/zoo/updates
//!   models               GET  /v1/zoo/models
//!   model                GET  /v1/zoo/models/:id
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
//!   dashboard_url        local { dashboard_url, realtime: { protocol: "zap", endpoint, ws_endpoint, subjects: { public, private } } }

use anyhow::Result;
use async_trait::async_trait;
use reqwest::Method;
use serde_json::{json, Value};

use super::zoo_builders::{
    build_audit, build_claim, build_confirm, build_post_update, build_release, build_renew,
    build_update_gate_payload, build_update_generation, build_update_model_payload, opt_bool,
    opt_u64, str_param, validate_descendant_relation, validate_org, validate_segment,
};
use super::zoo_schema::{zoo_schema, ZOO_DESCRIPTION};
use super::{envelope_err, envelope_ok};
use crate::hanzo_api::{self, HanzoApi, NO_KEY};
use crate::{MCPTool, ToolResult};

pub use super::zoo_schema::{
    ZOO_ACTIONS, ZOO_DESCENDANT_RELATIONS, ZOO_GATE_STATUSES, ZOO_SPECIES,
};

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

fn join_url(base: &str, path: &str) -> String {
    format!(
        "{}/{}",
        base.trim_end_matches('/'),
        path.trim_start_matches('/')
    )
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

    #[allow(clippy::too_many_arguments)]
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
            Err(e) => {
                return Ok(ToolResult::ok(envelope_err(
                    "zoo",
                    action,
                    "UPSTREAM",
                    e.to_string(),
                )))
            }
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
            Err(e) => {
                return Ok(ToolResult::ok(envelope_err(
                    "zoo",
                    action,
                    "UPSTREAM",
                    e.to_string(),
                )))
            }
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
            "update_generation"
                | "post_update"
                | "claim"
                | "renew"
                | "release"
                | "audit"
                | "confirm"
                | "update_model"
                | "update_gate"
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
                    (Method::GET, format!("/v1/zoo/models/{id}"), None)
                })
            }
            "update_model" => {
                let raw = str_param(&params, &["id"]).unwrap_or("");
                validate_segment(raw, "id").and_then(|id| {
                    build_update_model_payload(&params)
                        .map(|body| (Method::POST, format!("/v1/zoo/models/{id}/status"), Some(body)))
                })
            }
            "update_gate" => {
                let raw = str_param(&params, &["id"]).unwrap_or("");
                validate_segment(raw, "id").and_then(|id| {
                    build_update_gate_payload(&params)
                        .map(|body| (Method::POST, format!("/v1/zoo/models/{id}/gates"), Some(body)))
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
                    (Method::GET, format!("/v1/zoo/specimens/{id}/ancestors"), None)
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
