//! Connections to outside accounts, through Hanzo Cloud's existing connection broker
//! (`plugin/provider` in hanzoai/cloud, reached as the fleet's `provider` subsystem).
//!
//! The OAuth token lives in the cloud and stays there. The broker never asks for it
//! (`GET /v1/connection/{id}/token` is not called, and the `hanzo` router refuses it to agents):
//! a call through a connection is `POST /v1/provider/{provider}/run`, which the cloud makes with
//! the token it holds. What is kept here is the connection's id, provider, status and expiry.
//!
//! - `connect`: starts the device flow (`POST /v1/connection/{provider}/device`). The person opens
//!   `verifyUrl` and types `userCode`; finishing it there is their consent.
//! - `poll`: `POST /v1/connection/{provider}/device/{flow}/poll` until `status` is `connected`.
//! - `reconnect`: `POST /v1/connection/{id}/refresh`; also done by itself when a call finds the
//!   connection expired, or the cloud answers that it has.
//! - `revoke`: marked revoked here first (so it is enforced at once, offline or not) and every
//!   agent's grant on it removed; then `DELETE /v1/connection/{id}`.
//! - In private mode every one of these that would reach the cloud is refused, and says so.

use serde_json::{json, Map, Value};

use super::state::ConnectionStatus;
use crate::hanzo_api::HanzoApi;

pub struct Cloud {
    client: reqwest::Client,
    base: String,
    api: HanzoApi,
}

impl Cloud {
    pub fn from_env() -> Self {
        Self::at(&std::env::var("HANZO_API_URL").unwrap_or_else(|_| "https://api.hanzo.ai".into()))
    }

    /// The cloud at `base` (`https://api.hanzo.ai`), with this process's Hanzo credential.
    pub fn at(base: &str) -> Self {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .user_agent(concat!("hanzo-mcp/", env!("CARGO_PKG_VERSION")))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            client,
            base: base.to_string(),
            api: HanzoApi::from_env(),
        }
    }

    pub fn api(&self) -> &HanzoApi {
        &self.api
    }

    /// One `provider` operation; the operation's answer, or the sentence it was refused with.
    pub async fn call(&self, op: &str, input: Value) -> Result<Value, String> {
        let cred = self.api.credential(None)?;
        let input = match input {
            Value::Object(m) => m,
            _ => Map::new(),
        };
        match crate::tools::hanzo_tool::fleet(&self.client, &self.base, "provider", op, &input, &cred.token, None).await {
            Ok(Ok(result)) => Ok(payload(result)),
            Ok(Err(msg)) => Err(msg),
            Err(e) => Err(format!("cloud unreachable: {e}")),
        }
    }
}

/// The operation's own JSON inside an MCP `CallToolResult`: `structuredContent`, else the first
/// text block when it is JSON, else the result as it came.
pub fn payload(result: Value) -> Value {
    if let Some(s) = result.get("structuredContent") {
        return s.clone();
    }
    if let Some(text) = result
        .get("content")
        .and_then(Value::as_array)
        .and_then(|c| c.first())
        .and_then(|b| b.get("text"))
        .and_then(Value::as_str)
    {
        if let Ok(v) = serde_json::from_str::<Value>(text) {
            return v;
        }
    }
    result
}

/// A provider id as the cloud spells it.
pub fn provider_ok(p: &str) -> bool {
    !p.is_empty() && p.len() <= 64 && p.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "_-".contains(c))
}

/// Whether a refusal says the connection's credential has lapsed, so a refresh may recover it.
pub fn says_expired(msg: &str) -> bool {
    let m = msg.to_ascii_lowercase();
    m.contains("expired") || m.contains("401") || m.contains("invalid_grant") || m.contains("token is not valid")
}

/// The connector record inside a poll or refresh answer.
pub fn connector(answer: &Value) -> Option<(String, Option<String>)> {
    let c = answer.get("connector")?;
    let id = c.get("id").and_then(Value::as_str)?.to_string();
    let exp = c
        .get("expiresAt")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    Some((id, exp))
}

/// The device-flow start answer as the agent may see it: where the person goes and what they
/// type. The flow handle is kept locally for polling.
pub fn device_view(answer: &Value) -> Value {
    json!({
        "verifyUrl": answer.get("verifyUrl"),
        "userCode": answer.get("userCode"),
        "expiresAt": answer.get("expiresAt"),
        "interval": answer.get("interval"),
        "next": "Ask the person to open verifyUrl and enter userCode, then call broker action=poll with the same provider.",
    })
}

pub fn status_str(s: ConnectionStatus) -> &'static str {
    match s {
        ConnectionStatus::Pending => "pending",
        ConnectionStatus::Active => "active",
        ConnectionStatus::Revoked => "revoked",
    }
}
