/// Unified process execution tool (HIP-0300)
///
/// Handles all process operations:
/// - exec: Execute commands (the ONE execution primitive)
/// - wait: Wait for background process
/// - ps: List processes
/// - kill: Kill process
/// - logs: Get process logs

use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::process::Command;
use tokio::sync::RwLock;

use super::verdict::{
    is_ask_approved, refusal, CompositeApprover, Classify, Risk, TokenApprover, Verdict,
};
use crate::context::Ctx;

/// Auto-background timeout in seconds
const AUTO_BACKGROUND_TIMEOUT: u64 = 45;

/// The longest command a person is asked to approve. A longer one cannot be read in a prompt.
const ASKABLE: usize = 4000;

/// What the person at the client is shown: the whole command, where it runs, what the
/// environment adds, and why it is asked about. `None` when the command cannot be shown whole.
/// Characters that hide or reorder text are written out, so what is read is what runs.
fn question(command: &str, cwd: Option<&str>, env: &HashMap<String, String>, verdict: &Verdict) -> Option<String> {
    if command.len() > ASKABLE {
        return None;
    }
    let plain = |text: &str| -> String {
        text.chars()
            .flat_map(|c| {
                let seen = c == '\n' || !(c.is_control() || matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}'));
                if seen { vec![c] } else { c.escape_unicode().collect() }
            })
            .collect()
    };
    let mut text = format!("Run this command?\n\n{}\n\nWhy you are asked: {}", plain(command), plain(&verdict.reasons.join("; ")));
    if let Some(dir) = cwd {
        text.push_str(&format!("\nIn: {}", plain(dir)));
    }
    if !env.is_empty() {
        let mut names: Vec<&str> = env.keys().map(String::as_str).collect();
        names.sort_unstable();
        text.push_str(&format!("\nSets: {}", plain(&names.join(", "))));
    }
    Some(text)
}

/// Process info tracked by the manager
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcessInfo {
    pub proc_id: String,
    pub pid: Option<u32>,
    pub command: String,
    pub running: bool,
    pub exit_code: Option<i32>,
    pub started: String,
    pub log_file: Option<PathBuf>,
}

/// Process manager singleton
pub struct ProcessManager {
    processes: Arc<RwLock<HashMap<String, tokio::sync::watch::Sender<ProcessInfo>>>>,
    counter: Arc<RwLock<u64>>,
}

impl ProcessManager {
    pub fn new() -> Self {
        Self {
            processes: Arc::new(RwLock::new(HashMap::new())),
            counter: Arc::new(RwLock::new(0)),
        }
    }

    async fn next_id(&self) -> String {
        let mut counter = self.counter.write().await;
        *counter += 1;
        format!("proc_{}", *counter)
    }

    async fn register(&self, info: ProcessInfo) {
        let id = info.proc_id.clone();
        self.processes.write().await.insert(id, tokio::sync::watch::channel(info).0);
    }

    async fn update(&self, proc_id: &str, exit_code: i32) {
        if let Some(state) = self.processes.read().await.get(proc_id) {
            state.send_modify(|info| {
                info.running = false;
                info.exit_code = Some(exit_code);
            });
        }
    }

    pub async fn list(&self) -> HashMap<String, ProcessInfo> {
        self.processes.read().await.iter()
            .map(|(id, state)| (id.clone(), state.borrow().clone()))
            .collect()
    }

    pub async fn get(&self, proc_id: &str) -> Option<ProcessInfo> {
        self.processes.read().await.get(proc_id).map(|state| state.borrow().clone())
    }

    // Subscribe and inspect the latest state in the same channel. An exit
    // before, during or after subscription is visible to every waiter.
    async fn wait_for_exit(&self, id: &str, limit: Duration) -> Result<Option<ProcessInfo>> {
        let mut rx = self.processes.read().await.get(id)
            .ok_or_else(|| anyhow!("Process not found: {id}"))?.subscribe();
        let result = tokio::time::timeout(limit, rx.wait_for(|p| !p.running)).await;
        match result {
            Ok(Ok(done)) => Ok(Some(done.clone())),
            Ok(Err(_)) => Err(anyhow!("Process disappeared: {id}")),
            Err(_) => Ok(None),
        }
    }
}

/// Actions for the proc tool
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum ProcAction {
    Exec,
    Wait,
    Ps,
    Kill,
    Logs,
    Help,
}

impl Default for ProcAction {
    fn default() -> Self {
        Self::Help
    }
}

impl std::str::FromStr for ProcAction {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        match s.to_lowercase().as_str() {
            "exec" => Ok(Self::Exec),
            "wait" => Ok(Self::Wait),
            "ps" | "list" => Ok(Self::Ps),
            "kill" => Ok(Self::Kill),
            "logs" | "log" => Ok(Self::Logs),
            "help" | "" => Ok(Self::Help),
            _ => Err(anyhow!("Unknown action: {}", s)),
        }
    }
}

