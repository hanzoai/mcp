//! Org-wide inter-agent messaging tool (`msg`, HIP-0300).
//!
//! Coordinates messaging across all agents, local CLI sessions, cloud `/v1/dev`
//! cells, and machines in the caller's organization over `/v1/agents/msg`:
//!
//!   send       POST /v1/agents/msg              send a message to a peer, channel, or thread
//!   inbox      GET  /v1/agents/msg              list/filter inbox messages
//!   read       GET  /v1/agents/msg              alias of inbox
//!   reply      POST /v1/agents/msg/{id}/reply   reply to a message or thread
//!   broadcast  POST /v1/agents/msg/broadcast    broadcast across a channel or org
//!   ack        POST /v1/agents/msg/{id}/ack     acknowledge one or more messages
//!   channels   GET  /v1/agents/msg/channels     list available org messaging channels

use anyhow::Result;
use async_trait::async_trait;
use reqwest::Method;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use super::{envelope_err, envelope_ok, refused};
use crate::hanzo_api::{HanzoApi, NO_KEY};
use crate::{MCPTool, ToolResult};

const TOOL: &str = "msg";

pub const MSG_ACTIONS: &[&str] = &[
    "send",
    "inbox",
    "read",
    "reply",
    "broadcast",
    "ack",
    "channels",
];

const DESCRIPTION: &str = "Org-wide inter-agent messaging across all agents, local CLI sessions, cloud /v1/dev cells, and machines in your organization (/v1/agents/msg). \
send {body, to?, channel?, thread_id?, role?, from?, machine?, metadata?} posts a message; \
inbox/read {channel?, to?, since?, unread_only?, limit?, thread_id?} reads messages; \
reply {id|thread_id, body, from?, role?} replies in thread; \
broadcast {body, channel?, from?, role?, machine?} broadcasts across a channel or org; \
ack {id|ids} acknowledges receipt; \
channels lists org channels.";

#[derive(Debug, PartialEq)]
struct Request {
    method: Method,
    path: String,
    query: Vec<(&'static str, String)>,
    body: Option<Value>,
}

#[derive(Debug, Default, Deserialize)]
struct MsgArgs {
    action: Option<String>,
    #[serde(alias = "message_id", alias = "msg_id")]
    id: Option<String>,
    ids: Option<Vec<String>>,
    to: Option<String>,
    channel: Option<String>,
    #[serde(alias = "text", alias = "message")]
    body: Option<String>,
    #[serde(alias = "threadId")]
    thread_id: Option<String>,
    role: Option<String>,
    from: Option<String>,
    machine: Option<String>,
    metadata: Option<Value>,
    since: Option<String>,
    #[serde(alias = "unreadOnly")]
    unread_only: Option<bool>,
    limit: Option<Value>,
}

fn said(v: &Option<String>) -> Option<&str> {
    v.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

fn validate_id<'a>(field: &str, raw: Option<&'a str>) -> std::result::Result<&'a str, String> {
    let s = raw
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("{field} required"))?;
    let clean = s
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':'))
        && !s.chars().all(|c| c == '.');
    if clean {
        Ok(s)
    } else {
        Err(format!("{field} {s:?} is not a valid identifier"))
    }
}

fn positive_int(field: &str, raw: Option<&Value>) -> std::result::Result<Option<i64>, String> {
    match raw {
        None | Some(Value::Null) => Ok(None),
        Some(v) => match v.as_i64() {
            Some(n) if n > 0 => Ok(Some(n)),
            _ => Err(format!("{field} must be a positive integer (> 0)")),
        },
    }
}

fn insert_metadata(
    body: &mut Map<String, Value>,
    raw: &Option<Value>,
) -> std::result::Result<(), String> {
    if let Some(meta) = raw {
        if !meta.is_null() {
            if !meta.is_object() {
                return Err("metadata must be a JSON object".into());
            }
            body.insert("metadata".into(), meta.clone());
        }
    }
    Ok(())
}

