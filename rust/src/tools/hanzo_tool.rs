//! Unified Hanzo platform tool (HIP-0300).
//!
//! One tool for the Platform axis. `service` + `action` two-level routing
//! dispatches to the live platform services over plain HTTP (reqwest):
//!
//! - iam, auth        -> hanzo.ai            (/v1/iam/*)
//! - kms              -> kms.hanzo.ai        (/v1/secrets/*)
//! - paas, ingress,   -> platform.hanzo.ai   (/v1/*)
//!   mpc
//! - billing          -> api.hanzo.ai        (/v1/billing/*)

//! - team             -> api.hanzo.ai        (/team/*)
//! - api              -> api.hanzo.ai        (generic method/path/body bridge)
//!
//! Mirrors the Python `hanzo` surface (hanzo-tools-api) and the ten service
//! HTTP clients (hanzo-tools-{iam,kms,paas,billing,commerce,ingress,mpc,team}).
//! Credential is `HanzoApi`'s: `HANZO_API_KEY`, else the `hanzo` login's token.
//! A 401 is `signed out — sign in`, never the status or the server's body. A call may name the identity it
//! acts as (`as`) and the org it acts in (`org`, sent as `X-Org-Id`); the `auth`
//! actions say who is acting and choose among the logins the CLI holds.

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::HashMap;

use super::{envelope_err, envelope_ok};
use crate::broker::connections::payload;
use crate::hanzo_api::{self, Credential, HanzoApi, Source};

/// The `auth` verbs, in `hanzo auth`'s names: `whoami`, `list` and `switch` are the CLI's own, and
/// `use` is this process's. Signing in and out and printing a token stay with the CLI.
const AUTH_VERBS: &[&str] = &["whoami", "list", "switch", "use"];

/// Words the CLI or an older release spelled for an auth operation, and what to do instead.
const AUTH_MEANT: &[(&str, &str)] = &[
    ("show", "use `whoami`"),
    ("status", "use `whoami`"),
    ("me", "use `whoami`"),
    ("ls", "use `list`"),
    ("login", "the hanzo CLI signs in: run `hanzo auth login`"),
    ("logout", "the hanzo CLI signs out: run `hanzo auth logout`"),
    ("refresh", "the hanzo CLI refreshes: run `hanzo auth token`"),
    ("token", "a token never reaches an agent; the hanzo CLI prints it: `hanzo auth token`"),
];

/// `auth` is answered locally from credential state; every other name comes from
/// the generated catalog, so this list cannot describe an API that has moved.
fn services() -> Vec<&'static str> {
    let mut v = vec![
        "auth", "broker", "cd", "chain", "connectors", "crm", "describe", "mine", "node", "validate", "vault",
    ];
    v.extend(crate::catalog::services());
    v.sort_unstable();
    v.dedup();
    v
}

fn serves(service: &str) -> bool {
    matches!(
        service,
        "auth"
            | "broker"
            | "cd"
            | "chain"
            | "connection"
            | "connectors"
            | "crm"
            | "deploy"
            | "describe"
            | "mine"
            | "node"
            | "validate"
            | "vault"
    ) || crate::catalog::serves(service)
}

/// resolve_service normalises spelling only. It no longer renames: the aliases it
/// carried pointed at the OLD names (platform -> paas, store -> commerce), so
/// they mapped a caller off the surface the fleet actually serves.
fn resolve_service(raw: &str) -> String {
    raw.trim().to_lowercase().replace('-', "_")
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HanzoToolArgs {
    /// Target service (aliases: `service`). Empty lists services.
    #[serde(alias = "service")]
    pub resource: Option<String>,
    /// Service-specific action.
    pub action: Option<String>,
    /// Service-specific parameter bag (alias: `data`). Merged with any
    /// top-level params, matching the Python `args` JSON object.
    #[serde(alias = "data")]
    pub args: Option<Value>,
    /// Act as this login identity (`owner` or `owner/name`) for this call.
    #[serde(rename = "as")]
    pub who: Option<String>,
    /// Act in this org: sent as `X-Org-Id`. An operation's own `org` parameter
    /// goes inside `args`.
    pub org: Option<String>,
    /// The identity `auth use` and `auth switch` take.
    pub identity: Option<String>,
    // Common typed conveniences so direct calls need no nested object.
    pub id: Option<String>,
    pub query: Option<String>,
    /// Generic `api` bridge: HTTP method / path / body.
    pub method: Option<String>,
    pub path: Option<String>,
    pub body: Option<Value>,
    /// Any other top-level params (owner, project, environment, ...).
    #[serde(flatten)]
    pub extra: HashMap<String, Value>,
}

impl HanzoToolArgs {
    /// Collapse the parameter bag: extra top-level keys, then the `args`
    /// object, then the explicit typed conveniences (last wins).
    fn params(&self) -> Map<String, Value> {
        let mut m = Map::new();
        for (k, v) in &self.extra {
            m.insert(k.clone(), v.clone());
        }
        if let Some(Value::Object(o)) = &self.args {
            for (k, v) in o {
                m.insert(k.clone(), v.clone());
            }
        }
        if let Some(v) = &self.id {
            m.insert("id".into(), json!(v));
        }
        if let Some(v) = &self.query {
            m.insert("query".into(), json!(v));
        }
        if let Some(v) = &self.path {
            m.insert("path".into(), json!(v));
        }
        if let Some(v) = &self.method {
            m.insert("method".into(), json!(v));
        }
        if let Some(v) = &self.body {
            m.insert("body".into(), v.clone());
        }
        m
    }
}

pub struct HanzoToolDefinition;

impl HanzoToolDefinition {
    pub fn schema() -> Value {
        json!({
            "name": "hanzo",
            "description": "Hanzo Cloud: resource names a service, action one of its operations, args its arguments. No resource lists the services; no action lists that service's actions; resource \"describe\" with args {subsystem, op} says what an operation takes. auth: whoami, list, switch (the CLI, everywhere), use (this process).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "resource": {
                        "type": "string",
                        "enum": services(),
                        "description": "The service to act on (alias: service), or describe"
                    },
                    "action": { "type": "string", "description": "The operation to run" },
                    "args": { "type": "object", "description": "The operation's own arguments (alias: data)" },
                    "as": { "type": "string", "description": "Act as this login identity for this call: owner or owner/name (see auth list)" },
                    "org": { "type": "string", "description": "Act in this org for this call (sent as X-Org-Id; the gateway honours it for members)" },
                    "identity": { "type": "string", "description": "auth use / switch: the identity, owner or owner/name" },
                    "id": { "type": "string" },
                    "query": { "type": "string" },
                    "method": { "type": "string", "description": "HTTP method for the generic api bridge" },
                    "path": { "type": "string", "description": "Path for the generic api bridge" },
                    "body": { "type": "object" }
                },
                "required": []
            }
        })
    }
}

/// Per-service base URL, honoring the same env overrides as the Python clients.

pub struct HanzoTool {
    api: HanzoApi,
    /// Where `/v1/mcp` is: `HANZO_API_URL`, else api.hanzo.ai.
    base: String,
    /// Optional explicit broker state paths (defaults to `Broker::from_env()`).
    broker_paths: Option<crate::broker::state::Paths>,
    /// Optional explicit broker agent id (defaults to `Broker::from_env()`).
    broker_agent: Option<String>,
}

impl Default for HanzoTool {
    fn default() -> Self {
        Self::new()
    }
}