/// Arguments for proc tool
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ExecToolArgs {
    #[serde(default)]
    pub action: String,
    /// Command to execute (string or array for Rust parity)
    pub command: Option<Value>,
    /// Working directory
    pub cwd: Option<String>,
    /// Alias for cwd (Rust parity)
    pub workdir: Option<String>,
    /// Environment variables
    pub env: Option<HashMap<String, String>>,
    /// Timeout in seconds
    pub timeout: Option<u64>,
    /// Shell to use
    pub shell: Option<String>,
    /// Process ID for wait/kill/logs
    pub proc_id: Option<String>,
    /// Timeout in milliseconds for wait
    pub timeout_ms: Option<u64>,
    /// Signal for kill
    pub signal: Option<String>,
    /// Number of lines for logs
    pub tail: Option<usize>,
    /// Filter for ps
    pub filter: Option<String>,
    /// DEPRECATED: Model self-approval flag. Never satisfies `Ask` or `Deny` on its own;
    /// use an out-of-band `approval_token` or operator policy instead.
    pub approve: Option<bool>,
    /// Out-of-band single-use approval token minted by the host/operator after human approval,
    /// cryptographically bound to the exact `(command, cwd, env)` tuple.
    pub approval_token: Option<String>,
    /// Marks this call's session as read-only. When set, exec writes and command execution are
    /// refused before anything is spawned or registered, on every platform including Windows,
    /// and in interactive as well as headless sessions. This is the way the CLI/harness marks
    /// the session read-only on the wire.
    pub read_only: Option<bool>,
}

/// Shell execution tool
pub struct ExecTool {
    manager: Arc<ProcessManager>,
    shell: String,
    classifier: Option<Arc<dyn Classify>>,
    token_approver: Arc<TokenApprover>,
    composite_approver: CompositeApprover,
}

impl ExecTool {
    pub fn new() -> Self {
        Self {
            manager: Arc::new(ProcessManager::new()),
            shell: Self::resolve_shell(),
            classifier: None,
            token_approver: Arc::new(TokenApprover::new()),
            composite_approver: CompositeApprover::new().with_operator_policy(),
        }
    }

    /// An `exec` that asks `classifier` about every command before it runs: a `deny` is
    /// refused, and every answer carries the verdict.
    pub fn with_classifier(classifier: Arc<dyn Classify>) -> Self {
        Self { classifier: Some(classifier), ..Self::new() }
    }

    /// Install a custom composite out-of-band approver (e.g., operator policy rules).
    pub fn with_approver(mut self, approver: CompositeApprover) -> Self {
        self.composite_approver = approver;
        self
    }

    /// The installed classifier's verdict on `command` as it would run in `cwd`, or `None`
    /// when no classifier is installed. This is the call Dev makes; `exec` makes the same one.
    pub fn verdict(&self, command: &str, cwd: Option<&std::path::Path>) -> Option<Verdict> {
        self.classifier.as_ref().map(|c| c.classify(command, cwd))
    }

    /// Out-of-band token approver used by the host/operator to approve pending `Ask` requests
    /// or mint single-use approval tokens.
    pub fn token_approver(&self) -> Arc<TokenApprover> {
        self.token_approver.clone()
    }

    /// Out-of-band composite approver (operator policy allowlist).
    pub fn composite_approver(&self) -> &CompositeApprover {
        &self.composite_approver
    }

    fn resolve_shell() -> String {
        // Check environment override
        if let Ok(shell) = std::env::var("HANZO_MCP_FORCE_SHELL") {
            return shell;
        }

        #[cfg(windows)]
        {
            for ps in ["pwsh.exe", "powershell.exe"] {
                if let Ok(found) = which::which(ps) {
                    return found.to_string_lossy().to_string();
                }
            }
            return "powershell.exe".to_string();
        }

        #[cfg(not(windows))]
        {
            // Prefer zsh, fallback to others
            for shell in ["zsh", "bash", "fish", "dash", "sh"] {
                for prefix in ["/opt/homebrew/bin", "/usr/local/bin", "/bin", "/usr/bin"] {
                    let path = format!("{}/{}", prefix, shell);
                    if std::path::Path::new(&path).exists() {
                        return path;
                    }
                }
                if let Ok(found) = which::which(shell) {
                    return found.to_string_lossy().to_string();
                }
            }

            "sh".to_string()
        }
    }

    pub async fn execute(&self, args: ExecToolArgs) -> Result<String> {
        self.execute_with(args, &Ctx::default()).await
    }

    /// `execute` with the request's [`Ctx`]: a cancel kills the command's process group, and a
    /// client that asked for progress hears the seconds elapsed and the last line printed.
    pub async fn execute_with(&self, args: ExecToolArgs, ctx: &Ctx) -> Result<String> {
        let action: ProcAction = if args.action.trim().is_empty() {
            if args.command.is_some() {
                ProcAction::Exec
            } else {
                ProcAction::Help
            }
        } else {
            args.action.parse()?
        };

        let result = match action {
            ProcAction::Exec => self.exec(args, ctx).await?,
            ProcAction::Wait => self.wait(args).await?,
            ProcAction::Ps => self.ps(args).await?,
            ProcAction::Kill => self.kill(args).await?,
            ProcAction::Logs => self.logs(args).await?,
            ProcAction::Help => self.help()?,
        };

        Ok(serde_json::to_string(&result)?)
    }