fn ack_targets(args: &MsgArgs) -> std::result::Result<Vec<String>, String> {
    let mut targets = Vec::new();
    if let Some(raw_id) = said(&args.id) {
        let id = validate_id("id", Some(raw_id))?;
        targets.push(id.to_string());
    }
    if let Some(raw_ids) = &args.ids {
        for raw in raw_ids {
            let id = validate_id("ids", Some(raw.as_str()))?;
            if !targets.iter().any(|existing| existing == id) {
                targets.push(id.to_string());
            }
        }
    }
    if targets.is_empty() {
        return Err("id or ids required".into());
    }
    Ok(targets)
}

fn plan_requests(
    args: &MsgArgs,
) -> std::result::Result<(String, Vec<(Option<String>, Request)>), String> {
    let action = args.action.as_deref().unwrap_or("").trim().to_lowercase();
    let planned = match action.as_str() {
        "send" => {
            let text = said(&args.body).ok_or("body required")?;
            let mut body = Map::new();
            body.insert("body".into(), json!(text));
            for (key, value) in [
                ("to", said(&args.to)),
                ("channel", said(&args.channel)),
                ("thread_id", said(&args.thread_id)),
                ("role", said(&args.role)),
                ("from", said(&args.from)),
                ("machine", said(&args.machine)),
            ] {
                if let Some(v) = value {
                    body.insert(key.into(), json!(v));
                }
            }
            insert_metadata(&mut body, &args.metadata)?;
            vec![(
                None,
                Request {
                    method: Method::POST,
                    path: "/v1/agents/msg".into(),
                    query: vec![],
                    body: Some(Value::Object(body)),
                },
            )]
        }
        "inbox" | "read" => {
            let mut query = Vec::new();
            for (key, value) in [
                ("channel", said(&args.channel)),
                ("to", said(&args.to)),
                ("since", said(&args.since)),
            ] {
                if let Some(v) = value {
                    query.push((key, v.to_string()));
                }
            }
            if let Some(unread) = args.unread_only {
                query.push(("unread_only", unread.to_string()));
            }
            if let Some(limit) = positive_int("limit", args.limit.as_ref())? {
                query.push(("limit", limit.to_string()));
            }
            if let Some(thread_id) = said(&args.thread_id) {
                query.push(("thread_id", thread_id.to_string()));
            }
            vec![(
                None,
                Request {
                    method: Method::GET,
                    path: "/v1/agents/msg".into(),
                    query,
                    body: None,
                },
            )]
        }
        "reply" => {
            let target = if args.id.as_deref().is_some_and(|s| !s.trim().is_empty()) {
                validate_id("id", args.id.as_deref())?
            } else {
                validate_id("id or thread_id", args.thread_id.as_deref())?
            };
            let text = said(&args.body).ok_or("body required")?;
            let mut body = Map::new();
            body.insert("body".into(), json!(text));
            for (key, value) in [
                ("thread_id", said(&args.thread_id)),
                ("from", said(&args.from)),
                ("role", said(&args.role)),
                ("machine", said(&args.machine)),
            ] {
                if let Some(v) = value {
                    body.insert(key.into(), json!(v));
                }
            }
            insert_metadata(&mut body, &args.metadata)?;
            vec![(
                Some(target.to_string()),
                Request {
                    method: Method::POST,
                    path: format!("/v1/agents/msg/{target}/reply"),
                    query: vec![],
                    body: Some(Value::Object(body)),
                },
            )]
        }
        "broadcast" => {
            let text = said(&args.body).ok_or("body required")?;
            let mut body = Map::new();
            body.insert("body".into(), json!(text));
            for (key, value) in [
                ("channel", said(&args.channel)),
                ("from", said(&args.from)),
                ("role", said(&args.role)),
                ("machine", said(&args.machine)),
            ] {
                if let Some(v) = value {
                    body.insert(key.into(), json!(v));
                }
            }
            insert_metadata(&mut body, &args.metadata)?;
            vec![(
                None,
                Request {
                    method: Method::POST,
                    path: "/v1/agents/msg/broadcast".into(),
                    query: vec![],
                    body: Some(Value::Object(body)),
                },
            )]
        }
        "ack" => {
            let targets = ack_targets(args)?;
            targets
                .into_iter()
                .map(|id| {
                    let path = format!("/v1/agents/msg/{id}/ack");
                    (
                        Some(id),
                        Request {
                            method: Method::POST,
                            path,
                            query: vec![],
                            body: Some(json!({})),
                        },
                    )
                })
                .collect()
        }
        "channels" => vec![(
            None,
            Request {
                method: Method::GET,
                path: "/v1/agents/msg/channels".into(),
                query: vec![],
                body: None,
            },
        )],
        "" => {
            return Err(format!(
                "action required: one of {}",
                MSG_ACTIONS.join(", ")
            ))
        }
        other => {
            return Err(format!(
                "unknown action {other:?}: one of {}",
                MSG_ACTIONS.join(", ")
            ))
        }
    };
    Ok((action, planned))
}