impl HanzoTool {
    pub fn new() -> Self {
        Self {
            api: HanzoApi::from_env(),
            base: std::env::var("HANZO_API_URL").unwrap_or_else(|_| "https://api.hanzo.ai".into()),
            broker_paths: None,
            broker_agent: None,
        }
    }

    /// Construct a `HanzoTool` bound to explicit broker state paths, agent id, and cloud base URL.
    pub fn with_broker(
        base: String,
        paths: crate::broker::state::Paths,
        agent: String,
    ) -> Self {
        Self {
            api: HanzoApi::from_env(),
            base,
            broker_paths: Some(paths),
            broker_agent: Some(agent),
        }
    }

    fn broker(&self) -> crate::broker::Broker {
        match (&self.broker_paths, &self.broker_agent) {
            (Some(paths), Some(agent)) => crate::broker::Broker::at(paths.clone(), agent, &self.base),
            (Some(paths), None) => {
                let agent = crate::broker::Broker::from_env().agent;
                crate::broker::Broker::at(paths.clone(), &agent, &self.base)
            }
            _ => crate::broker::Broker::from_env(),
        }
    }

    pub async fn execute(&self, args: HanzoToolArgs) -> Result<Value> {
        let service = match &args.resource {
            None => {
                return Ok(json!({
                    "ok": true,
                    "data": {
                        "services": services(),
                        "hint": "Call hanzo(resource=\"iam\") to see that service's actions"
                    },
                    "error": null,
                    "meta": { "tool": "hanzo", "action": "list" }
                }));
            }
            Some(r) => resolve_service(r),
        };

        if service == "services" || service == "list" {
            return Ok(json!({
                "ok": true,
                "data": { "services": services() },
                "error": null,
                "meta": { "tool": "hanzo", "action": "list" }
            }));
        }

        if !serves(&service) {
            return Ok(envelope_err(
                "hanzo",
                "route",
                "UNKNOWN_SERVICE",
                format!("Unknown service: {}. Available: {}", service, services().join(", ")),
            ));
        }

        let p = args.params();
        let described = match (service.as_str(), text(&p, "subsystem"), text(&p, "op")) {
            ("describe", Some(subsystem), Some(op)) => Some(json!({ "subsystem": subsystem, "op": op })),
            ("describe", ..) => return Ok(need("describe", "args {subsystem, op}")),
            _ => None,
        };

        let action = match &args.action {
            _ if described.is_some() => "describe".to_string(),
            Some(a) if !a.trim().is_empty() => a.clone(),
            _ => {
                return Ok(json!({
                    "ok": true,
                    "data": {
                        "service": service,
                        "actions": actions_for(&service),
                        "hint": hint(&service)
                    },
                    "error": null,
                    "meta": { "tool": "hanzo", "action": "help" }
                }));
            }
        };

        // `auth` is answered locally from credential state (no network).
        if service == "auth" {
            return Ok(self.auth(&action, &args));
        }

        // `broker`: local signed tools and consented connections (hanzoai/mcp#72). Answered in
        // this process; it reaches the cloud only for connections, and never in private mode.
        if service == "broker" {
            let mut bp = Value::Object(p.clone());
            bp.as_object_mut().map(|m| m.remove("action"));
            return Ok(self.broker().execute(&action, &bp).await);
        }

        // An operation whose answer is a raw credential never reaches an agent: a connection's
        // token stays with the cloud broker, and `broker action=use` runs a call with it there.
        if let Some(why) = withheld(&service, &action) {
            return Ok(envelope_err("hanzo", &action, "WITHHELD", why));
        }

        // Catalog `provider` operations touch external accounts / cloud connections: enforce the
        // broker's deployment mode (`local`/`sovereign` disable connections), per-agent
        // `connector:<provider>` grant, and local revocation before credentials or network.
        if service == "provider" {
            if let Err((code, why)) = self.broker().authorize_provider_op(&action, &p) {
                return Ok(envelope_err("hanzo", &action, code, why));
            }
        }

        // `vault` (and `kms` vault operations) route to Sovereign KMS VaultTool.
        if service == "vault"
            || (service == "kms" && ["status", "list", "seal", "sync_lastpass", "totp", "browser_login"].contains(&action.as_str()))
        {
            let mut vp = p.clone();
            vp.insert("action".into(), json!(action));
            let res = crate::MCPTool::execute(&super::VaultTool::new(), Value::Object(vp)).await?;
            return Ok(res.content);
        }

        // `connectors` (and `connection`) route to Cloud OAuth & App ConnectorsTool after
        // checking the broker's mode, consent grant, and local revocation policy.
        if service == "connectors" || service == "connection" {
            if let Err((code, why)) = self.broker().authorize_connector_op(&action, &p) {
                return Ok(envelope_err("hanzo", &action, code, why));
            }
            let mut cp = p.clone();
            cp.insert("action".into(), json!(action));
            let res = crate::MCPTool::execute(&super::ConnectorsTool::new(), Value::Object(cp)).await?;
            return Ok(res.content);
        }

        // `crm` routes to the native Hanzo Cloud CRM tool (`/v1/crm` + Base fallback).
        if service == "crm" {
            let mut cp = p.clone();
            cp.insert("action".into(), json!(action));
            if let Some(o) = args.org.as_deref().map(str::trim).filter(|o| !o.is_empty()) {
                cp.entry("org").or_insert_with(|| json!(o));
            }
            let res = crate::MCPTool::execute(&super::CrmTool::new(), Value::Object(cp)).await?;
            return Ok(res.content);
        }

        let org = args.org.as_deref().map(str::trim).filter(|o| !o.is_empty());
        if let Some(o) = org {
            if !org_ok(o) {
                return Ok(need(&action, "org: a slug (letters, digits, . _ -)"));
            }
        }

        // Local `hanzod.zap.sock` / Pure-PQ ZAP dispatch for `node`/`chain`/`mine`/`validate`.
        if matches!(service.as_str(), "node" | "chain" | "mine" | "validate") {
            return Ok(self.dispatch_local_node(&service, &action, &p, org).await);
        }

        // `cd` / `deploy` routes directly over REST to `/v1/cd/*` (+ `/v1/platform/apps/{app}/diff`)
        // so production CD works regardless of the ingress POST `/v1/mcp` door and covers operator verbs.
        if service == "deploy" || service == "cd" {
            return super::deploy_tool::execute(
                crate::hanzo_api::shared_http_client_ref(),
                &self.api,
                &self.base,
                &action,
                &p,
                args.who.as_deref(),
                org,
            )
            .await;
        }

        // Every networked service needs the bearer; fail fast and clearly.
        let cred = match self.api.credential(args.who.as_deref()) {
            Ok(c) => c,
            Err(why) => return Ok(envelope_err("hanzo", &action, "NOT_AUTHENTICATED", why)),
        };

        let routed = match described {
            Some(what) => self.describe(what, &cred, org).await,
            None => self.ask(&service, &action, &p, &cred, org).await,
        };

        Ok(match routed {
            Ok(v) => v,
            Err(e) => envelope_err("hanzo", &action, "UPSTREAM", e.to_string()),
        })
    }

    // -- auth (local) --------------------------------------------------------