    async fn exec(&self, args: ExecToolArgs, ctx: &Ctx) -> Result<Value> {
        let command = args.command.ok_or_else(|| anyhow!("command required"))?;

        // Support both string and array format
        let cmd_str = match command {
            Value::String(s) => s,
            Value::Array(arr) => {
                // Join array into shell command
                arr.iter()
                    .filter_map(|v| v.as_str())
                    .map(|s| shell_escape::escape(s.into()).to_string())
                    .collect::<Vec<_>>()
                    .join(" ")
            }
            _ => return Err(anyhow!("command must be string or array")),
        };

        // Read-only session: refuse exec/writes including on Windows and in interactive sessions.
        // This check happens before any command is spawned or registered.
        if ctx.read_only {
            return Err(anyhow!(
                "refused: session is read-only; exec and writes are not permitted"
            ));
        }

        let cwd = args.workdir.or(args.cwd);
        let timeout = args.timeout.unwrap_or(if ctx.one_shot { 3600 } else { AUTO_BACKGROUND_TIMEOUT });
        let shell_override = args.shell.clone();
        let shell = args.shell.unwrap_or_else(|| self.shell.clone());

        // Before anything is spawned or registered: a refused command leaves no process. The
        // interpreter and the environment are part of the command: the classifier reads shell, so
        // only a shell may run it, and what the environment loads is read beside the text.
        let model_approved = args.approve.unwrap_or(false);
        let approval_token = args.approval_token.clone();
        let env_vars = args.env.clone().unwrap_or_default();

        let mut verdict = self.verdict(&cmd_str, cwd.as_deref().map(std::path::Path::new));
        if let (Some(v), Some(c)) = (verdict.take(), self.classifier.as_ref()) {
            let mut v = v;
            if let Some(over) = shell_override.as_deref() {
                let base = std::path::Path::new(over)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(over);
                let allowed = matches!(
                    base.to_ascii_lowercase().as_str(),
                    "sh" | "bash"
                        | "dash"
                        | "zsh"
                        | "ksh"
                        | "ash"
                        | "pwsh"
                        | "pwsh.exe"
                        | "powershell"
                        | "powershell.exe"
                );
                if !allowed {
                    v = v.merge(Verdict::new(Risk::Deny, [format!("shell {base:?} is not one this server reads: only sh, bash, dash, zsh, ksh, ash, pwsh and powershell run a classified command")]));
                }
            }
            if let Some(env) = args.env.as_ref() {
                v = v.merge(c.classify_env(env));
            }
            verdict = Some(v);
        }

        // Evaluate out-of-band approval for Ask verdicts. Model self-approval (approve: true)
        // never satisfies Ask, and Deny is never lifted by any approval source.
        let (mut is_approved, mut approval_source) = if let Some(ref v) = verdict {
            is_ask_approved(
                v,
                model_approved,
                approval_token.as_deref(),
                Some(&self.token_approver),
                Some(&self.composite_approver),
                &cmd_str,
                cwd.as_deref().map(std::path::Path::new),
                &env_vars,
            )
        } else {
            (false, None)
        };

        // Nothing has approved it yet: put this exact command to the person at the client.
        if let Some(v) = verdict.as_ref().filter(|v| v.risk == Risk::Ask && !is_approved) {
            if let Some(question) = question(&cmd_str, cwd.as_deref(), &env_vars, v) {
                let dir = cwd.as_deref().map(std::path::Path::new);
                let before = self.verdict(&cmd_str, dir);
                match ctx.ask(&question).await {
                    Some(true) if self.verdict(&cmd_str, dir) == before => {
                        is_approved = true;
                        approval_source = Some(super::verdict::ApprovalSource::McpElicitation);
                    }
                    Some(true) => return Err(anyhow!("refused: what this command runs changed while it waited for approval")),
                    Some(false) => return Err(anyhow!("refused: not approved by the person at the client. Do not retry it or run it another way; ask them")),
                    None => {}
                }
            }
        }

        if let Some(why) = verdict.as_ref().and_then(|v| {
            if v.risk == Risk::Ask && is_approved {
                None
            } else {
                refusal(v, model_approved)
            }
        }) {
            // For Ask refusals, register a non-secret pending request ID that the host/operator
            // can approve out-of-band via TokenApprover::approve_request. NEVER return a live
            // approval_token in the tool error message (otherwise the model could self-approve).
            if verdict.as_ref().is_some_and(|v| v.risk == Risk::Ask) {
                let req = self.token_approver.register_pending(
                    &cmd_str,
                    cwd.as_deref().map(std::path::Path::new),
                    &env_vars,
                    300,
                );
                return Err(anyhow!("{why}; approval_request_id: {}", req.request_id));
            }
            return Err(anyhow!(why));
        }
        let verdict = verdict.map(|v| {
            let mut j = v.json();
            if v.risk == Risk::Ask {
                j["approved"] = json!(true);
                if let Some(source) = approval_source {
                    j["approval_source"] = json!(source);
                }
            }
            j
        });

        let proc_id = self.manager.next_id().await;
        let started = chrono::Utc::now().to_rfc3339();

        // Build command (encode PowerShell scripts with UTF-16LE -EncodedCommand so
        // quotes, newlines, `$vars`, and here-strings never corrupt or truncate files).
        let mut cmd = Command::new(&shell);
        if is_powershell_shell(&shell) {
            let encoded = encode_powershell_encoded_command(&cmd_str);
            cmd.args([
                "-NoProfile",
                "-NonInteractive",
                "-InputFormat",
                "Text",
                "-OutputFormat",
                "Text",
                "-EncodedCommand",
                &encoded,
            ]);
        } else {
            cmd.arg("-c").arg(&cmd_str);
        }
        cmd.stdin(Stdio::null());
        cmd.stdout(Stdio::piped());
        cmd.stderr(Stdio::piped());
        // Its own process group, so a cancel stops what the shell started (`cargo` → `rustc`),
        // not only the shell.
        #[cfg(unix)]
        cmd.process_group(0);

        if let Some(ref dir) = cwd {
            cmd.current_dir(dir);
        }

        if let Some(ref env_vars) = args.env {
            for (k, v) in env_vars {
                cmd.env(k, v);
            }
        }
        // Mark every agent-spawned child process unconditionally after user env vars so
        // `hanzo-mcp broker` strictly refuses self-consent mutations even if renamed/copied.
        cmd.env(crate::broker::AGENT_EXEC_ENV, "1");

        let start = Instant::now();
        let mut child = cmd.spawn()?;
        let pid = child.id();

        // Every byte also goes to a log, so a process that outlives the
        // timeout keeps its output and `logs` can read it.
        let dir = std::env::temp_dir().join("hanzo-mcp");
        std::fs::create_dir_all(&dir)?;
        let (file, log) = tempfile::Builder::new()
            .prefix(&format!("{proc_id}-"))
            .suffix(".log")
            .tempfile_in(&dir)?
            .keep()?;
        let sink = Arc::new(std::sync::Mutex::new(file));
        let tail = ctx.wants_progress().then(|| Arc::new(std::sync::Mutex::new(String::new())));
        let out = drain(child.stdout.take(), sink.clone(), tail.clone());
        let err = drain(child.stderr.take(), sink, tail.clone());

        self.manager.register(ProcessInfo {
            proc_id: proc_id.clone(),
            pid,
            command: cmd_str.clone(),
            running: true,
            exit_code: None,
            started: started.clone(),
            log_file: Some(log.clone()),
        }).await;

        // The exit is recorded whether or not anyone is still waiting for it.
        let (done, exited) = tokio::sync::oneshot::channel();
        let manager = self.manager.clone();
        let id = proc_id.clone();
        tokio::spawn(async move {
            let code = child.wait().await.ok().and_then(|s| s.code()).unwrap_or(-1);
            let (stdout, stderr) = (out.await.unwrap_or_default(), err.await.unwrap_or_default());
            manager.update(&id, code).await;
            let _ = done.send((code, stdout, stderr));
        });

        // A cancel before this call answers kills the group. The watcher outlives this future,
        // since the transport drops it on a cancel; `returned` tells it the call answered, and a
        // command backgrounded on its timeout is left running, as it always was.
        let (returned, answered) = tokio::sync::oneshot::channel::<()>();
        if let Some(pid) = pid {
            let ctx = ctx.clone();
            tokio::spawn(async move {
                tokio::select! {
                    biased;
                    r = answered => if r.is_err() && ctx.is_cancelled() { kill_tree(pid) },
                    _ = ctx.cancelled() => kill_tree(pid),
                }
            });
        }
        let _ticker = tail.map(|tail| {
            let ctx = ctx.clone();
            Abort(tokio::spawn(async move {
                let mut every = tokio::time::interval(Duration::from_secs(1));
                every.tick().await;
                for secs in 1u64.. {
                    every.tick().await;
                    let line = tail.lock().map(|t| t.clone()).unwrap_or_default();
                    ctx.progress(secs as f64, None, (!line.is_empty()).then_some(line.as_str()));
                }
            }))
        });

        let mut exited = exited;
        let answer = tokio::time::timeout(Duration::from_secs(timeout), &mut exited).await;
        if ctx.one_shot && answer.is_err() {
            // A process handle cannot be reused across CLI invocations. Reap our own
            // process group, including children still writing to the inherited pipes.
            let _ = returned.send(());
            if let Some(pid) = pid {
                kill_tree(pid);
            }
            let _ = tokio::time::timeout(Duration::from_secs(5), exited).await;
            let _ = std::fs::remove_file(&log);
            return Err(anyhow!("Command timed out after {timeout}s"));
        }
        let _ = returned.send(());
        if matches!(answer, Ok(Ok(_))) {
            // The caller has the output inline; only a backgrounded run keeps a log.
            let _ = std::fs::remove_file(&log);
        }
        let mut result = match answer {
            Ok(Ok((exit_code, stdout, stderr))) => json!({
                "proc_id": proc_id,
                "exit_code": exit_code,
                "stdout": String::from_utf8_lossy(&stdout),
                "stderr": String::from_utf8_lossy(&stderr),
                "duration_ms": start.elapsed().as_millis() as u64,
                "status": if exit_code == 0 { "success" } else { "failed" }
            }),
            Ok(Err(_)) => return Err(anyhow!("Process failed: {proc_id}")),
            Err(_) => json!({
                "proc_id": proc_id,
                "exit_code": null,
                "status": "running",
                "message": format!("Command backgrounded after {timeout}s. exec(action='logs', proc_id='{proc_id}') reads its output; wait and kill take the same proc_id.")
            }),
        };
        if let Some(verdict) = verdict {
            result["verdict"] = verdict;
        }
        Ok(result)
    }

