//! What one request carries besides its arguments: the token a client's
//! `notifications/cancelled` fires, and the channel `notifications/progress` goes out on.
//!
//! A library caller (Dev, `ffi.rs`) passes [`Ctx::default()`]: never cancelled, no progress, so a
//! tool behaves exactly as it does without one. The stdio transport builds one per request.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Default)]
pub struct Ctx {
    cancel: CancellationToken,
    progress: Option<Progress>,
    asker: Option<Asker>,
    /// MCP client identity reported in `initialize.params.clientInfo` (e.g. `antigravity@1.0`).
    client_info: Option<String>,
    /// When true, the session is read-only: exec writes and command execution are refused.
    /// This is set by the CLI/harness when the session is marked read-only.
    pub read_only: bool,
    /// A one-shot client has no process registry after its answer.
    pub(crate) one_shot: bool,
}

/// The client's `progressToken` and the line writer its notifications go to.
#[derive(Clone)]
struct Progress {
    token: Value,
    out: UnboundedSender<String>,
}

/// Puts a yes-or-no question to the person at the client, over MCP elicitation. One per
/// connection: the transport hands it every reply, and a question is matched to its answer by id.
#[derive(Clone)]
pub struct Asker {
    out: UnboundedSender<String>,
    offered: Arc<AtomicBool>,
    next: Arc<AtomicU64>,
    waiting: Arc<Mutex<HashMap<String, oneshot::Sender<bool>>>>,
}

/// How long a question stays open.
const ANSWER_WITHIN: Duration = Duration::from_secs(300);

impl Asker {
    pub fn new(out: UnboundedSender<String>) -> Self {
        Self { out, offered: Arc::default(), next: Arc::default(), waiting: Arc::default() }
    }

    /// Records whether the client said at `initialize` that it can put questions to a person.
    pub fn offer(&self, yes: bool) {
        self.offered.store(yes, Ordering::SeqCst);
    }

    /// A reply from the client. Only `accept` is a yes; an error is a no.
    pub fn answer(&self, reply: &Value) {
        let Some(id) = reply.get("id").and_then(Value::as_str) else { return };
        let Some(tx) = self.waiting.lock().unwrap().remove(id) else { return };
        let _ = tx.send(reply.pointer("/result/action").and_then(Value::as_str) == Some("accept"));
    }

    /// The client is gone: every open question is a no, and no new one is asked.
    pub fn close(&self) {
        self.offer(false);
        self.waiting.lock().unwrap().clear();
    }

    /// The person's answer, or `None` when this client cannot ask one.
    async fn ask(&self, message: &str) -> Option<bool> {
        if !self.offered.load(Ordering::SeqCst) {
            return None;
        }
        let id = format!("hanzo-ask-{}", self.next.fetch_add(1, Ordering::SeqCst));
        let (tx, rx) = oneshot::channel();
        {
            let mut waiting = self.waiting.lock().unwrap();
            waiting.retain(|_, tx| !tx.is_closed());
            waiting.insert(id.clone(), tx);
        }
        let line = json!({
            "jsonrpc": "2.0", "id": id, "method": "elicitation/create",
            "params": { "message": message, "requestedSchema": { "type": "object", "properties": {} } }
        });
        if self.out.send(line.to_string()).is_err() {
            return Some(false);
        }
        let yes = matches!(tokio::time::timeout(ANSWER_WITHIN, rx).await, Ok(Ok(true)));
        self.waiting.lock().unwrap().remove(&id);
        Some(yes)
    }
}

impl Ctx {
    pub fn new(cancel: CancellationToken) -> Self {
        Self { cancel, progress: None, asker: None, client_info: None, read_only: false, one_shot: false }
    }