    fn auth(&self, action: &str, args: &HanzoToolArgs) -> Value {
        let named = args.identity.as_deref().map(str::trim).filter(|i| !i.is_empty());
        match action {
            "whoami" => envelope_ok("hanzo", action, self.whoami(args.who.as_deref())),
            // The rows `hanzo auth list --json` prints, less the identities signed out.
            "list" => match self.api.identities() {
                Ok(rows) => envelope_ok("hanzo", action, json!(rows)),
                Err(why) => envelope_err("hanzo", action, "NOT_AUTHENTICATED", why),
            },
            "use" => {
                let Some(id) = named else {
                    hanzo_api::set_using(None);
                    return envelope_ok(
                        "hanzo",
                        action,
                        json!({ "using": null, "scope": "this MCP process only", "message": "This process acts as the hanzo CLI's active identity again." }),
                    );
                };
                // Held, or the CLI's sentence: never an identity this process cannot speak as.
                if let Err(why) = self.api.credential(Some(id)) {
                    return envelope_err("hanzo", action, "NOT_AUTHENTICATED", why);
                }
                hanzo_api::set_using(Some(id.to_string()));
                let mut who = self.whoami(None);
                who["scope"] = json!("this MCP process only");
                who["message"] = json!(format!("This MCP process now acts as {id}. The hanzo CLI's active identity is unchanged."));
                envelope_ok("hanzo", action, who)
            }
            "switch" => {
                let Some(id) = named else {
                    return need(action, "identity (owner or owner/name)");
                };
                match self.api.switch(id) {
                    Ok(said) => {
                        let mut who = self.whoami(None);
                        who["scope"] = json!("global");
                        who["message"] = json!(format!(
                            "The hanzo CLI's active identity is now {id}. This is global: every Hanzo tool and session on this machine acts as {id} from now on.{}",
                            hanzo_api::using().filter(|u| u != id).map(|u| format!(" This MCP process still acts as {u} (auth use with no identity clears that).")).unwrap_or_default()
                        ));
                        who["cli"] = json!(said);
                        envelope_ok("hanzo", action, who)
                    }
                    Err(why) => envelope_err("hanzo", action, "NOT_AUTHENTICATED", why),
                }
            }
            _ => envelope_err(
                "hanzo",
                action,
                "UNKNOWN_ACTION",
                super::no_verb("auth", action, AUTH_VERBS, AUTH_MEANT),
            ),
        }
    }

    /// Who is acting, and how that was decided. Never a token: a key is its prefix.
    fn whoami(&self, who: Option<&str>) -> Value {
        let using = hanzo_api::using();
        let Credential { source, token, named } = match self.api.credential(who) {
            Ok(c) => c,
            Err(why) => {
                return json!({ "authenticated": false, "source": null, "using": using, "message": why });
            }
        };
        let mut out = json!({ "authenticated": true, "source": source.name(), "using": using });
        if source != Source::Login {
            out["key"] = json!(hanzo_api::key_prefix(&token));
            return out;
        }
        let claims = hanzo_api::claims(&token).unwrap_or(Value::Null);
        let claim = |k: &str| claims[k].as_str().filter(|s| !s.is_empty()).map(str::to_string);
        // The key the CLI files it under: the one named, else its active row, else the claims'.
        let identity = named.clone().or_else(|| {
            let rows = self.api.identities().ok()?;
            rows.iter().find(|r| r["active"] == true).and_then(|r| r["key"].as_str().map(str::to_string))
        });
        let identity = identity.or_else(|| Some(format!("{}/{}", claim("owner")?, claim("name")?)));
        out["identity"] = json!(identity);
        out["email"] = json!(claim("email"));
        out["name"] = json!(claim("displayName").or_else(|| claim("name")));
        out["org"] = json!(claim("owner"));
        out["orgs"] = claims.get("orgs").cloned().unwrap_or_else(|| json!([]));
        out
    }

    // -- local hanzod ZAP dispatch (`node`/`chain`/`mine`/`validate`) --------

    async fn dispatch_local_node(
        &self,
        service: &str,
        action: &str,
        p: &Map<String, Value>,
        org: Option<&str>,
    ) -> Value {
        let act = action.trim().to_ascii_lowercase().replace('-', "_");
        let mut payload = p.clone();
        payload.remove("action");

        let route: Option<(&'static str, &'static str, bool)> = match (service, act.as_str()) {
            ("node", "status") => Some(("GET", "/v1/node", false)),
            ("node", "health") => Some(("GET", "/healthz", false)),
            ("node", "share_policy") => Some(("GET", "/v1/node/share-policy", false)),
            ("node", "set_share_policy") => Some(("PUT", "/v1/node/share-policy", true)),
            ("node", "contribute") => Some(("GET", "/v1/node/contribute", false)),
            ("node", "set_contribute") => Some(("PUT", "/v1/node/contribute", true)),
            ("node", "worker") => Some(("GET", "/v1/hanzod/worker", false)),
            ("chain", "status") => Some(("GET", "/v1/chain", false)),
            ("chain", "start") => Some(("PUT", "/v1/chain", true)),
            ("chain", "stop") => Some(("DELETE", "/v1/chain", false)),
            ("chain", "stake") => Some(("POST", "/v1/chain/stake", true)),
            ("mine", "status") => Some(("GET", "/v1/node/mine", false)),
            ("mine", "start") => Some(("PUT", "/v1/node/mine", true)),
            ("mine", "stop") => Some(("DELETE", "/v1/node/mine", false)),
            ("validate", "status") => Some(("GET", "/v1/chain", false)),
            ("validate", "start") => {
                payload.entry("validator".to_string()).or_insert_with(|| json!(true));
                Some(("PUT", "/v1/chain", true))
            }
            ("validate", "stop") => Some(("DELETE", "/v1/chain", false)),
            ("validate", "stake") => Some(("POST", "/v1/chain/stake", true)),
            _ => None,
        };

        let Some((method, path, has_body)) = route else {
            return envelope_err(
                "hanzo",
                action,
                "UNKNOWN_ACTION",
                format!(
                    "{service}: unknown action `{action}`. Verbs: {}",
                    actions_for(service).join(", ")
                ),
            );
        };

        let body_val = if has_body {
            Some(Value::Object(payload))
        } else {
            None
        };

        match self.api.local_node_call(method, path, body_val.as_ref(), org).await {
            Ok(data) => envelope_ok("hanzo", action, data),
            Err(e) => envelope_err("hanzo", action, "UPSTREAM", e.to_string()),
        }
    }

    // -- the fleet ------------------------------------------------------------

    /// call hands one operation to the fleet and returns what it answered.
    ///
    /// There is one address and one request shape, because the fleet already
    /// routes: naming a subsystem and an operation is the whole of what a caller
    /// decides. What this replaced was nine hand-written routers over four hosts,
    /// which had drifted from the API they described — `paas` had become
    /// `platform`, `storage` had become `s3`, and `iam` carried 97 operations
    /// against the handful reachable here.
    async fn ask(&self, service: &str, action: &str, p: &Map<String, Value>, cred: &Credential, org: Option<&str>) -> Result<Value> {
        let client = crate::hanzo_api::shared_http_client_ref();
        Ok(match fleet(client, &self.base, service, action, p, &cred.token, org).await? {
            Ok(result) => envelope_ok("hanzo", action, payload(result)),
            Err(msg) if msg.starts_with("unknown tool") => envelope_err(
                "hanzo",
                action,
                "UNKNOWN_ACTION",
                super::no_verb(service, action, &actions_for(service), &[]),
            ),
            Err(msg) => {
                if service == "task" && super::task_fallback::is_factory_unavailable(&msg) {
                    if let Some(recovered) =
                        super::task_fallback::fallback_fleet_task(client, &self.base, action, p, &cred.token, org).await
                    {
                        return Ok(match recovered {
                            Ok(result) => envelope_ok("hanzo", action, payload(result)),
                            Err(err) => envelope_err("hanzo", action, "REFUSED", err),
                        });
                    }
                }
                envelope_err("hanzo", action, "REFUSED", msg)
            }
        })
    }