fn encode_query_value(v: &str) -> String {
    v.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn format_path(req: &Request) -> String {
    if req.query.is_empty() {
        return req.path.clone();
    }
    let query: Vec<String> = req
        .query
        .iter()
        .map(|(k, v)| format!("{k}={}", encode_query_value(v)))
        .collect();
    format!("{}?{}", req.path, query.join("&"))
}

pub struct MsgTool {
    api: HanzoApi,
}

impl MsgTool {
    pub fn new() -> Self {
        Self {
            api: HanzoApi::from_env(),
        }
    }

    pub fn schema() -> Value {
        json!({
            "name": TOOL,
            "description": DESCRIPTION,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": MSG_ACTIONS,
                        "description": "Messaging action: send | inbox | read | reply | broadcast | ack | channels"
                    },
                    "id": {
                        "type": "string",
                        "description": "Message ID for reply or ack (aliases: message_id, msg_id)"
                    },
                    "ids": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Multiple message IDs to acknowledge (ack)"
                    },
                    "to": {
                        "type": "string",
                        "description": "Recipient agent, session, or machine (send, inbox, read)"
                    },
                    "channel": {
                        "type": "string",
                        "description": "Org channel name (send, inbox, read, broadcast)"
                    },
                    "body": {
                        "type": "string",
                        "description": "Message body (send, reply, broadcast; aliases: text, message)"
                    },
                    "thread_id": {
                        "type": "string",
                        "description": "Thread identifier (send, inbox, read, reply)"
                    },
                    "role": {
                        "type": "string",
                        "description": "Agent role metadata (send, reply, broadcast)"
                    },
                    "from": {
                        "type": "string",
                        "description": "Sender identifier (send, reply, broadcast)"
                    },
                    "machine": {
                        "type": "string",
                        "description": "Origin or target machine identifier (send, reply, broadcast)"
                    },
                    "metadata": {
                        "type": "object",
                        "description": "Structured metadata object attached to the message (send, reply, broadcast)"
                    },
                    "since": {
                        "type": "string",
                        "description": "Timestamp or cursor to filter messages after (inbox, read)"
                    },
                    "unread_only": {
                        "type": "boolean",
                        "description": "Only return unacknowledged messages (inbox, read)"
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Maximum number of messages to return (inbox, read)"
                    }
                },
                "required": ["action"]
            }
        })
    }
}

impl Default for MsgTool {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl MCPTool for MsgTool {
    fn name(&self) -> &str {
        TOOL
    }

    fn description(&self) -> &str {
        DESCRIPTION
    }

    fn parameters(&self) -> Value {
        Self::schema()["inputSchema"].clone()
    }