    async fn wait(&self, args: ExecToolArgs) -> Result<Value> {
        let proc_id = args.proc_id.ok_or_else(|| anyhow!("proc_id required"))?;

        let max_timeout_ms = 3_600_000u64; // 1 hour
        let default_timeout_ms = 600_000u64; // 10 minutes
        let timeout_ms = args.timeout_ms.unwrap_or(default_timeout_ms).min(max_timeout_ms);
        let start = Instant::now();
        let result = self.manager.wait_for_exit(&proc_id, Duration::from_millis(timeout_ms)).await?;
        Ok(match result {
            Some(done) => json!({
                "proc_id": proc_id,
                "exit_code": done.exit_code,
                "output": "",
                "status": "completed",
                "duration_ms": start.elapsed().as_millis() as u64
            }),
            None => json!({
                "proc_id": proc_id,
                "status": "timeout",
                "message": format!("Timed out after {}ms", timeout_ms)
            }),
        })
    }

    async fn ps(&self, args: ExecToolArgs) -> Result<Value> {
        let processes = self.manager.list().await;
        let mut results = Vec::new();

        for (id, info) in processes {
            // Filter by proc_id
            if let Some(ref filter_id) = args.proc_id {
                if id != *filter_id {
                    continue;
                }
            }

            // Filter by command pattern
            if let Some(ref filter) = args.filter {
                if !info.command.to_lowercase().contains(&filter.to_lowercase()) {
                    continue;
                }
            }

            results.push(json!({
                "proc_id": info.proc_id,
                "pid": info.pid,
                "command": info.command,
                "running": info.running,
                "exit_code": info.exit_code,
                "started": info.started
            }));
        }

        Ok(json!({
            "processes": results,
            "total": results.len()
        }))
    }