    /// What one operation does and takes, in the cloud's words.
    async fn describe(&self, what: Value, cred: &Credential, org: Option<&str>) -> Result<Value> {
        let client = crate::hanzo_api::shared_http_client_ref();
        Ok(match invoke(client, &self.base, "describe", what, &cred.token, org).await? {
            Ok(result) => envelope_ok("hanzo", "describe", payload(result)),
            Err(msg) => envelope_err("hanzo", "describe", "REFUSED", msg),
        })
    }

}

/// One fleet operation over native binary `POST {base}/v1/zap` (`MethodMCP = 0x0021`,
/// when `base` uses canonical portless `zap://<host>.zt` or `HANZO_ZAP_TRANSPORT=1`) or
/// `POST {base}/v1/mcp` over the shared pooled HTTP/2 client: `Ok(Ok(result))`, or
/// `Ok(Err(sentence))` when the fleet refused. Non-canonical `zap://` and retired
/// `zap+pq://` are rejected fail-closed.
pub(crate) async fn fleet(
    client: &reqwest::Client,
    base: &str,
    service: &str,
    op: &str,
    input: &Map<String, Value>,
    token: &str,
    org: Option<&str>,
) -> Result<std::result::Result<Value, String>> {
    invoke(client, base, service, json!({ "op": op, "input": input }), token, org).await
}

/// One tool of the fleet's MCP door, called with its arguments as they are.
async fn invoke(
    client: &reqwest::Client,
    base: &str,
    name: &str,
    arguments: Value,
    token: &str,
    org: Option<&str>,
) -> Result<std::result::Result<Value, String>> {
    let trimmed = base.trim();
    let trimmed_is_zt = crate::zap::parse_canonical_zt_zap(trimmed).is_some();
    let lower = trimmed.to_ascii_lowercase();
    if (!trimmed_is_zt && lower.starts_with("zap://")) || lower.starts_with("zap+pq://") {
        return Err(anyhow::anyhow!(
            "fail-closed: non-canonical ZAP URL is forbidden ({trimmed}); use portless zap://<host>.zt"
        ));
    }
    let zap_override = crate::zap::configured_zap_endpoint();
    if let Some(ref ep) = zap_override {
        let ep_is_zt = crate::zap::parse_canonical_zt_zap(ep).is_some();
        let ep_lower = ep.trim().to_ascii_lowercase();
        if (!ep_is_zt && ep_lower.starts_with("zap://")) || ep_lower.starts_with("zap+pq://") {
            return Err(anyhow::anyhow!(
                "fail-closed: non-canonical ZAP endpoint is forbidden ({ep}); use portless zap://<host>.zt or unix://"
            ));
        }
    }
    let use_zap = trimmed_is_zt
        || zap_override.is_some()
        || std::env::var("HANZO_ZAP_TRANSPORT")
            .ok()
            .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"));

    let params = json!({ "name": name, "arguments": arguments });

    let (status, text) = if use_zap {
        let params_bytes = serde_json::to_vec(&params)?;
        let zap_target = zap_override.as_deref().unwrap_or(trimmed);
        let (status, body) = crate::zap::ZapClient::shared(zap_target)
            .call_mcp(token, org, "tools/call", &params_bytes)
            .await?;
        if status == 401 {
            return Ok(Err(hanzo_api::SIGNED_OUT_TEXT.to_string()));
        }
        (status, String::from_utf8_lossy(&body).into_owned())
    } else {
        let body = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": params,
        });
        let mut req = client
            .post(format!("{}/v1/mcp", trimmed.trim_end_matches('/')))
            .json(&body)
            .bearer_auth(token);
        if let Some(org) = org {
            req = req.header("X-Org-Id", org);
        }
        let resp = req.send().await?;
        let status = u32::from(resp.status().as_u16());
        if status == 401 {
            return Ok(Err(hanzo_api::SIGNED_OUT_TEXT.to_string()));
        }
        (status, resp.text().await?)
    };

    let answer = serde_json::from_str::<Value>(&text);
    if status >= 500 && !answer.as_ref().is_ok_and(|a| a.get("error").is_some()) {
        return Err(hanzo_api::silent(status));
    }
    let answer = answer.unwrap_or_else(|_| json!({ "error": { "message": text } }));
    if let Some(e) = answer.get("error") {
        return Ok(Err(e.get("message").and_then(Value::as_str).unwrap_or("refused").to_string()));
    }
    let result = answer.get("result").cloned().unwrap_or(answer);
    if result.get("isError").and_then(Value::as_bool).unwrap_or(false) {
        let msg = result
            .get("content")
            .and_then(Value::as_array)
            .and_then(|c| c.first())
            .and_then(|f| f.get("text"))
            .and_then(Value::as_str)
            .unwrap_or("refused")
            .to_string();
        return Ok(Err(msg));
    }
    Ok(Ok(result))
}

/// actions_for names a subsystem's operations, read from the generated catalog
/// rather than listed here — a subsystem that gains an operation gains it the
/// day the catalog is regenerated.
fn actions_for(service: &str) -> Vec<&'static str> {
    match service {
        "auth" => AUTH_VERBS.to_vec(),
        "cd" | "deploy" => super::deploy_tool::DEPLOY_ACTIONS.to_vec(),
        "node" => vec![
            "status",
            "health",
            "share_policy",
            "set_share_policy",
            "contribute",
            "set_contribute",
            "worker",
        ],
        "chain" => vec!["status", "start", "stop", "stake"],
        "mine" => vec!["status", "start", "stop"],
        "validate" => vec!["status", "start", "stop", "stake"],
        "vault" => vec!["status", "list", "seal", "sync_lastpass", "totp", "browser_login"],
        "connectors" | "connection" => vec!["list", "request", "view", "act", "configure"],
        "broker" => crate::broker::ACTIONS.to_vec(),
        "crm" => super::crm_tool::CRM_ACTIONS.to_vec(),
        _ => crate::catalog::actions(service),
    }
}

/// Operations that answer with a raw credential, and why an agent is not given them.
fn withheld(service: &str, action: &str) -> Option<&'static str> {
    let action = action.trim().to_ascii_lowercase().replace('-', "_");
    match (service, action.as_str()) {
        ("provider", "get_connection_by_id_token") => Some(
            "a connection's token stays with the cloud broker; run the call through it with hanzo resource=broker action=use",
        ),
        _ => None,
    }
}

/// An org slug, as it is sent in a header.
fn org_ok(org: &str) -> bool {
    org.len() <= 64 && org.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
}

/// How to go on from a service's list of actions. Only the cloud's own operations can be described.
fn hint(service: &str) -> String {
    let call = format!("hanzo(resource=\"{service}\", action=\"<action>\", args={{...}})");
    if crate::catalog::serves(service) {
        format!("Call hanzo(resource=\"describe\", args={{subsystem: \"{service}\", op: \"<action>\"}}) to read what one takes, then {call}")
    } else {
        format!("Call {call}")
    }
}

