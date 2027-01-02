use crate::context::Ctx;
use crate::tools::msg_tool;
use crate::{Config, ToolRegistry};
use anyhow::Result;
use jsonrpc_core::{MetaIoHandler, Params};
use jsonrpc_http_server::ServerBuilder;
use log::{debug, info, error};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, RwLock, Semaphore};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

/// Requests served at once over stdio. A request past this waits for a slot inside its own
/// task, so the reader keeps reading, and a cancel still reaches a request that is waiting.
const MAX_CONCURRENT: usize = 16;

/// Extracts `clientInfo.name[@version]` from an MCP `initialize` JSON-RPC request.
fn extract_client_info(msg: &Value) -> Option<String> {
    let info = msg.pointer("/params/clientInfo")?;
    let name = info.get("name").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())?;
    let version = info.get("version").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
    Some(match version {
        Some(v) => format!("{name}@{v}"),
        None => name.to_string(),
    })
}

pub struct MCPServer {
    _config: Config,
    port: u16,
    roots: Vec<PathBuf>,
    tools: Arc<RwLock<ToolRegistry>>,
    handler: MetaIoHandler<Ctx>,
}

impl MCPServer {
    pub fn new(config: Config, port: u16) -> Result<Self> {
        let tools = Arc::new(RwLock::new(ToolRegistry::with_defaults()));
        let mut handler = MetaIoHandler::<Ctx>::default();

        // Clone for move into closures
        let tools_clone = tools.clone();

        // Initialize method
        handler.add_method("initialize", move |params: Params| {
            let tools = tools_clone.clone();
            Box::pin(async move {
                debug!("Received initialize request: {:?}", params);

                let _tools = tools.read().await;

                // Answer the revision the CLIENT asked for when we speak it.
                let requested = params
                    .parse::<Value>()
                    .ok()
                    .and_then(|v| v.get("protocolVersion").and_then(Value::as_str).map(str::to_owned));
                let version = crate::protocol::negotiate_version(requested.as_deref());

                Ok(crate::protocol::initialize_result(version))
            })
        });

        // List tools method
        let tools_clone = tools.clone();
        handler.add_method("tools/list", move |_params: Params| {
            let tools = tools_clone.clone();
            Box::pin(async move {
                let tools = tools.read().await;
                let tool_list = tools.get_definitions();

                Ok(json!({
                    "tools": tool_list
                }))
            })
        });

        // Call tool method, with the request's cancellation and progress.
        let tools_clone = tools.clone();
        handler.add_method_with_meta("tools/call", move |params: Params, ctx: Ctx| {
            let tools = tools_clone.clone();
            Box::pin(async move {
                let mut params = params.parse::<serde_json::Value>()
                    .map_err(|e| jsonrpc_core::Error::invalid_params(e.to_string()))?;

                let tool_name = params.get("name").and_then(Value::as_str)
                    .ok_or_else(|| jsonrpc_core::Error::invalid_params("Missing tool name"))?
                    .to_string();

                let tool_params = params
                    .as_object_mut()
                    .and_then(|o| o.remove("arguments"))
                    .unwrap_or_else(|| Value::Object(serde_json::Map::new()));

                Ok(execute_tool_call(&tools, &tool_name, tool_params, &ctx).await)
            })
        });

        // Listed for a client that asks anyway; `initialize` does not advertise either, since
        // neither holds anything yet.
        handler.add_method("resources/list", |_params: Params| {
            Box::pin(async move {
                Ok(json!({
                    "resources": []
                }))
            })
        });

        handler.add_method("prompts/list", |_params: Params| {
            Box::pin(async move {
                Ok(json!({
                    "prompts": []
                }))
            })
        });

        // Ping method for health checks
        handler.add_method("ping", |_params: Params| {
            Box::pin(async move {
                Ok(json!("pong"))
            })
        });

        Ok(Self {
            _config: config,
            port,
            roots: Vec::new(),
            tools,
            handler,
        })
    }