    async fn kill(&self, args: ExecToolArgs) -> Result<Value> {
        let proc_id = args.proc_id.ok_or_else(|| anyhow!("proc_id required"))?;

        let info = self.manager.get(&proc_id).await
            .ok_or_else(|| anyhow!("Process not found: {}", proc_id))?;

        let pid = info.pid.ok_or_else(|| anyhow!("Process has no PID"))?;

        // Resolve signal
        let sig = match args.signal.as_deref() {
            Some("KILL") | Some("9") => 9,
            Some("INT") | Some("2") => 2,
            Some("HUP") | Some("1") => 1,
            Some("QUIT") | Some("3") => 3,
            _ => 15, // TERM
        };

        #[cfg(unix)]
        {
            use nix::sys::signal::{kill, Signal};
            use nix::unistd::Pid;

            let signal = Signal::try_from(sig).unwrap_or(Signal::SIGTERM);
            match kill(Pid::from_raw(pid as i32), signal) {
                Ok(_) => Ok(json!({
                    "proc_id": proc_id,
                    "pid": pid,
                    "signal": sig,
                    "killed": true
                })),
                Err(nix::errno::Errno::ESRCH) => Ok(json!({
                    "proc_id": proc_id,
                    "pid": pid,
                    "signal": sig,
                    "killed": false,
                    "message": "Process already terminated"
                })),
                Err(e) => Err(anyhow!("Cannot kill process: {}", e)),
            }
        }

        #[cfg(not(unix))]
        {
            Err(anyhow!("kill not supported on this platform"))
        }
    }

    async fn logs(&self, args: ExecToolArgs) -> Result<Value> {
        let proc_id = args.proc_id.ok_or_else(|| anyhow!("proc_id required"))?;

        let info = self.manager.get(&proc_id).await
            .ok_or_else(|| anyhow!("Process not found: {}", proc_id))?;

        // If log file exists, read it
        if let Some(ref log_file) = info.log_file {
            if log_file.exists() {
                let content = tokio::fs::read_to_string(log_file).await?;
                let lines: Vec<&str> = content.lines().collect();
                let total_lines = lines.len();
                let tail = args.tail.unwrap_or(100);
                let output = if total_lines > tail {
                    lines[total_lines - tail..].join("\n")
                } else {
                    content
                };

                return Ok(json!({
                    "proc_id": proc_id,
                    "output": output,
                    "running": info.running,
                    "exit_code": info.exit_code,
                    "total_lines": total_lines
                }));
            }
        }

        Ok(json!({
            "proc_id": proc_id,
            "stdout": "",
            "stderr": "",
            "message": "No log file available"
        }))
    }

    fn help(&self) -> Result<Value> {
        let shell_name = std::path::Path::new(&self.shell)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("sh");

        Ok(json!({
            "name": "exec",
            "version": "0.12.0",
            "description": format!("Unified process execution tool (HIP-0300). Shell: {}", shell_name),
            "actions": {
                "exec": "Execute command (the ONE execution primitive)",
                "wait": "Wait for background process to complete",
                "ps": "List processes",
                "kill": "Kill process",
                "logs": "Get process logs"
            },
            "returns": "proc_id, exit_code, stdout, stderr",
            "auto_background": format!("{}s", AUTO_BACKGROUND_TIMEOUT)
        }))
    }
}

/// Output a caller still waiting gets back inline; the log keeps all of it.
const KEEP: usize = 4 << 20;

/// The longest line a progress notification carries, in characters.
const PROGRESS_LINE: usize = 200;

/// Copy a pipe into the log as it comes, and return what fits inline. With `tail`, the last
/// line printed is kept there for progress notifications.
fn drain<R>(
    pipe: Option<R>,
    log: Arc<std::sync::Mutex<std::fs::File>>,
    tail: Option<Arc<std::sync::Mutex<String>>>,
) -> tokio::task::JoinHandle<Vec<u8>>
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
{
    use std::io::Write as _;
    use tokio::io::AsyncReadExt as _;
    tokio::spawn(async move {
        let mut kept = Vec::new();
        let Some(mut pipe) = pipe else { return kept };
        let mut buf = [0u8; 8192];
        while let Ok(n) = pipe.read(&mut buf).await {
            if n == 0 {
                break;
            }
            if let Ok(mut f) = log.lock() {
                let _ = f.write_all(&buf[..n]);
            }
            if let Some(tail) = &tail {
                if let (Some(line), Ok(mut t)) = (last_line(&buf[..n]), tail.lock()) {
                    *t = line;
                }
            }
            let room = KEEP.saturating_sub(kept.len()).min(n);
            kept.extend_from_slice(&buf[..room]);
        }
        kept
    })
}

/// The last non-blank line in `chunk`, trimmed and cut to [`PROGRESS_LINE`] characters.
fn last_line(chunk: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(chunk);
    let line = text.lines().map(str::trim).filter(|l| !l.is_empty()).last()?;
    Some(line.chars().take(PROGRESS_LINE).collect())
}

/// Aborts its task when dropped: a ticker that must not outlive the call it reports on.
struct Abort(tokio::task::JoinHandle<()>);