fn text(p: &Map<String, Value>, key: &str) -> Option<String> {
    p.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

fn need(action: &str, required: &str) -> Value {
    envelope_err("hanzo", action, "INVALID_ARGS", format!("Required: {}", required))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_hanzo_list_resources() {
        let tool = HanzoTool::new();
        let result = tool.execute(HanzoToolArgs::default()).await.unwrap();
        assert_eq!(result["ok"], true);
        assert!(result["data"]["services"].is_array());
    }

    #[tokio::test]
    async fn test_hanzo_resource_help() {
        let tool = HanzoTool::new();
        let result = tool
            .execute(HanzoToolArgs {
                resource: Some("iam".to_string()),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(result["ok"], true);
        assert!(result["data"]["actions"].is_array());
    }

    #[tokio::test]
    async fn a_subsystem_is_named_as_the_fleet_names_it() {
        // The fleet's name is `iam`; `identity` was a second name for it. One
        // name, so an alias is not offered and does not resolve.
        let tool = HanzoTool::new();
        let named = tool
            .execute(HanzoToolArgs { resource: Some("iam".to_string()), ..Default::default() })
            .await
            .unwrap();
        assert_eq!(named["data"]["service"], "iam");

        let aliased = tool
            .execute(HanzoToolArgs { resource: Some("identity".to_string()), ..Default::default() })
            .await
            .unwrap();
        assert_eq!(aliased["ok"], false);
        assert_eq!(aliased["error"]["code"], "UNKNOWN_SERVICE");
    }

    #[tokio::test]
    async fn test_unknown_service() {
        let tool = HanzoTool::new();
        let result = tool
            .execute(HanzoToolArgs {
                resource: Some("nope".to_string()),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(result["ok"], false);
        assert_eq!(result["error"]["code"], "UNKNOWN_SERVICE");
    }

    #[tokio::test]
    async fn test_auth_whoami_is_local() {
        let tool = HanzoTool::new();
        let result = tool
            .execute(HanzoToolArgs {
                resource: Some("auth".to_string()),
                action: Some("whoami".to_string()),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(result["ok"], true);
        assert!(result["data"]["authenticated"].is_boolean());
    }

    #[tokio::test]
    async fn auth_names_its_verbs_and_answers_locally() {
        assert_eq!(actions_for("auth"), AUTH_VERBS);
        let desc = HanzoToolDefinition::schema()["description"].as_str().unwrap().to_string();
        for verb in AUTH_VERBS {
            assert!(desc.contains(verb), "schema description missing {verb}: {desc}");
        }

        let who = HanzoTool::new()
            .execute(HanzoToolArgs {
                resource: Some("auth".to_string()),
                action: Some("whoami".to_string()),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(who["ok"], true);
        assert_eq!(who["meta"]["action"], "whoami");
        assert!(who["data"]["authenticated"].is_boolean());
    }


    // -- who is acting ----------------------------------------------------------

    /// `auth use` is the process's, so the tests that read or set it take turns.
    use crate::hanzo_api::TURNS;

    fn jwt(claims: &Value) -> String {
        use base64::Engine;
        let enc = |v: &Value| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(serde_json::to_vec(v).unwrap());
        format!("{}.{}.signature", enc(&json!({"alg": "RS256"})), enc(claims))
    }

    /// A `hanzo` beside the binary that indexes three identities, two of them live, the active one being hanzo/z.
    #[cfg(unix)]
    fn cli(dir: &std::path::Path) {
        use std::os::unix::fs::PermissionsExt;
        let token = |name: &str| jwt(&json!({"owner": "hanzo", "name": name, "email": format!("{name}@hanzo.ai"), "displayName": name.to_uppercase(),
            "orgs": [{"org": "hanzo", "role": "admin"}, {"org": "lux", "role": "member"}]}));
        let body = format!(
            r#"#!/bin/sh
case "$*" in
  "auth token") echo {z} ;;
  "auth token --as hanzo/a") echo {a} ;;
  "auth token --as hanzo/z") echo {z} ;;
  "auth token --as "*) echo "no stored identity for $4" >&2; exit 1 ;;
  "auth list --json") echo '[{{"key":"admin/a","owner":"admin","subject":"","active":false,"live":false}},{{"key":"hanzo/a","owner":"hanzo","subject":"a@hanzo.ai","active":false,"live":true}},{{"key":"hanzo/z","owner":"hanzo","subject":"z@hanzo.ai","active":true,"live":true}}]' ;;
  "auth switch hanzo/"[az]) echo "Switched to $3" ;;
  *) echo "unknown" >&2; exit 2 ;;
esac
"#,
            z = token("z"),
            a = token("a")
        );
        let path = dir.join("hanzo");
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn tool(base: &str, env: Option<&str>, home: &std::path::Path, beside: &std::path::Path) -> HanzoTool {
        HanzoTool {
            api: HanzoApi::with("https://api.hanzo.ai".into(), env.map(str::to_string), Some(home), Some(beside)),
            base: base.to_string(),
            broker_paths: None,
            broker_agent: None,
        }
    }

    async fn auth(t: &HanzoTool, action: &str, identity: Option<&str>) -> Value {
        t.execute(HanzoToolArgs {
            resource: Some("auth".into()),
            action: Some(action.into()),
            identity: identity.map(str::to_string),
            ..Default::default()
        })
        .await
        .unwrap()
    }

    /// The first request a local server receives, answered with an empty success.
    async fn serve() -> (String, tokio::task::JoinHandle<String>) {
        serve_as("200 OK", r#"{"result":{"content":[]}}"#).await
    }

    /// The first request a local server receives, answered with `status` and `reply`.
    async fn serve_as(status: &'static str, reply: &'static str) -> (String, tokio::task::JoinHandle<String>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let seen = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut raw = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                let n = sock.read(&mut buf).await.unwrap();
                raw.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&raw).to_string();
                if let Some((head, body)) = text.split_once("\r\n\r\n") {
                    let len = head
                        .lines()
                        .find_map(|l| l.to_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap()))
                        .unwrap_or(0);
                    if body.len() >= len {
                        break;
                    }
                }
                if n == 0 {
                    break;
                }
            }
            sock.write_all(format!("HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}", reply.len()).as_bytes()).await.unwrap();
            String::from_utf8_lossy(&raw).to_string()
        });
        (base, seen)
    }

    fn call(args: Value) -> HanzoToolArgs {
        serde_json::from_value(args).unwrap()
    }

    /// `as` picks the identity whose token rides as the bearer, and `org` rides as
    /// `X-Org-Id` without entering the operation's input.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_call_may_name_its_identity_and_its_org() {
        let home = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        cli(bin.path());
        let (base, seen) = serve().await;
        let t = tool(&base, Some("sk-env"), home.path(), bin.path());
        let r = t.execute(call(json!({"resource": "iam", "action": "get_iam_users", "as": "hanzo/a", "org": "lux"}))).await.unwrap();
        assert_eq!(r["ok"], true, "{r}");
        let raw = seen.await.unwrap().to_lowercase();
        let a = jwt(&json!({"owner": "hanzo", "name": "a", "email": "a@hanzo.ai", "displayName": "A",
            "orgs": [{"org": "hanzo", "role": "admin"}, {"org": "lux", "role": "member"}]}));
        assert!(raw.contains(&format!("authorization: bearer {}", a.to_lowercase())), "the named identity's token is the bearer, not the env key");
        assert!(raw.contains("x-org-id: lux"), "{raw}");
        assert!(!raw.contains("\"org\""), "org is the header, not input: {raw}");
        assert!(raw.contains("\"op\":\"get_iam_users\""), "{raw}");
    }

    /// A 401 is `signed out — sign in`, with the sign-in action: never the status, never the server's body.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_401_is_signed_out_and_nothing_else() {
        let _turn = TURNS.lock().unwrap_or_else(|e| e.into_inner());
        let home = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        cli(bin.path());
        let (base, _seen) = serve_as("401 Unauthorized", r#"{"code":"unauthorized","detail":"a validated principal is required","status":401}"#).await;
        let t = tool(&base, Some("sk-dead"), home.path(), bin.path());
        let r = t.execute(call(json!({"resource": "iam", "action": "get_iam_users"}))).await.unwrap();
        assert_eq!((r["ok"].as_bool(), r["error"]["code"].as_str()), (Some(false), Some("SIGNED_OUT")), "{r}");
        let said = r["error"]["message"].as_str().unwrap();
        assert!(said.starts_with("signed out — sign in") && said.contains("hanzo auth login"), "{said}");
        assert!(!said.contains("401") && !said.contains("principal"), "{said}");
    }

    /// The cloud's answer arrives as itself, not as text inside a tool result.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_answer_is_the_operations_own_json() {
        let _turn = TURNS.lock().unwrap_or_else(|e| e.into_inner());
        let home = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        let (base, _seen) = serve_as("200 OK", r#"{"result":{"content":[{"type":"text","text":"{\"runs\":[{\"id\":7}]}"}]}}"#).await;
        let t = tool(&base, Some("sk-test"), home.path(), bin.path());
        let r = t.execute(call(json!({"resource": "ci", "action": "get_ci_runs"}))).await.unwrap();
        assert_eq!(r["data"]["runs"][0]["id"], 7, "{r}");
    }

    /// `describe` is the cloud's own tool, asked with the operation's name; the list of actions says so.
    #[cfg(unix)]
    #[tokio::test]
    async fn describe_says_what_an_operation_takes() {
        let _turn = TURNS.lock().unwrap_or_else(|e| e.into_inner());
        let home = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        let (base, seen) = serve_as("200 OK", r#"{"result":{"content":[{"type":"text","text":"{\"name\":\"get_ci_runs\"}"}]}}"#).await;
        let t = tool(&base, Some("sk-test"), home.path(), bin.path());
        let listed = t.execute(call(json!({"resource": "ci"}))).await.unwrap();
        assert!(listed["data"]["hint"].as_str().unwrap().contains(r#"resource="describe""#), "{listed}");
        let r = t.execute(call(json!({"resource": "describe", "args": {"subsystem": "ci", "op": "get_ci_runs"}}))).await.unwrap();
        assert_eq!(r["data"]["name"], "get_ci_runs", "{r}");
        let raw = seen.await.unwrap();
        let sent: Value = serde_json::from_str(raw.split_once("\r\n\r\n").unwrap().1).unwrap();
        assert_eq!(sent["params"], json!({"name": "describe", "arguments": {"subsystem": "ci", "op": "get_ci_runs"}}));
        let short = t.execute(call(json!({"resource": "describe"}))).await.unwrap();
        assert_eq!(short["error"]["code"], "INVALID_ARGS", "{short}");
    }

    /// A word the cloud has no operation for is answered with the ones it has.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_unknown_operation_names_the_ones_there_are() {
        let _turn = TURNS.lock().unwrap_or_else(|e| e.into_inner());
        let home = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        let (base, _seen) = serve_as("200 OK", r#"{"error":{"code":-32602,"message":"unknown tool: nosuch"}}"#).await;
        let t = tool(&base, Some("sk-test"), home.path(), bin.path());
        let r = t.execute(call(json!({"resource": "ci", "action": "nosuch"}))).await.unwrap();
        assert_eq!(r["error"]["code"], "UNKNOWN_ACTION", "{r}");
        assert!(r["error"]["message"].as_str().unwrap().contains("get_ci_runs"), "{r}");
    }

    /// A gateway's page is not the cloud's word: it says what to do, and is no refusal.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_silent_cloud_says_what_to_do_next() {
        let _turn = TURNS.lock().unwrap_or_else(|e| e.into_inner());
        for (status, page) in [("502 Bad Gateway", "error code: 502"), ("503 Service Unavailable", r#"{"detail":"down"}"#)] {
            let home = tempfile::tempdir().unwrap();
            let bin = tempfile::tempdir().unwrap();
            let (base, _seen) = serve_as(status, page).await;
            let t = tool(&base, Some("sk-test"), home.path(), bin.path());
            let r = t.execute(call(json!({"resource": "ci", "action": "get_ci_runs"}))).await.unwrap();
            assert_eq!(r["error"]["code"], "UPSTREAM", "{r}");
            assert!(r["error"]["message"].as_str().unwrap().contains("repeat a read"), "{r}");
        }
    }

    /// Without `as` or `org`, the env key rides and no org header is sent.
    #[cfg(unix)]
    #[tokio::test]
    async fn without_them_the_key_rides_alone() {
        let _turn = TURNS.lock().unwrap_or_else(|e| e.into_inner());
        let home = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        cli(bin.path());
        let (base, seen) = serve().await;
        let t = tool(&base, Some("sk-env"), home.path(), bin.path());
        let r = t.execute(call(json!({"resource": "iam", "action": "get_iam_users"}))).await.unwrap();
        assert_eq!(r["ok"], true, "{r}");
        let raw = seen.await.unwrap().to_lowercase();
        assert!(raw.contains("authorization: bearer sk-env"), "{raw}");
        assert!(!raw.contains("x-org-id"), "{raw}");
    }

    /// An identity the CLI does not hold, or an org that is not a slug, is refused before any request.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_bad_identity_or_org_is_refused_before_the_network() {
        let home = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        cli(bin.path());
        let t = tool("http://127.0.0.1:1", Some("sk-env"), home.path(), bin.path());
        let r = t.execute(call(json!({"resource": "iam", "action": "x", "as": "nobody"}))).await.unwrap();
        assert_eq!((r["ok"].as_bool(), r["error"]["code"].as_str()), (Some(false), Some("NOT_AUTHENTICATED")));
        assert!(r["error"]["message"].as_str().unwrap().contains("no stored identity for nobody"), "{r}");
        let r = t.execute(call(json!({"resource": "iam", "action": "x", "org": "a b\r\nx: y"}))).await.unwrap();
        assert_eq!(r["error"]["code"], "INVALID_ARGS");
    }

    /// whoami names the source, the identity, the person and the orgs, and holds no token.
    #[cfg(unix)]
    #[tokio::test]
    async fn whoami_says_who_and_never_the_token() {
        let _turn = TURNS.lock().unwrap_or_else(|e| e.into_inner());
        let home = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        cli(bin.path());

        let r = auth(&tool("http://127.0.0.1:1", None, home.path(), bin.path()), "whoami", None).await;
        assert_eq!(r["ok"], true);
        assert_eq!(r["meta"]["action"], "whoami");
        let d = &r["data"];
        assert_eq!((d["source"].as_str(), d["identity"].as_str(), d["email"].as_str(), d["name"].as_str(), d["org"].as_str()), (Some("login"), Some("hanzo/z"), Some("z@hanzo.ai"), Some("Z"), Some("hanzo")));
        assert_eq!(d["orgs"], json!([{"org": "hanzo", "role": "admin"}, {"org": "lux", "role": "member"}]));
        assert!(d["using"].is_null());
        let wrote = r.to_string();
        assert!(!wrote.contains("eyJ") && !wrote.contains("signature"), "no token in {wrote}");

        // An env key: its prefix and nothing of the rest.
        let r = auth(&tool("http://127.0.0.1:1", Some("sk-secretvalue"), home.path(), bin.path()), "whoami", None).await;
        assert_eq!((r["data"]["source"].as_str(), r["data"]["key"].as_str()), (Some("env"), Some("sk-…")));
        assert!(!r.to_string().contains("secretvalue"));

        // Nothing at all: no login, and a config.json apiKey is not a credential.
        let bare = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(bare.path().join(".hanzo")).unwrap();
        std::fs::write(bare.path().join(".hanzo").join("config.json"), r#"{"apiKey":"sk-legacyvalue"}"#).unwrap();
        let none = tempfile::tempdir().unwrap();
        let r = auth(&tool("http://127.0.0.1:1", None, bare.path(), none.path()), "whoami", None).await;
        assert_eq!((r["ok"].as_bool(), r["data"]["authenticated"].as_bool(), r["data"]["source"].is_null()), (Some(true), Some(false), true));
        assert!(!r.to_string().contains("legacyvalue"));
    }

    /// list is the CLI's rows; use is this process's; switch is the CLI's, and says it is global.
    #[cfg(unix)]
    #[tokio::test]
    async fn list_use_and_switch() {
        let _turn = TURNS.lock().unwrap_or_else(|e| e.into_inner());
        let home = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        cli(bin.path());
        let t = tool("http://127.0.0.1:1", None, home.path(), bin.path());

        // Only the identities the CLI holds a usable credential for; admin/a is indexed, signed out.
        let r = auth(&t, "list", None).await;
        let keys: Vec<&str> = r["data"].as_array().unwrap().iter().filter_map(|i| i["key"].as_str()).collect();
        assert_eq!(keys, ["hanzo/a", "hanzo/z"]);
        assert_eq!(r["data"][1]["active"], true, "the rows are the CLI's, unchanged");

        let r = auth(&t, "use", Some("hanzo/a")).await;
        assert_eq!((r["data"]["identity"].as_str(), r["data"]["name"].as_str(), r["data"]["using"].as_str()), (Some("hanzo/a"), Some("A"), Some("hanzo/a")));
        assert_eq!(r["data"]["scope"], "this MCP process only");
        assert!(r["data"]["message"].as_str().unwrap().contains("CLI's active identity is unchanged"));
        // Every later call in this process now acts as it, without saying so.
        assert_eq!(auth(&t, "whoami", None).await["data"]["identity"], "hanzo/a");

        let r = auth(&t, "use", Some("nobody")).await;
        assert_eq!(r["error"]["code"], "NOT_AUTHENTICATED");
        assert_eq!(auth(&t, "whoami", None).await["data"]["identity"], "hanzo/a", "a refused use changes nothing");

        let r = auth(&t, "switch", Some("hanzo/z")).await;
        assert_eq!(r["data"]["scope"], "global");
        let said = r["data"]["message"].as_str().unwrap();
        assert!(said.contains("global") && said.contains("every Hanzo tool and session on this machine"), "{said}");
        assert!(said.contains("still acts as hanzo/a"), "this process kept its own choice: {said}");
        let said = auth(&t, "switch", Some("hanzo/a")).await["data"]["message"].as_str().unwrap().to_string();
        assert!(!said.contains("still acts"), "nothing to add when they agree: {said}");
        assert_eq!(auth(&t, "switch", None).await["error"]["code"], "INVALID_ARGS");

        let r = auth(&t, "use", None).await;
        assert!(r["data"]["using"].is_null());
        assert!(hanzo_api::using().is_none());
    }

    /// A word that is no verb is refused in one line that names the verb to use and lists the verbs.
    #[tokio::test]
    async fn an_unknown_auth_verb_names_the_right_one() {
        let t = HanzoTool::new();
        for (word, hint) in [("show", "use `whoami`"), ("status", "use `whoami`"), ("logout", "run `hanzo auth logout`")] {
            let r = auth(&t, word, None).await;
            assert_eq!(r["error"]["code"], "UNKNOWN_ACTION", "{r}");
            let said = r["error"]["message"].as_str().unwrap();
            assert!(!said.contains('\n'), "{said}");
            assert!(said.starts_with(&format!("auth: no verb `{word}`; ")) && said.contains(&format!("{hint}. Verbs: ")), "{said}");
            assert!(said.ends_with("Verbs: whoami, list, switch, use"), "{said}");
        }
        let said = auth(&t, "frobnicate", None).await["error"]["message"].as_str().unwrap().to_string();
        assert_eq!(said, "auth: no verb `frobnicate`. Verbs: whoami, list, switch, use");
        assert_eq!(actions_for("auth"), AUTH_VERBS);
    }

    #[test]
    fn the_services_are_the_fleets() {
        // What this tool offers is what cloud generated, not a list kept here.
        let s = services();
        assert!(s.contains(&"iam"), "iam is served");
        assert!(s.contains(&"platform"), "platform is the name paas became");
        assert!(!s.contains(&"paas"), "paas is the name the fleet left behind");
        assert!(s.contains(&"auth"), "auth is answered locally and stays");
        assert!(s.len() > 100, "expected the fleet, got {}", s.len());
    }

    #[test]
    fn an_action_is_the_fleets_operation() {
        assert!(actions_for("iam").contains(&"get_iam_users"));
        // Withheld once, in cloud, and absent here because of it.
        assert!(!actions_for("iam").contains(&"post_iam_users"));
    }

    #[test]
    fn a_retired_alias_no_longer_redirects() {
        // These aliases pointed at the OLD names, so they mapped a caller off the
        // surface the fleet serves. Spelling is normalised; nothing is renamed.
        assert_eq!(resolve_service(" Platform "), "platform");
        assert_eq!(resolve_service("zero-trust"), "zero_trust");
    }

    #[tokio::test]
    async fn deploy_and_cd_route_over_direct_rest() {
        let _turn = TURNS.lock().unwrap_or_else(|e| e.into_inner());
        let home = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        let (base, seen) = serve_as("200 OK", r#"{"installed":true,"applications":[{"name":"universe-cd"}]}"#).await;
        let t = tool(&base, Some("sk-admin"), home.path(), bin.path());
        let r = t.execute(call(json!({"resource": "cd", "action": "gitops"}))).await.unwrap();
        assert_eq!(r["ok"], true, "{r}");
        assert_eq!(r["data"]["installed"], true);
        let req = seen.await.unwrap();
        assert!(req.starts_with("GET /v1/cd HTTP/1.1"), "{req}");

        let help = t.execute(call(json!({"resource": "deploy"}))).await.unwrap();
        assert_eq!(help["ok"], true);
        let acts = help["data"]["actions"].as_array().unwrap();
        assert!(acts.iter().any(|a| a == "gitops") && acts.iter().any(|a| a == "sync") && acts.iter().any(|a| a == "reconcile"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn node_chain_mine_validate_dispatch_over_local_hanzod_zap_sock() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::UnixListener;

        let _turn = TURNS.lock().unwrap_or_else(|e| e.into_inner());
        const GOLDEN_OK: &[u8] = &[
            0x5a, 0x41, 0x50, 0x00, 0x01, 0x00, 0x00, 0x02, 0x10, 0x00, 0x00, 0x00, 0x81, 0x00, 0x00,
            0x00, 0xc8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x28, 0x00, 0x00, 0x00, 0x02, 0x00,
            0x00, 0x00, 0x22, 0x00, 0x00, 0x00, 0x08, 0x00, 0x00, 0x00, 0x22, 0x00, 0x00, 0x00, 0x28,
            0x00, 0x00, 0x00, 0x42, 0x00, 0x00, 0x00, 0x0f, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x4f, 0x4b, 0x48, 0x54, 0x54, 0x50, 0x2f, 0x31, 0x2e, 0x31, 0x01,
            0x00, 0x00, 0x00, 0x0c, 0x00, 0x00, 0x00, 0x43, 0x6f, 0x6e, 0x74, 0x65, 0x6e, 0x74, 0x2d,
            0x54, 0x79, 0x70, 0x65, 0x10, 0x00, 0x00, 0x00, 0x61, 0x70, 0x70, 0x6c, 0x69, 0x63, 0x61,
            0x74, 0x69, 0x6f, 0x6e, 0x2f, 0x6a, 0x73, 0x6f, 0x6e, 0x7b, 0x22, 0x73, 0x74, 0x61, 0x74,
            0x75, 0x73, 0x22, 0x3a, 0x22, 0x6f, 0x6b, 0x22, 0x7d,
        ];

        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("hanzod.zap.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        let srv = tokio::spawn(async move {
            let mut seen_frames = Vec::new();
            for _ in 0..4 {
                let (mut conn, _) = listener.accept().await.unwrap();
                let mut pfx = [0u8; 4];
                conn.read_exact(&mut pfx).await.unwrap();
                let len = u32::from_be_bytes(pfx) as usize;
                let mut req = vec![0u8; len];
                conn.read_exact(&mut req).await.unwrap();
                seen_frames.push(String::from_utf8_lossy(&req).into_owned());
                conn.write_all(&(GOLDEN_OK.len() as u32).to_be_bytes()).await.unwrap();
                conn.write_all(GOLDEN_OK).await.unwrap();
            }
            seen_frames
        });

        let prev = std::env::var("HANZO_DATA_DIR").ok();
        std::env::set_var("HANZO_DATA_DIR", dir.path());

        let t = HanzoTool::new();
        for (svc, act) in [
            ("node", "status"),
            ("chain", "status"),
            ("mine", "status"),
            ("validate", "start"),
        ] {
            let r = t
                .execute(call(json!({ "resource": svc, "action": act })))
                .await
                .unwrap();
            assert_eq!(r["ok"], true, "{svc}/{act}: {r}");
            assert_eq!(r["data"]["status"], "ok");
        }

        match prev {
            Some(v) => std::env::set_var("HANZO_DATA_DIR", v),
            None => std::env::remove_var("HANZO_DATA_DIR"),
        }

        let frames = srv.await.unwrap();
        assert!(frames[0].contains("/v1/node"), "{}", frames[0]);
        assert!(frames[1].contains("/v1/chain"), "{}", frames[1]);
        assert!(frames[2].contains("/v1/node/mine"), "{}", frames[2]);
        assert!(frames[3].contains("/v1/chain") && frames[3].contains("\"validator\":true"), "{}", frames[3]);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn get_task_projects_falls_back_when_factory_is_unavailable() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let _turn = TURNS.lock().unwrap_or_else(|e| e.into_inner());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let srv = tokio::spawn(async move {
            let mut paths = Vec::new();
            for _ in 0..3 {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut raw = Vec::new();
                let mut buf = [0u8; 4096];
                loop {
                    let n = sock.read(&mut buf).await.unwrap();
                    raw.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&raw).to_string();
                    if let Some((head, body)) = text.split_once("\r\n\r\n") {
                        let len = head
                            .lines()
                            .find_map(|l| {
                                l.to_lowercase()
                                    .strip_prefix("content-length:")
                                    .and_then(|v| v.trim().parse::<usize>().ok())
                            })
                            .unwrap_or(0);
                        if body.len() >= len {
                            break;
                        }
                    }
                    if n == 0 {
                        break;
                    }
                }
                let req = String::from_utf8_lossy(&raw).to_string();
                let line = req.lines().next().unwrap_or("").to_string();
                paths.push(line.clone());
                let (status, body) = if line.starts_with("POST /v1/mcp ") {
                    (
                        "200 OK",
                        r#"{"jsonrpc":"2.0","id":1,"result":{"content":[{"type":"text","text":"Factory unavailable"}],"isError":true}}"#,
                    )
                } else if line.starts_with("GET /v1/task/issues?") {
                    (
                        "200 OK",
                        r#"{"issues":[{"project":"HCC","number":1,"kind":"epic","source":"team","repo":"","title":"Track 0","status":"done","priority":"urgent","assignee":"neo","url":""},{"project":"AGT","number":2,"kind":"issue","source":"git","repo":"cli","title":"Audit","status":"todo","priority":"none","assignee":"hanzo","url":""}],"count":2}"#,
                    )
                } else if line.starts_with("GET /v1/git/repos?") {
                    (
                        "200 OK",
                        r#"{"data":[{"id":"repo_1","org":"hanzo","name":"mcp","createdAt":"2026-12-25T16:01:25Z","updatedAt":"2026-12-25T16:01:25Z"}]}"#,
                    )
                } else {
                    ("404 Not Found", r#"{"error":"not found"}"#)
                };
                let reply = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                sock.write_all(reply.as_bytes()).await.unwrap();
            }
            paths
        });

        let home = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        let t = tool(&base, Some("sk-test"), home.path(), bin.path());
        let r = t
            .execute(call(json!({
                "resource": "task",
                "action": "get_task_projects",
                "org": "hanzo"
            })))
            .await
            .unwrap();
        assert_eq!(r["ok"], true, "{r}");
        let projects = r["data"].as_array().unwrap();
        let keys: Vec<&str> = projects.iter().filter_map(|p| p["key"].as_str()).collect();
        assert_eq!(keys, vec!["AGT", "HCC", "mcp"]);

        let paths = srv.await.unwrap();
        assert!(paths.iter().any(|p| p.starts_with("POST /v1/mcp ")));
        assert!(paths.iter().any(|p| p.starts_with("GET /v1/task/issues?")));
        assert!(paths.iter().any(|p| p.starts_with("GET /v1/git/repos?")));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn get_task_projects_preserves_refusal_when_fallbacks_also_fail() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let _turn = TURNS.lock().unwrap_or_else(|e| e.into_inner());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let srv = tokio::spawn(async move {
            for _ in 0..3 {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut raw = Vec::new();
                let mut buf = [0u8; 4096];
                loop {
                    let n = sock.read(&mut buf).await.unwrap();
                    raw.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&raw).to_string();
                    if let Some((head, body)) = text.split_once("\r\n\r\n") {
                        let len = head
                            .lines()
                            .find_map(|l| {
                                l.to_lowercase()
                                    .strip_prefix("content-length:")
                                    .and_then(|v| v.trim().parse::<usize>().ok())
                            })
                            .unwrap_or(0);
                        if body.len() >= len {
                            break;
                        }
                    }
                    if n == 0 {
                        break;
                    }
                }
                let req = String::from_utf8_lossy(&raw).to_string();
                let line = req.lines().next().unwrap_or("");
                let (status, body) = if line.starts_with("POST /v1/mcp ") {
                    (
                        "200 OK",
                        r#"{"jsonrpc":"2.0","id":1,"result":{"content":[{"type":"text","text":"Factory unavailable"}],"isError":true}}"#,
                    )
                } else {
                    ("503 Service Unavailable", r#"{"detail":"down"}"#)
                };
                let reply = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                sock.write_all(reply.as_bytes()).await.unwrap();
            }
        });

        let home = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        let t = tool(&base, Some("sk-test"), home.path(), bin.path());
        let r = t
            .execute(call(json!({
                "resource": "task",
                "action": "get_task_projects"
            })))
            .await
            .unwrap();
        assert_eq!(r["ok"], false, "{r}");
        assert_eq!(r["error"]["code"], "REFUSED");
        assert_eq!(r["error"]["message"], "Factory unavailable");
        srv.await.unwrap();
    }
}