    async fn execute(&self, params: Value) -> Result<ToolResult> {
        let action_hint = params
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase();
        let args: MsgArgs = match serde_json::from_value(params) {
            Ok(a) => a,
            Err(e) => {
                return Ok(ToolResult::ok(envelope_err(
                    TOOL,
                    &action_hint,
                    "INVALID_ARGS",
                    format!("invalid arguments: {e}"),
                )));
            }
        };
        let (action, requests) = match plan_requests(&args) {
            Ok(planned) => planned,
            Err(message) => {
                return Ok(ToolResult::ok(envelope_err(
                    TOOL,
                    &action_hint,
                    "INVALID_ARGS",
                    message,
                )));
            }
        };

        if let Err(msg) = self.api.require_key() {
            let (code, message) = if msg == NO_KEY {
                (
                    "SIGNED_OUT",
                    format!(
                        "{msg} (offline/local-mesh fallback unavailable without org credentials)"
                    ),
                )
            } else {
                ("NO_API_KEY", msg)
            };
            return Ok(ToolResult::ok(envelope_err(TOOL, &action, code, message)));
        }

        if requests.len() == 1 {
            let (_, req) = requests.into_iter().next().unwrap();
            let path = format_path(&req);
            return Ok(
                match self.api.call(req.method, &path, req.body, &[]).await {
                    Ok(answer) => ToolResult::ok(envelope_ok(TOOL, &action, answer.body)),
                    Err(e) => refused(TOOL, &action, &e).unwrap_or_else(|| {
                        ToolResult::ok(envelope_err(TOOL, &action, "UPSTREAM", e.to_string()))
                    }),
                },
            );
        }

        let mut acked = Vec::with_capacity(requests.len());
        let mut results = Vec::with_capacity(requests.len());
        for (target, req) in requests {
            let path = format_path(&req);
            match self.api.call(req.method, &path, req.body, &[]).await {
                Ok(answer) => {
                    if let Some(id) = target {
                        acked.push(id);
                    }
                    results.push(answer.body);
                }
                Err(e) => {
                    return Ok(refused(TOOL, &action, &e).unwrap_or_else(|| {
                        ToolResult::ok(envelope_err(TOOL, &action, "UPSTREAM", e.to_string()))
                    }));
                }
            }
        }
        Ok(ToolResult::ok(envelope_ok(
            TOOL,
            &action,
            json!({
                "acked": acked,
                "count": acked.len(),
                "results": results,
            }),
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan_one(v: Value) -> std::result::Result<Request, String> {
        let args: MsgArgs = serde_json::from_value(v).map_err(|e| e.to_string())?;
        let (_, mut reqs) = plan_requests(&args)?;
        assert_eq!(reqs.len(), 1);
        Ok(reqs.remove(0).1)
    }

    #[test]
    fn every_schema_action_plans_cleanly() {
        let schema = MsgTool::schema();
        let named: Vec<&str> = schema["inputSchema"]["properties"]["action"]["enum"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a.as_str().unwrap())
            .collect();
        assert_eq!(named, MSG_ACTIONS);
        for action in MSG_ACTIONS {
            let got = plan_one(json!({
                "action": action,
                "id": "msg-1",
                "to": "worker-1",
                "channel": "ops",
                "body": "hello"
            }));
            assert!(got.is_ok(), "{action}: {got:?}");
        }
    }

    #[test]
    fn send_and_broadcast_route_and_filter_empty_fields() {
        let send = plan_one(json!({
            "action": "send",
            "to": "agent-2",
            "channel": "eng",
            "body": "build green",
            "thread_id": "thr-9",
            "role": "reviewer",
            "from": "agent-1",
            "machine": "node-a",
            "metadata": { "priority": "high" }
        }))
        .unwrap();
        assert_eq!(
            (send.method, send.path.as_str()),
            (Method::POST, "/v1/agents/msg")
        );
        assert_eq!(
            send.body.unwrap(),
            json!({
                "body": "build green",
                "to": "agent-2",
                "channel": "eng",
                "thread_id": "thr-9",
                "role": "reviewer",
                "from": "agent-1",
                "machine": "node-a",
                "metadata": { "priority": "high" }
            })
        );

        let bcast = plan_one(json!({
            "action": "broadcast",
            "channel": "release",
            "body": "v2 ready",
            "from": "coordinator",
            "role": "lead",
            "machine": "node-b"
        }))
        .unwrap();
        assert_eq!(
            (bcast.method, bcast.path.as_str()),
            (Method::POST, "/v1/agents/msg/broadcast")
        );
        assert_eq!(
            bcast.body.unwrap(),
            json!({
                "body": "v2 ready",
                "channel": "release",
                "from": "coordinator",
                "role": "lead",
                "machine": "node-b"
            })
        );
    }

    #[test]
    fn inbox_and_read_encode_query_parameters() {
        for action in ["inbox", "read"] {
            let req = plan_one(json!({
                "action": action,
                "channel": "ops/alerts",
                "to": "agent-1",
                "since": "2026-01-01T00:00:00Z",
                "unread_only": true,
                "limit": 25,
                "thread_id": "thr-1"
            }))
            .unwrap();
            assert_eq!(req.method, Method::GET);
            assert_eq!(
                format_path(&req),
                "/v1/agents/msg?channel=ops%2Falerts&to=agent-1&since=2026-01-01T00%3A00%3A00Z&unread_only=true&limit=25&thread_id=thr-1"
            );
        }
    }

    #[test]
    fn reply_uses_id_or_thread_id_and_rejects_path_traversal() {
        let by_id = plan_one(json!({
            "action": "reply",
            "id": "msg-42",
            "body": "acknowledged",
            "from": "agent-2",
            "role": "builder"
        }))
        .unwrap();
        assert_eq!(
            (by_id.method, by_id.path.as_str()),
            (Method::POST, "/v1/agents/msg/msg-42/reply")
        );

        let by_thread = plan_one(json!({
            "action": "reply",
            "thread_id": "thr-42",
            "body": "continuing"
        }))
        .unwrap();
        assert_eq!(by_thread.path, "/v1/agents/msg/thr-42/reply");

        for bad in ["../x", "a/b", "..", ".", "a b", "a?b", "a#b"] {
            assert!(
                plan_one(json!({ "action": "reply", "id": bad, "body": "x" })).is_err(),
                "expected invalid id rejection for {bad:?}"
            );
            assert!(
                plan_one(json!({ "action": "ack", "id": bad })).is_err(),
                "expected invalid ack id rejection for {bad:?}"
            );
        }
    }

    #[test]
    fn ack_supports_single_and_multiple_ids_and_channels_routes_cleanly() {
        let single = plan_one(json!({ "action": "ack", "id": "m-1" })).unwrap();
        assert_eq!(
            (single.method, single.path.as_str()),
            (Method::POST, "/v1/agents/msg/m-1/ack")
        );

        let args: MsgArgs = serde_json::from_value(json!({
            "action": "ack",
            "ids": ["m-1", "m-2", "m-1"]
        }))
        .unwrap();
        let (_, reqs) = plan_requests(&args).unwrap();
        assert_eq!(reqs.len(), 2);
        assert_eq!(reqs[0].1.path, "/v1/agents/msg/m-1/ack");
        assert_eq!(reqs[1].1.path, "/v1/agents/msg/m-2/ack");

        let ch = plan_one(json!({ "action": "channels" })).unwrap();
        assert_eq!(
            (ch.method, ch.path.as_str()),
            (Method::GET, "/v1/agents/msg/channels")
        );
    }

    #[test]
    fn rejects_invalid_limit_metadata_and_missing_args() {
        assert!(plan_one(json!({ "action": "send" })).is_err());
        assert!(plan_one(json!({ "action": "inbox", "limit": 0 })).is_err());
        assert!(plan_one(json!({ "action": "inbox", "limit": -3 })).is_err());
        assert!(plan_one(json!({ "action": "send", "body": "hi", "metadata": [1, 2] })).is_err());
        assert!(plan_one(json!({ "action": "ack" })).is_err());
        assert!(plan_one(json!({ "action": "unknown" })).is_err());
    }
}