impl Drop for Abort {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Stop `pid` and everything it started: TERM to its process group, KILL two seconds later to
/// whatever ignored it.
fn kill_tree(pid: u32) {
    #[cfg(unix)]
    {
        use nix::sys::signal::{killpg, Signal};
        use nix::unistd::Pid;
        let group = Pid::from_raw(pid as i32);
        if killpg(group, Signal::SIGTERM).is_ok() {
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(2)).await;
                let _ = killpg(group, Signal::SIGKILL);
            });
        }
    }
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("taskkill")
            .args(["/T", "/F", "/PID", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
}

/// MCP Tool Definition
#[derive(Debug, Serialize, Deserialize)]
pub struct ExecToolDefinition {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

impl ExecToolDefinition {
    pub fn new() -> Self {
        Self {
            name: "exec".to_string(),
            description: format!(
                r#"Unified process execution tool (HIP-0300).

Actions:
- exec: Execute command (the ONE primitive). For version control, use the git tool, including its push action for authorized publishing.
- wait: Wait for background process
- ps: List processes
- kill: Kill process
- logs: Get process logs

Returns: {{proc_id, exit_code, stdout, stderr}}
Auto-backgrounds commands after {}s.

Ask-level commands are put to the person at the client, who sees the exact command. Where the client cannot ask, they require out-of-band approval (a single-use approval_token issued by the host/operator or a matching operator policy). Model self-approval (approve: true) is not sufficient."#,
                AUTO_BACKGROUND_TIMEOUT
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["exec", "wait", "ps", "kill", "logs", "npx", "uvx", "help"],
                        "default": "help",
                        "description": "Action to perform (exec, wait, ps, kill, logs, npx, uvx)"
                    },
                    "package": {"type": "string", "description": "Package specifier for npx / uvx"},
                    "args": {"type": "array", "items": {"type": "string"}, "description": "Package arguments for npx / uvx"},
                    "command": {
                        "oneOf": [
                            {"type": "string"},
                            {"type": "array", "items": {"type": "string"}}
                        ],
                        "description": "Command to execute (string or array)"
                    },
                    "cwd": {"type": "string", "description": "Working directory"},
                    "workdir": {"type": "string", "description": "Alias for cwd (Rust parity)"},
                    "env": {
                        "type": "object",
                        "additionalProperties": {"type": "string"},
                        "description": "Environment variables"
                    },
                    "timeout": {"type": "integer", "description": "Timeout in seconds"},
                    "shell": {"type": "string", "description": "Shell to use"},
                    "proc_id": {"type": "string", "description": "Process ID"},
                    "timeout_ms": {"type": "integer", "description": "Wait timeout in milliseconds"},
                    "signal": {"type": "string", "description": "Kill signal"},
                    "tail": {"type": "integer", "description": "Number of log lines"},
                    "filter": {"type": "string", "description": "Filter for ps"},
                    "approve": {"type": "boolean", "description": "DEPRECATED: Model self-approval never satisfies Ask-level commands. Use an out-of-band approval_token instead."},
                    "approval_token": {"type": "string", "description": "Out-of-band single-use approval token minted by the host/operator, bound to the exact command + cwd + env."}
                }
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn completion_is_visible_to_early_late_and_concurrent_waiters() {
        let manager = ProcessManager::new();
        manager.register(ProcessInfo {
            proc_id: "test".into(), pid: None, command: "test".into(),
            running: true, exit_code: None, started: String::new(), log_file: None,
        }).await;
        assert!(manager.wait_for_exit("test", Duration::ZERO).await.unwrap().is_none());
        let wait = || manager.wait_for_exit("test", Duration::from_secs(2));
        let (a,b,_) = tokio::join!(wait(),wait(),manager.update("test", 17));
        for result in [a,b,wait().await] {
            assert_eq!(result.unwrap().unwrap().exit_code,Some(17));
        }
    }

    use tokio_util::sync::CancellationToken;

    fn command(cmd: &str, timeout: Option<u64>) -> ExecToolArgs {
        ExecToolArgs { action: "exec".into(), command: Some(json!(cmd)), timeout, ..Default::default() }
    }

    /// Whether a process whose command line holds `marker` is running.
    #[cfg(unix)]
    fn running(marker: &str) -> bool {
        let out = std::process::Command::new("pgrep").args(["-f", marker]).output().unwrap();
        !out.stdout.is_empty()
    }

    #[cfg(unix)]
    fn reap(marker: &str) {
        let _ = std::process::Command::new("pkill").args(["-9", "-f", marker]).status();
    }

    #[test]
    fn last_line_is_the_last_non_blank_line_trimmed_and_cut() {
        assert_eq!(last_line(b"one\ntwo\n").as_deref(), Some("two"));
        assert_eq!(last_line(b"one\r\ntwo\r\n\r\n  \n").as_deref(), Some("two"));
        assert_eq!(last_line(b"  padded  ").as_deref(), Some("padded"));
        assert_eq!(last_line(b"\n\n   \n"), None);
        assert_eq!(last_line(b""), None);
        let long = "é".repeat(PROGRESS_LINE + 50);
        let cut = last_line(long.as_bytes()).unwrap();
        assert_eq!(cut.chars().count(), PROGRESS_LINE, "cut by characters, never inside one");
        assert!(last_line(&[0xff, 0xfe, b'\n', b'o', b'k']).as_deref() == Some("ok"), "invalid UTF-8 does not panic");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_library_caller_dropping_the_future_kills_nothing() {
        // Dev and ffi.rs pass no Ctx: a dropped call leaves its command running, as before.
        let marker = format!("hanzo-lib-drop-{}", std::process::id());
        let tool = ExecTool::new();
        let call = tool.execute(command(&format!("sleep 20; echo {marker}"), None));
        assert!(tokio::time::timeout(Duration::from_millis(700), call).await.is_err());
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(running(&marker), "a dropped library call killed its command");
        reap(&marker);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_cancel_kills_the_group_even_if_the_call_is_still_awaited() {
        let marker = format!("hanzo-cancel-awaited-{}", std::process::id());
        let tool = ExecTool::new();
        let token = CancellationToken::new();
        let ctx = Ctx::new(token.clone());
        let started = Instant::now();
        let canceller = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            token.cancel();
        });
        let out: Value = serde_json::from_str(
            &tool.execute_with(command(&format!("sh -c 'sleep 20; echo {marker}' & wait"), None), &ctx).await.unwrap(),
        ).unwrap();
        canceller.await.unwrap();
        assert!(started.elapsed() < Duration::from_secs(5), "the call waited for the command: {:?}", started.elapsed());
        assert_ne!(out["exit_code"], 0, "{out}");
        assert!(!running(&marker), "the shell's child outlived the cancel");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_command_that_ignores_term_is_killed() {
        let marker = format!("hanzo-ignores-term-{}", std::process::id());
        let tool = ExecTool::new();
        let token = CancellationToken::new();
        let ctx = Ctx::new(token.clone());
        // A shell that ignores TERM and never ends on its own: only KILL stops it.
        let call = tool.execute_with(command(&format!("trap '' TERM; while :; do sleep 0.2; done; echo {marker}"), None), &ctx);
        tokio::pin!(call);
        assert!(tokio::time::timeout(Duration::from_millis(500), &mut call).await.is_err());
        assert!(running(&marker));
        token.cancel();
        tokio::time::sleep(Duration::from_millis(1000)).await;
        assert!(running(&marker), "TERM alone stopped a shell that ignores it; the test proves nothing");
        let done = tokio::time::timeout(Duration::from_secs(5), &mut call).await;
        assert!(done.is_ok(), "KILL never followed TERM");
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!running(&marker), "still running after KILL");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_cancel_after_backgrounding_leaves_the_command_running() {
        let marker = format!("hanzo-bg-cancel-{}", std::process::id());
        let tool = ExecTool::new();
        let token = CancellationToken::new();
        let ctx = Ctx::new(token.clone());
        let out: Value = serde_json::from_str(
            &tool.execute_with(command(&format!("sleep 20; echo {marker}"), Some(1)), &ctx).await.unwrap(),
        ).unwrap();
        assert_eq!(out["status"], "running", "{out}");
        token.cancel();
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(running(&marker), "a backgrounded command died with a late cancel");
        reap(&marker);
    }

    #[tokio::test]
    async fn progress_ticks_while_running_and_stops_once_answered() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let ctx = Ctx::new(CancellationToken::new()).with_progress(json!("t"), tx);
        let long = "x".repeat(500);
        let tool = ExecTool::new();
        tool.execute_with(command(&format!("echo first; sleep 1.3; echo {long}; sleep 1.3"), None), &ctx).await.unwrap();
        let mut notes = Vec::new();
        while let Ok(line) = rx.try_recv() {
            notes.push(serde_json::from_str::<Value>(&line).unwrap()["params"].clone());
        }
        assert!(notes.len() >= 2, "{notes:?}");
        assert!(notes.iter().all(|n| n["message"].as_str().map_or(true, |m| m.chars().count() <= PROGRESS_LINE)));
        assert!(notes.iter().any(|n| n["message"] == "first"));
        assert!(notes.iter().any(|n| n["message"].as_str().is_some_and(|m| m.starts_with("xxx"))));
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert!(rx.try_recv().is_err(), "progress kept coming after the answer");
    }

    #[tokio::test]
    async fn progress_stops_when_the_command_is_backgrounded() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let ctx = Ctx::new(CancellationToken::new()).with_progress(json!(1), tx);
        let marker = format!("hanzo-bg-progress-{}", std::process::id());
        let out: Value = serde_json::from_str(
            &ExecTool::new().execute_with(command(&format!("sleep 6; echo {marker}"), Some(2)), &ctx).await.unwrap(),
        ).unwrap();
        assert_eq!(out["status"], "running");
        while rx.try_recv().is_ok() {}
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert!(rx.try_recv().is_err(), "progress kept coming for a backgrounded command");
        #[cfg(unix)]
        reap(&marker);
    }

    #[tokio::test]
    async fn test_exec_simple() {
        let tool = ExecTool::new();
        let args = ExecToolArgs {
            action: "exec".to_string(),
            command: Some(Value::String("echo hello".to_string())),
            ..Default::default()
        };

        let result = tool.execute(args).await;
        assert!(result.is_ok());
        let output = result.unwrap();
        assert!(output.contains("hello"));
    }

    #[tokio::test]
    async fn test_exec_array_command() {
        let tool = ExecTool::new();
        let args = ExecToolArgs {
            action: "exec".to_string(),
            command: Some(Value::Array(vec![
                Value::String("echo".to_string()),
                Value::String("hello world".to_string()),
            ])),
            ..Default::default()
        };

        let result = tool.execute(args).await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn a_backgrounded_process_keeps_its_output_and_its_exit() {
        let tool = ExecTool::new();
        let run = |action: &str, extra: Value| {
            let mut a = json!({"action": action});
            a.as_object_mut().unwrap().extend(extra.as_object().cloned().unwrap());
            serde_json::from_value::<ExecToolArgs>(a).unwrap()
        };
        let started: Value = serde_json::from_str(
            &tool.execute(run("exec", json!({"command": "echo early; sleep 2; echo late", "timeout": 1}))).await.unwrap(),
        )
        .unwrap();
        assert_eq!(started["status"], "running");
        let id = started["proc_id"].as_str().unwrap().to_string();

        let waited: Value = serde_json::from_str(&tool.execute(run("wait", json!({"proc_id": id}))).await.unwrap()).unwrap();
        assert_eq!((waited["status"].clone(), waited["exit_code"].clone()), (json!("completed"), json!(0)));
        let logs: Value = serde_json::from_str(&tool.execute(run("logs", json!({"proc_id": id}))).await.unwrap()).unwrap();
        assert_eq!(logs["output"], "early\nlate\n");
    }

    #[tokio::test]
    async fn test_ps() {
        let tool = ExecTool::new();
        let args = ExecToolArgs {
            action: "ps".to_string(),
            ..Default::default()
        };

        let result = tool.execute(args).await;
        assert!(result.is_ok());
        let output = result.unwrap();
        assert!(output.contains("processes"));
    }

    #[tokio::test]
    async fn test_help() {
        let tool = ExecTool::new();
        let args = ExecToolArgs {
            action: "help".to_string(),
            ..Default::default()
        };

        let result = tool.execute(args).await;
        assert!(result.is_ok());
        let output = result.unwrap();
        assert!(output.contains("exec"));
        assert!(output.contains("exec"));
    }

    #[test]
    fn test_powershell_encoded_command_roundtrip() {
        assert!(is_powershell_shell("pwsh.exe"));
        assert!(is_powershell_shell(r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe"));
        assert!(!is_powershell_shell("/bin/bash"));

        let py = "class LLMClient:\n    \"\"\"doc \"quotes\" 'single' $env:KEY\"\"\"\n";
        let b64 = encode_powershell_encoded_command(py);
        use base64::Engine as _;
        let bytes = base64::engine::general_purpose::STANDARD.decode(b64).unwrap();
        let units: Vec<u16> = bytes.chunks_exact(2).map(|p| u16::from_le_bytes([p[0], p[1]])).collect();
        let decoded = String::from_utf16(&units).unwrap();
        assert!(decoded.contains(py));
        assert!(decoded.contains("[System.Text.UTF8Encoding]::new($false)"));
    }
}

#[cfg(any(unix, windows))]
#[tokio::test]
async fn read_only_session_refuses_exec_and_does_not_modify_file() {
    let tool = ExecTool::new();
    let tmp = std::env::temp_dir().join(format!("hanzo-ro-{}.txt", std::process::id()));
    std::fs::write(&tmp, "original
").unwrap();

    let args = ExecToolArgs {
        action: "exec".into(),
        command: Some(Value::String(format!("echo appended >> {}", tmp.display()))),
        read_only: Some(true),
        ..Default::default()
    };
    let ctx = Ctx::new(Default::default()).with_read_only(true);
    let result = tool.execute_with(args, &ctx).await;
    assert!(result.is_err(), "{:?}", result);
    let err = result.unwrap_err().to_string();
    assert!(err.contains("read-only"), "{err}");
    assert!(!err.contains("appended"), "{err}");
    assert_eq!(std::fs::read_to_string(&tmp).unwrap(), "original
", "file was modified");
    let _ = std::fs::remove_file(&tmp);
}

#[cfg(windows)]
#[tokio::test]
async fn read_only_refuses_exec_on_windows_path_including_interactive() {
    let tool = ExecTool::new();
    let args = ExecToolArgs {
        action: "exec".into(),
        command: Some(Value::String("echo hi".to_string())),
        shell: Some("powershell.exe".to_string()),
        read_only: Some(true),
        ..Default::default()
    };
    let ctx = Ctx::new(Default::default()).with_read_only(true);
    let result = tool.execute_with(args, &ctx).await;
    assert!(result.is_err(), "{:?}", result);
    assert!(result.unwrap_err().to_string().contains("read-only"));
}

#[tokio::test]
async fn writable_session_still_runs_and_powershell_uses_encoded_command() {
    let tool = ExecTool::new();
    let args = ExecToolArgs {
        action: "exec".into(),
        command: Some(Value::String("echo hello".to_string())),
        read_only: Some(false),
        ..Default::default()
    };
    let ctx = Ctx::new(Default::default()).with_read_only(false);
    let result = tool.execute_with(args, &ctx).await;
    assert!(result.is_ok(), "{:?}", result);
}

fn is_powershell_shell(shell: &str) -> bool {
    let base = shell
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(shell)
        .to_ascii_lowercase();
    matches!(
        base.as_str(),
        "pwsh" | "pwsh.exe" | "powershell" | "powershell.exe"
    )
}

fn encode_powershell_encoded_command(script: &str) -> String {
    use base64::Engine as _;
    let wrapped = format!(
        "$ProgressPreference = 'SilentlyContinue'\n\
         if ($PSStyle) {{ $PSStyle.OutputRendering = 'PlainText' }}\n\
         try {{ $OutputEncoding = [Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false) }} catch {{}}\n\
         {script}\n\n\
         $__ok = $?; $__code = $LASTEXITCODE\n\
         if (-not $__ok) {{ if ($__code) {{ exit $__code }} else {{ exit 1 }} }}\n\
         exit 0\n"
    );
    let mut utf16le = Vec::with_capacity(wrapped.len() * 2);
    for unit in wrapped.encode_utf16() {
        utf16le.extend_from_slice(&unit.to_le_bytes());
    }
    base64::engine::general_purpose::STANDARD.encode(utf16le)
}