    /// Record an allowed filesystem root the server may operate under.
    pub fn allow_root(&mut self, root: PathBuf) {
        self.roots.push(root);
    }

    /// Serve JSON-RPC over STDIO: one message per line on stdin, one per line on stdout.
    ///
    /// Requests run concurrently, each in its own task, and answer in the order they finish;
    /// the client matches them by id. Every line out (answers and progress notifications)
    /// goes through one writer, so two never interleave. `notifications/cancelled` fires the
    /// named request's token: its task is dropped and sends no answer. At end of input the
    /// requests still running finish and answer before this returns.
    pub fn registry(&self) -> Arc<RwLock<ToolRegistry>> {
        Arc::clone(&self.tools)
    }

    pub async fn run_stdio(self) -> Result<()> {
        for root in &self.roots {
            info!("[MCP] allowed root: {}", root.display());
        }
        info!("[MCP] JSON-RPC over STDIO");

        let handler = Arc::new(self.handler);
        let tools = Arc::clone(&self.tools);
        let (out, mut lines_out) = mpsc::unbounded_channel::<String>();
        let writer = tokio::spawn(async move {
            let mut stdout = tokio::io::stdout();
            let mut buf = Vec::with_capacity(8192);
            while let Some(line) = lines_out.recv().await {
                buf.clear();
                buf.extend_from_slice(line.as_bytes());
                buf.push(b'\n');
                while let Ok(more) = lines_out.try_recv() {
                    buf.extend_from_slice(more.as_bytes());
                    buf.push(b'\n');
                }
                stdout.write_all(&buf).await?;
                stdout.flush().await?;
            }
            Ok::<_, std::io::Error>(())
        });

        let in_flight: Arc<Mutex<HashMap<String, CancellationToken>>> = Arc::default();
        let client_info: Arc<Mutex<Option<String>>> = Arc::default();
        let slots = Arc::new(Semaphore::new(MAX_CONCURRENT));
        let mut running = JoinSet::new();
        let mut lines = BufReader::new(tokio::io::stdin()).lines();

        while let Some(line) = lines.next_line().await? {
            if line.trim().is_empty() {
                continue;
            }
            let mut message: Option<Value> = serde_json::from_str(&line).ok();
            let method = message.as_ref().and_then(|m| m.get("method")).and_then(Value::as_str);

            // A server never answers a response message.
            if message.as_ref().is_some_and(|m| m.get("method").is_none() && (m.get("result").is_some() || m.get("error").is_some())) {
                continue;
            }

            if method == Some("initialize") {
                let info = message.as_ref().and_then(extract_client_info);
                // Enter the directory as the client connects, without waiting on the cloud.
                msg_tool::seat().connect(info.as_deref().unwrap_or(""));
                tokio::spawn(async {
                    if let Err(e) = msg_tool::seat().join().await {
                        debug!("[msg] not listed: {}", e.message());
                    }
                });
                if let Some(info) = info {
                    if let Ok(mut guard) = client_info.lock() {
                        *guard = Some(info);
                    }
                }
            }

            if method == Some("notifications/cancelled") {
                let id = message.as_ref().and_then(|m| m.pointer("/params/requestId"));
                if let Some(token) = id.and_then(|id| in_flight.lock().ok()?.remove(&id.to_string())) {
                    debug!("[MCP] cancelled request {}", id.unwrap());
                    token.cancel();
                }
                continue;
            }

            // A request (method and id) can be cancelled by its id; a batch or a reply cannot.
            let id = message
                .as_ref()
                .filter(|_| method.is_some())
                .and_then(|m| m.get("id"))
                .map(Value::to_string);

            // Zero-reparse fast paths for valid single JSON-RPC 2.0 requests (`ping`, `tools/list`,
            // `tools/call`), preserving exact JSON-RPC 2.0 wire format and cancellation semantics.
            let is_rpc_v2 = message
                .as_ref()
                .and_then(|m| m.get("jsonrpc"))
                .and_then(Value::as_str)
                == Some("2.0");

            if is_rpc_v2 && method == Some("ping") {
                if let Some(id_json) = id {
                    let mut resp = String::with_capacity(38 + id_json.len());
                    resp.push_str(r#"{"jsonrpc":"2.0","result":"pong","id":"#);
                    resp.push_str(&id_json);
                    resp.push('}');
                    let _ = out.send(resp);
                }
                while running.try_join_next().is_some() {}
                continue;
            }

            if is_rpc_v2 && method == Some("tools/list") {
                if let Some(id_json) = id {
                    let tools_clone = Arc::clone(&tools);
                    let out = out.clone();
                    let in_flight = Arc::clone(&in_flight);
                    let slots = Arc::clone(&slots);
                    let cancel = CancellationToken::new();
                    if let Ok(mut map) = in_flight.lock() {
                        map.insert(id_json.clone(), cancel.clone());
                    }
                    running.spawn(async move {
                        let answer = tokio::select! {
                            biased;
                            _ = cancel.cancelled() => None,
                            list_json = async {
                                let _slot = slots.acquire_owned().await.ok();
                                tools_clone.read().await.tools_list_json()
                            } => {
                                let mut resp = String::with_capacity(32 + list_json.len() + id_json.len());
                                resp.push_str(r#"{"jsonrpc":"2.0","result":"#);
                                resp.push_str(&list_json);
                                resp.push_str(r#","id":"#);
                                resp.push_str(&id_json);
                                resp.push('}');
                                Some(resp)
                            }
                        };
                        if let Ok(mut map) = in_flight.lock() {
                            map.remove(&id_json);
                        }
                        if let Some(answer) = answer.filter(|_| !cancel.is_cancelled()) {
                            let _ = out.send(answer);
                        }
                    });
                }
                while running.try_join_next().is_some() {}
                continue;
            }

            let cancel = CancellationToken::new();
            let mut ctx = Ctx::new(cancel.clone());
            if let Ok(guard) = client_info.lock() {
                if let Some(ref info) = *guard {
                    ctx = ctx.with_client_info(info.clone());
                }
            }
            if let Some(token) = message.as_ref().and_then(|m| m.pointer("/params/_meta/progressToken")) {
                ctx = ctx.with_progress(token.clone(), out.clone());
            }
            if let (Some(id), Ok(mut map)) = (&id, in_flight.lock()) {
                map.insert(id.clone(), cancel.clone());
            }

            // Fast path for `tools/call` when params carry a string `name`: avoids re-parsing the
            // entire JSON-RPC line inside `jsonrpc-core` and moves `arguments` without cloning.
            let direct_call = if is_rpc_v2 && method == Some("tools/call") {
                message.as_mut().and_then(|m| {
                    let params = m.get_mut("params")?.as_object_mut()?;
                    let name = params.get("name")?.as_str()?.to_string();
                    let arguments = params
                        .remove("arguments")
                        .unwrap_or_else(|| Value::Object(serde_json::Map::new()));
                    Some((name, arguments))
                })
            } else {
                None
            };

            // A tool call is the one occasion to ask for messages; nothing waits for the answer.
            if direct_call.is_some() {
                if let Some(ack) = msg_tool::seat().due() {
                    tokio::spawn(msg_tool::seat().fetch(ack));
                }
            }

            let (handler, tools_clone, out, in_flight, slots) = (
                handler.clone(),
                Arc::clone(&tools),
                out.clone(),
                in_flight.clone(),
                slots.clone(),
            );
            running.spawn(async move {
                let answer = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => (None, None),
                    answer = async {
                        let _slot = slots.acquire_owned().await.ok();
                        if let Some((tool_name, tool_params)) = direct_call {
                            let mut result_val = execute_tool_call(&tools_clone, &tool_name, tool_params, &ctx).await;
                            let mail = msg_tool::seat().carry().map(|mail| {
                                msg_tool::put_first(&mut result_val, mail.block);
                                (mail.ids, mail.failed)
                            });
                            (id.as_ref().map(|id_json| format_jsonrpc_result(id_json, &result_val)), mail)
                        } else {
                            (handler.handle_request(&line, ctx).await, None)
                        }
                    } => answer,
                };
                if let (Some(id), Ok(mut map)) = (&id, in_flight.lock()) {
                    map.remove(id);
                }
                // A cancelled request is not answered, so what it carried was not shown.
                let (answer, mail) = answer;
                let sent = answer
                    .filter(|_| !cancel.is_cancelled())
                    .is_some_and(|answer| out.send(answer).is_ok());
                match mail {
                    Some((ids, _)) if sent => msg_tool::seat().shown(ids),
                    Some((_, failed)) => msg_tool::seat().unsent(failed),
                    None => {}
                }
            });
            while running.try_join_next().is_some() {}
        }

        while running.join_next().await.is_some() {}
        drop(out);
        // Every answer is queued by now. A sender some tool still holds would keep the writer
        // open, so it gets a moment to flush, not forever.
        match tokio::time::timeout(Duration::from_secs(1), writer).await {
            Ok(Ok(written)) => written?,
            Ok(Err(e)) => error!("[MCP] stdout writer failed: {e}"),
            Err(_) => debug!("[MCP] stdout writer still held at exit"),
        }

        Ok(())
    }

    pub async fn run(self) -> Result<()> {
        let server = ServerBuilder::new(self.handler)
            .request_middleware(|req: jsonrpc_http_server::hyper::Request<jsonrpc_http_server::hyper::Body>| {
                let host = req.headers().get("host").and_then(|v| v.to_str().ok());
                if !host.is_some_and(is_allowed_local_host) {
                    return jsonrpc_http_server::RequestMiddlewareAction::from(
                        jsonrpc_http_server::Response::host_not_allowed(),
                    );
                }
                if let Some(origin) = req.headers().get("origin") {
                    let ok = origin.to_str().ok().is_some_and(is_allowed_local_origin);
                    if !ok {
                        return jsonrpc_http_server::RequestMiddlewareAction::from(
                            jsonrpc_http_server::Response::invalid_allow_origin(),
                        );
                    }
                }
                req.into()
            })
            .start_http(&format!("127.0.0.1:{}", self.port).parse()?)
            .map_err(|e| anyhow::anyhow!("Failed to start server: {}", e))?;

        info!("MCP Server running on http://127.0.0.1:{}", self.port);

        // Keep server running
        server.wait();

        Ok(())
    }

    /// Serve only `names` (see [`ToolRegistry::restrict`]).
    pub async fn only(&self, names: &[String]) -> Result<()> {
        self.tools.write().await.restrict(names)
    }

    pub async fn add_tool(&self, tool: Box<dyn crate::MCPTool>) {
        let mut tools = self.tools.write().await;
        tools.register(tool);
    }
}

async fn execute_tool_call(
    tools: &Arc<RwLock<ToolRegistry>>,
    tool_name: &str,
    tool_params: Value,
    ctx: &Ctx,
) -> Value {
    let tools = tools.read().await;
    if !tools.is_callable(tool_name) {
        let served = tools.list();
        return error_result(format!(
            "Unknown tool: {tool_name}. This server serves: {}.",
            served.join(", ")
        ));
    }
    match tools.execute_with(tool_name, tool_params, ctx).await {
        Ok(mut result) => {
            // A capture rides as a native image block, never as base64 in the text.
            let image = result.content.as_object_mut().and_then(|o| o.remove("image"));
            let text = if result.success {
                match result.content {
                    Value::String(s) => s,
                    c => serde_json::to_string(&c).unwrap_or_default(),
                }
            } else {
                result
                    .error
                    .unwrap_or_else(|| format!("{tool_name} failed without saying why"))
            };
            let mut content = Vec::with_capacity(if image.is_some() { 2 } else { 1 });
            content.push(json!({ "type": "text", "text": text }));
            if let Some(mut img) = image.filter(|i| i.get("data").is_some()) {
                let (data, mime_type) = match img.as_object_mut() {
                    Some(o) => (
                        o.remove("data").unwrap_or(Value::Null),
                        o.remove("mimeType").unwrap_or(Value::Null),
                    ),
                    None => (Value::Null, Value::Null),
                };
                content.push(json!({ "type": "image", "data": data, "mimeType": mime_type }));
            }
            json!({
                "content": content,
                "isError": !result.success
            })
        }
        Err(e) => {
            error!("Tool execution failed: {}", e);
            error_result(call_error(tool_name, &e))
        }
    }
}

fn format_jsonrpc_result(id_json: &str, result: &Value) -> String {
    let mut out = String::with_capacity(128 + id_json.len());
    out.push_str(r#"{"jsonrpc":"2.0","result":"#);
    if let Ok(s) = serde_json::to_string(result) {
        out.push_str(&s);
    } else {
        out.push_str("null");
    }
    out.push_str(r#","id":"#);
    out.push_str(id_json);
    out.push('}');
    out
}

fn error_result(text: String) -> Value {
    json!({ "content": [{ "type": "text", "text": text }], "isError": true })
}

/// What a failed call tells the model: the tool, the reason, and, when the arguments did not
/// fit the tool, where to look.
fn call_error(tool: &str, e: &anyhow::Error) -> String {
    let hint = if e.downcast_ref::<serde_json::Error>().is_some() {
        format!(" (the arguments do not match {tool}'s inputSchema in tools/list)")
    } else {
        String::new()
    };
    format!("Error: {tool}: {e}{hint}")
}

/// Validates a `Host` header for the loopback HTTP MCP listener, blocking DNS rebinding attacks.
pub fn is_allowed_local_host(raw: &str) -> bool {
    let h = raw.trim().to_ascii_lowercase();
    if h.is_empty() || h.contains('/') || h.contains('@') || h.contains(char::is_whitespace) {
        return false;
    }
    let (host, port) = if let Some(rest) = h.strip_prefix('[') {
        let Some((ipv6, tail)) = rest.split_once(']') else {
            return false;
        };
        let port = match tail {
            "" => None,
            t if t.starts_with(':') => Some(&t[1..]),
            _ => return false,
        };
        (ipv6, port)
    } else if let Some((name, p)) = h.rsplit_once(':') {
        (name, Some(p))
    } else {
        (h.as_str(), None)
    };
    if let Some(p) = port {
        if p.is_empty() || !p.chars().all(|c| c.is_ascii_digit()) {
            return false;
        }
    }
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

/// Validates an `Origin` header for the loopback HTTP MCP listener, blocking cross-origin CSRF.
pub fn is_allowed_local_origin(raw: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(raw.trim()) else {
        return false;
    };
    if !matches!(url.scheme(), "http" | "https") || !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    let normalized = host.trim_matches(|c| c == '[' || c == ']').to_ascii_lowercase();
    matches!(normalized.as_str(), "127.0.0.1" | "localhost" | "::1")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_host_and_origin_validation_blocks_rebinding_and_csrf() {
        for ok in ["127.0.0.1", "127.0.0.1:3333", "localhost", "LOCALHOST:8080", "[::1]", "[::1]:3333"] {
            assert!(is_allowed_local_host(ok), "expected allowed host: {ok}");
        }
        for bad in ["", "evil.example", "evil.example:3333", "127.0.0.1.evil.com", "localhost.evil.com:3333", "127.0.0.1:abc", "user@127.0.0.1"] {
            assert!(!is_allowed_local_host(bad), "expected rejected host: {bad}");
        }
        for ok in ["http://127.0.0.1", "http://127.0.0.1:3333", "http://localhost:5173", "https://localhost", "http://[::1]:3333"] {
            assert!(is_allowed_local_origin(ok), "expected allowed origin: {ok}");
        }
        for bad in ["", "null", "https://evil.example", "http://evil.example:3333", "http://127.0.0.1.evil.com", "file:///etc/passwd", "javascript:alert(1)"] {
            assert!(!is_allowed_local_origin(bad), "expected rejected origin: {bad}");
        }
    }
}
