use crate::context::{Asker, Ctx};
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
    config: Config,
    port: u16,
    roots: Vec<PathBuf>,
    shell: Arc<crate::tools::Shell>,
    tools: Arc<RwLock<ToolRegistry>>,
    handler: MetaIoHandler<Ctx>,
}

impl MCPServer {
    pub fn new(config: Config, port: u16) -> Result<Self> {
        let shell = Arc::new(crate::tools::Shell::new());
        let tools = Arc::new(RwLock::new(ToolRegistry::with_shell(shell.clone())));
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
                let params = params.parse::<serde_json::Value>()
                    .map_err(|e| jsonrpc_core::Error::invalid_params(e.to_string()))?;

                let tool_name = params["name"].as_str()
                    .ok_or_else(|| jsonrpc_core::Error::invalid_params("Missing tool name"))?;

                let tool_params = params.get("arguments").cloned().unwrap_or(json!({}));

                let tools = tools.read().await;
                let served = tools.list();
                if !served.iter().any(|n| n == tool_name) {
                    return Ok(error_result(format!(
                        "Unknown tool: {tool_name}. This server serves: {}.",
                        served.join(", ")
                    )));
                }
                match tools.execute_with(tool_name, tool_params, &ctx).await {
                    Ok(mut result) => {
                        // A capture rides as a native image block, never as base64 in the text.
                        let image = result.content.as_object_mut().and_then(|o| o.remove("image"));
                        let text = match (&result.content, result.success) {
                            (Value::String(s), true) => s.clone(),
                            (c, true) => serde_json::to_string(c).unwrap_or_default(),
                            _ => result.error.unwrap_or_else(|| format!("{tool_name} failed without saying why")),
                        };
                        let mut content = vec![json!({ "type": "text", "text": text })];
                        if let Some(img) = image.filter(|i| i.get("data").is_some()) {
                            content.push(json!({ "type": "image", "data": img["data"], "mimeType": img["mimeType"] }));
                        }
                        Ok(json!({
                            "content": content,
                            "isError": !result.success
                        }))
                    },
                    Err(e) => {
                        error!("Tool execution failed: {}", e);
                        Ok(error_result(call_error(tool_name, &e)))
                    }
                }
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
            config,
            port,
            roots: Vec::new(),
            shell,
            tools,
            handler,
        })
    }

    /// Run a one-shot client through the very same tools/call handler as stdio.
    /// There is no interactive approver attached to this request.
    pub async fn call_once(&self, name: &str, args: Value) -> anyhow::Result<Value> {
        anyhow::ensure!(args.is_object(), "arguments must be a JSON object");
        let request = json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": name, "arguments": args }
        });
        let mut ctx =
            Ctx::default().with_client_info(concat!("hanzo-mcp-cli@", env!("CARGO_PKG_VERSION")));
        ctx.one_shot = true;
        let response = self
            .handler
            .handle_request(&request.to_string(), ctx)
            .await
            .ok_or_else(|| anyhow::anyhow!("no response to tools/call"))?;
        let mut response: Value = serde_json::from_str(&response)?;
        anyhow::ensure!(
            response["result"].is_object(),
            "tools/call failed: {}",
            response["error"]
        );
        Ok(response["result"].take())
    }

    /// Record an allowed filesystem root the server may operate under.
    pub fn allow_root(&mut self, root: PathBuf) {
        // The roots are also where a command may write without being asked about it.
        self.shell.add_root(&root);
        self.roots.push(root);
    }

    /// Lets `exec` put a `sudo` command to the person at the client.
    pub fn allow_sudo(&self) {
        self.shell.allow_sudo();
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
        let (out, mut lines_out) = mpsc::unbounded_channel::<String>();
        let asker = Asker::new(out.clone());
        let writer = tokio::spawn(async move {
            let mut stdout = tokio::io::stdout();
            while let Some(line) = lines_out.recv().await {
                stdout.write_all(line.as_bytes()).await?;
                stdout.write_all(b"\n").await?;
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
            let message: Option<Value> = serde_json::from_str(&line).ok();
            let method = message.as_ref().and_then(|m| m.get("method")).and_then(Value::as_str);

            // A reply from the client (an id, a result or an error, no method) answers a question
            // this server asked, and a server never answers a response.
            if message.as_ref().is_some_and(|m| m.get("method").is_none() && (m.get("result").is_some() || m.get("error").is_some())) {
                if let Some(reply) = &message {
                    asker.answer(reply);
                }
                continue;
            }

            if method == Some("initialize") {
                asker.offer(message.as_ref().is_some_and(|m| m.pointer("/params/capabilities/elicitation").is_some_and(Value::is_object)));
                if let Some(info) = message.as_ref().and_then(extract_client_info) {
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
            let cancel = CancellationToken::new();
            let mut ctx = Ctx::new(cancel.clone()).with_asker(asker.clone());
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

            let (handler, out, in_flight, slots) = (handler.clone(), out.clone(), in_flight.clone(), slots.clone());
            running.spawn(async move {
                let answer = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => None,
                    answer = async {
                        let _slot = slots.acquire_owned().await.ok();
                        handler.handle_request(&line, ctx).await
                    } => answer,
                };
                if let (Some(id), Ok(mut map)) = (&id, in_flight.lock()) {
                    map.remove(id);
                }
                // A cancelled request is not answered.
                if let Some(answer) = answer.filter(|_| !cancel.is_cancelled()) {
                    let _ = out.send(answer);
                }
            });
            while running.try_join_next().is_some() {}
        }

        asker.close();
        while running.join_next().await.is_some() {}
        drop(asker);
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