    /// Attach the MCP client identity (`name@version` or `name`) received at `initialize`.
    pub fn with_client_info(mut self, info: impl Into<String>) -> Self {
        let s = info.into();
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            self.client_info = Some(trimmed.to_string());
        }
        self
    }

    /// The MCP client identity reported at `initialize`, if any.
    pub fn client_info(&self) -> Option<&str> {
        self.client_info.as_deref()
    }

    /// Questions for a person go to `asker`.
    pub fn with_asker(mut self, asker: Asker) -> Self {
        self.asker = Some(asker);
        self
    }

    /// Ask the person at the client to allow something. `None` when there is nobody to ask.
    pub async fn ask(&self, message: &str) -> Option<bool> {
        self.asker.as_ref()?.ask(message).await
    }

    /// Progress notifications for `token` go to `out`, one JSON-RPC line each.
    pub fn with_progress(mut self, token: Value, out: UnboundedSender<String>) -> Self {
        self.progress = Some(Progress { token, out });
        self
    }

    /// Mark this context as read-only: exec writes and command execution are refused.
    pub fn with_read_only(mut self, read_only: bool) -> Self {
        self.read_only = read_only;
        self
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }

    /// Resolves when the client cancels this request; never, for a library caller.
    pub async fn cancelled(&self) {
        self.cancel.cancelled().await
    }

    /// Whether the client asked for progress, so a tool can skip the work of reporting it.
    pub fn wants_progress(&self) -> bool {
        self.progress.is_some()
    }

    /// Report `progress` (which must increase from one call to the next), with an optional
    /// `total` and a line for the person watching. A no-op when no progress was asked for.
    pub fn progress(&self, progress: f64, total: Option<f64>, message: Option<&str>) {
        let Some(p) = &self.progress else { return };
        let mut params = json!({ "progressToken": p.token, "progress": progress });
        if let Some(total) = total {
            params["total"] = json!(total);
        }
        if let Some(message) = message {
            params["message"] = json!(message);
        }
        let line = json!({ "jsonrpc": "2.0", "method": "notifications/progress", "params": params });
        let _ = p.out.send(line.to_string());
    }
}

impl jsonrpc_core::Metadata for Ctx {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn the_default_is_never_cancelled_and_reports_nothing() {
        let ctx = Ctx::default();
        assert!(!ctx.is_cancelled());
        assert!(!ctx.wants_progress());
        ctx.progress(1.0, None, Some("ignored"));
        assert!(tokio::time::timeout(Duration::from_millis(50), ctx.cancelled()).await.is_err());
    }

    #[tokio::test]
    async fn a_cancel_reaches_every_clone() {
        let token = CancellationToken::new();
        let ctx = Ctx::new(token.clone());
        let clone = ctx.clone();
        token.cancel();
        assert!(ctx.is_cancelled() && clone.is_cancelled());
        tokio::time::timeout(Duration::from_millis(50), clone.cancelled()).await.expect("resolves once cancelled");
    }

    #[test]
    fn progress_is_one_json_rpc_notification_per_call() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let ctx = Ctx::new(CancellationToken::new()).with_progress(json!(7), tx);
        assert!(ctx.wants_progress());

        ctx.progress(1.0, None, None);
        let first: Value = serde_json::from_str(&rx.try_recv().unwrap()).unwrap();
        assert_eq!(first, json!({ "jsonrpc": "2.0", "method": "notifications/progress", "params": { "progressToken": 7, "progress": 1.0 } }));

        ctx.progress(2.0, Some(4.0), Some("halfway"));
        let second: Value = serde_json::from_str(&rx.try_recv().unwrap()).unwrap();
        assert_eq!(second["params"], json!({ "progressToken": 7, "progress": 2.0, "total": 4.0, "message": "halfway" }));
        assert!(rx.try_recv().is_err(), "one line per call");
    }

    #[test]
    fn a_string_token_is_echoed_as_a_string() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        Ctx::default().with_progress(json!("abc"), tx).progress(1.0, None, None);
        let line: Value = serde_json::from_str(&rx.try_recv().unwrap()).unwrap();
        assert_eq!(line["params"]["progressToken"], "abc");
    }

    #[test]
    fn progress_after_the_writer_is_gone_does_not_panic() {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        drop(rx);
        Ctx::default().with_progress(json!(1), tx).progress(1.0, None, None);
    }
}
