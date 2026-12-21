//! Native persistent stateful workspace REPL tool (`repl`).
//!
//! Exposes one compact multi-language REPL tool (`lang: "py" | "ts" | "js" | "rs" | "go" | "cpp" | "sh"`,
//! default `"py"`, explicitly rejecting `"p"` and unknown identifiers):
//! - `py`: persistent Python 3 worker with NDJSON sentinel framing, warm globals,
//!   stdout/stderr capture, last-expression `repr`, and structured tracebacks.
//! - `js` / `ts`: persistent Node.js `vm.createContext` worker keeping bindings warm across turns.
//! - `sh`: persistent `/bin/sh` subshell with randomized sentinel framing keeping cwd and env warm.
//! - `rs` / `go` / `cpp`: cached incremental scratch runners under a per-session temp directory.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex;

use super::{envelope_err, envelope_ok};
use crate::{MCPTool, ToolResult};

const FRAME_PREFIX: &str = "__HANZO_REPL_FRAME_7f3a__:";
const DEFAULT_TIMEOUT_SECS: u64 = 30;
const MAX_TIMEOUT_SECS: u64 = 300;
const MAX_OUTPUT_BYTES: usize = 64 * 1024;
static CALL_SEQ: AtomicU64 = AtomicU64::new(1);

/// Canonical REPL language identifiers (strict one-way enum; `"p"` is explicitly rejected).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReplLang {
    Py,
    Ts,
    Js,
    Rs,
    Go,
    Cpp,
    Sh,
}

impl ReplLang {
    /// All canonical wire language identifiers.
    pub const ALL: &'static [&'static str] = &["py", "ts", "js", "rs", "go", "cpp", "sh"];

    /// Canonical wire string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Py => "py",
            Self::Ts => "ts",
            Self::Js => "js",
            Self::Rs => "rs",
            Self::Go => "go",
            Self::Cpp => "cpp",
            Self::Sh => "sh",
        }
    }

    /// Parse an optional `lang` parameter; defaults to `py` when omitted.
    /// Explicitly rejects `"p"`, empty string, and any unknown identifier.
    pub fn parse(raw: Option<&str>) -> std::result::Result<Self, String> {
        match raw {
            None => Ok(Self::Py),
            Some(s) => match s.trim() {
                "py" => Ok(Self::Py),
                "ts" => Ok(Self::Ts),
                "js" => Ok(Self::Js),
                "rs" => Ok(Self::Rs),
                "go" => Ok(Self::Go),
                "cpp" => Ok(Self::Cpp),
                "sh" => Ok(Self::Sh),
                other => Err(format!(
                    "invalid repl lang '{other}' (expected one of: {})",
                    Self::ALL.join(", ")
                )),
            },
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReplArgs {
    code: String,
    lang: Option<String>,
    #[serde(default)]
    reset: bool,
    timeout_secs: Option<u64>,
    cwd: Option<String>,
}

const PY_DRIVER: &str = r#"
import ast, io, json, sys, traceback, contextlib

PREFIX = "__HANZO_REPL_FRAME_7f3a__:"
G = {"__name__": "__main__"}
sys.path.insert(0, ".")

def run_cell(code):
    out = io.StringIO()
    err = io.StringIO()
    exit_code = 0
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
        try:
            tree = ast.parse(code, mode="exec")
            if tree.body and isinstance(tree.body[-1], ast.Expr):
                last = ast.Expression(tree.body.pop().value)
                if tree.body:
                    exec(compile(tree, "<repl>", "exec"), G, G)
                val = eval(compile(last, "<repl>", "eval"), G, G)
                if val is not None:
                    print(repr(val))
            else:
                exec(compile(tree, "<repl>", "exec"), G, G)
        except SystemExit as e:
            exit_code = int(e.code) if isinstance(e.code, int) else (0 if e.code is None else 1)
        except BaseException:
            exit_code = 1
            traceback.print_exc(file=err)
    return {"exit_code": exit_code, "stdout": out.getvalue(), "stderr": err.getvalue()}

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    res = run_cell(req.get("code", ""))
    sys.__stdout__.write(PREFIX + json.dumps(res) + "\n")
    sys.__stdout__.flush()
"#;

const JS_DRIVER: &str = r#"
const readline = require("readline");
const vm = require("vm");
const util = require("util");
const moduleMod = require("module");

const PREFIX = "__HANZO_REPL_FRAME_7f3a__:";
const IS_TS = process.env.HANZO_REPL_TS === "1";

const ctxObj = {
  console: {},
  require,
  process,
  Buffer,
  setTimeout,
  clearTimeout,
  setInterval,
  clearInterval,
  URL,
  URLSearchParams,
};
ctxObj.globalThis = ctxObj;
const ctx = vm.createContext(ctxObj);

function stripTs(code) {
  if (!IS_TS) return code;
  if (typeof moduleMod.stripTypeScriptTypes === "function") {
    return moduleMod.stripTypeScriptTypes(code, { mode: "strip" });
  }
  return code;
}

const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on("line", (line) => {
  const trimmed = line.trim();
  if (!trimmed) return;
  let stdout = "";
  let stderr = "";
  let exit_code = 0;
  const fmt = (...a) => util.format(...a);
  ctxObj.console = {
    log: (...a) => { stdout += fmt(...a) + "\n"; },
    info: (...a) => { stdout += fmt(...a) + "\n"; },
    warn: (...a) => { stderr += fmt(...a) + "\n"; },
    error: (...a) => { stderr += fmt(...a) + "\n"; },
  };
  try {
    const req = JSON.parse(trimmed);
    const src = stripTs(String(req.code || ""));
    const val = vm.runInContext(src, ctx, { filename: IS_TS ? "<repl.ts>" : "<repl.js>" });
    if (val !== undefined && stdout === "") {
      stdout += util.inspect(val) + "\n";
    }
  } catch (e) {
    exit_code = 1;
    stderr += (e && e.stack ? e.stack : String(e)) + "\n";
  }
  process.stdout.write(PREFIX + JSON.stringify({ exit_code, stdout, stderr }) + "\n");
});
"#;

fn is_secret_env_key(key: &str) -> bool {
    let u = key.to_ascii_uppercase();
    u.ends_with("_API_KEY")
        || u.ends_with("_TOKEN")
        || u.ends_with("_SECRET")
        || u.ends_with("_PASSWORD")
        || u.starts_with("AWS_")
        || u == "HANZO_API_KEY"
        || u == "HANZO_USER_KEY"
        || u == "OPENAI_API_KEY"
        || u == "ANTHROPIC_API_KEY"
        || u == "GITHUB_TOKEN"
        || u == "GH_TOKEN"
}

fn configure_env(cmd: &mut Command) {
    cmd.env_clear();
    for (k, v) in std::env::vars() {
        if !is_secret_env_key(&k) {
            cmd.env(k, v);
        }
    }
}

fn clamp_output(mut s: String) -> String {
    if s.len() > MAX_OUTPUT_BYTES {
        let mut end = MAX_OUTPUT_BYTES;
        while !s.is_char_boundary(end) && end > 0 {
            end -= 1;
        }
        s.truncate(end);
        s.push_str("\n... [output truncated]");
    }
    s
}

struct PersistentWorker {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    cwd: PathBuf,
}

impl PersistentWorker {
    fn kill_now(&mut self) {
        let _ = self.child.start_kill();
    }
}

impl Drop for PersistentWorker {
    fn drop(&mut self) {
        self.kill_now();
    }
}

struct ReplPool {
    workers: HashMap<ReplLang, PersistentWorker>,
    scratch_root: PathBuf,
}

impl ReplPool {
    fn new() -> Self {
        let nonce = CALL_SEQ.fetch_add(1, Ordering::Relaxed);
        let scratch_root = std::env::temp_dir()
            .join(format!("hanzo-mcp-repl-{}-{nonce}", std::process::id()));
        Self {
            workers: HashMap::new(),
            scratch_root,
        }
    }

    fn reset_lang(&mut self, lang: ReplLang) {
        if let Some(mut w) = self.workers.remove(&lang) {
            w.kill_now();
        }
        let dir = self.scratch_root.join(lang.as_str());
        let _ = std::fs::remove_dir_all(&dir);
    }

    async fn spawn_worker(&self, lang: ReplLang, cwd: &Path) -> Result<PersistentWorker> {
        let mut cmd = match lang {
            ReplLang::Py => {
                let py = if which::which("python3").is_ok() {
                    "python3"
                } else {
                    "python"
                };
                let mut c = Command::new(py);
                c.args(["-u", "-c", PY_DRIVER]);
                c
            }
            ReplLang::Js | ReplLang::Ts => {
                let mut c = Command::new("node");
                c.args(["-e", JS_DRIVER]);
                c
            }
            ReplLang::Sh => {
                let mut c = Command::new("/bin/sh");
                c.arg("-s");
                c
            }
            _ => bail!("{} does not use a persistent worker", lang.as_str()),
        };

        configure_env(&mut cmd);
        if lang == ReplLang::Ts {
            cmd.env("HANZO_REPL_TS", "1");
        }
        cmd.current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);

        let mut child = cmd
            .spawn()
            .with_context(|| format!("failed to spawn {} repl worker", lang.as_str()))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| anyhow!("missing repl stdin"))?;
        let stdout = BufReader::new(
            child
                .stdout
                .take()
                .ok_or_else(|| anyhow!("missing repl stdout"))?,
        );
        Ok(PersistentWorker {
            child,
            stdin,
            stdout,
            cwd: cwd.to_path_buf(),
        })
    }

    async fn run_persistent(
        &mut self,
        lang: ReplLang,
        code: &str,
        cwd: &Path,
        timeout: Duration,
    ) -> Result<(i32, String, String, bool)> {
        let need_spawn = match self.workers.get_mut(&lang) {
            Some(w) => w.cwd != cwd || w.child.try_wait().ok().flatten().is_some(),
            None => true,
        };
        if need_spawn {
            if let Some(mut old) = self.workers.remove(&lang) {
                old.kill_now();
            }
            let worker = self.spawn_worker(lang, cwd).await?;
            self.workers.insert(lang, worker);
        }

        let worker = self
            .workers
            .get_mut(&lang)
            .ok_or_else(|| anyhow!("missing repl worker"))?;

        if lang == ReplLang::Sh {
            let seq = CALL_SEQ.fetch_add(1, Ordering::Relaxed);
            let sentinel = format!("__HANZO_SH_END_{}_{seq}__", std::process::id());
            let script = format!(
                "{code}\n__hz_rc=$?\nprintf '\\n{sentinel}:%d\\n' \"$__hz_rc\"\n"
            );
            worker.stdin.write_all(script.as_bytes()).await?;
            worker.stdin.flush().await?;

            let read_fut = async {
                let mut out = String::new();
                let mut line = String::new();
                loop {
                    line.clear();
                    let n = worker.stdout.read_line(&mut line).await?;
                    if n == 0 {
                        return Err(anyhow!("sh repl worker exited unexpectedly"));
                    }
                    let trimmed = line.trim_end_matches(['\r', '\n']);
                    if let Some(rc_str) = trimmed.strip_prefix(&format!("{sentinel}:")) {
                        let rc = rc_str.trim().parse::<i32>().unwrap_or(1);
                        if out.ends_with('\n') {
                            out.pop();
                        }
                        return Ok((rc, out, String::new()));
                    }
                    out.push_str(&line);
                }
            };

            return match tokio::time::timeout(timeout, read_fut).await {
                Ok(Ok((rc, out, err))) => Ok((rc, clamp_output(out), clamp_output(err), false)),
                Ok(Err(e)) => {
                    self.reset_lang(lang);
                    Err(e)
                }
                Err(_) => {
                    self.reset_lang(lang);
                    Ok((124, String::new(), format!("repl timed out after {}s", timeout.as_secs()), true))
                }
            };
        }

        let payload = format!("{}\n", json!({ "code": code }));
        worker.stdin.write_all(payload.as_bytes()).await?;
        worker.stdin.flush().await?;

        let read_fut = async {
            let mut line = String::new();
            loop {
                line.clear();
                let n = worker.stdout.read_line(&mut line).await?;
                if n == 0 {
                    return Err(anyhow!("{} repl worker exited unexpectedly", lang.as_str()));
                }
                if let Some(json_str) = line.trim_end_matches(['\r', '\n']).strip_prefix(FRAME_PREFIX) {
                    let v: Value = serde_json::from_str(json_str)?;
                    let rc = v["exit_code"].as_i64().unwrap_or(1) as i32;
                    let out = v["stdout"].as_str().unwrap_or("").to_string();
                    let err = v["stderr"].as_str().unwrap_or("").to_string();
                    return Ok((rc, out, err));
                }
            }
        };

        match tokio::time::timeout(timeout, read_fut).await {
            Ok(Ok((rc, out, err))) => Ok((rc, clamp_output(out), clamp_output(err), false)),
            Ok(Err(e)) => {
                self.reset_lang(lang);
                Err(e)
            }
            Err(_) => {
                self.reset_lang(lang);
                Ok((
                    124,
                    String::new(),
                    format!("repl timed out after {}s", timeout.as_secs()),
                    true,
                ))
            }
        }
    }

    async fn run_compiled(
        &self,
        lang: ReplLang,
        code: &str,
        cwd: &Path,
        timeout: Duration,
    ) -> Result<(i32, String, String, bool)> {
        let dir = self.scratch_root.join(lang.as_str());
        std::fs::create_dir_all(&dir)?;

        let mut h = Sha256::new();
        h.update(lang.as_str().as_bytes());
        h.update(b":");
        h.update(code.as_bytes());
        let hash = format!("{:x}", h.finalize());
        let short = &hash[..16];

        match lang {
            ReplLang::Rs => {
                let src = dir.join(format!("cell_{short}.rs"));
                let bin = dir.join(format!("cell_{short}"));
                let wrapped = if code.contains("fn main") {
                    code.to_string()
                } else {
                    format!("fn main() {{\n{code}\n}}\n")
                };
                if !bin.exists() {
                    std::fs::write(&src, wrapped)?;
                    let (rc, out, err, timed_out) = run_oneshot(
                        "rustc",
                        &[
                            "--edition=2021",
                            src.to_str().unwrap_or_default(),
                            "-o",
                            bin.to_str().unwrap_or_default(),
                        ],
                        cwd,
                        timeout,
                    )
                    .await?;
                    if timed_out || rc != 0 {
                        return Ok((rc, out, err, timed_out));
                    }
                }
                run_oneshot(bin.to_str().unwrap_or_default(), &[], cwd, timeout).await
            }
            ReplLang::Go => {
                let cell_dir = dir.join(format!("go_{short}"));
                std::fs::create_dir_all(&cell_dir)?;
                let src = cell_dir.join("main.go");
                let wrapped = if code.contains("package ") {
                    code.to_string()
                } else {
                    format!("package main\nfunc main() {{\n{code}\n}}\n")
                };
                std::fs::write(&src, wrapped)?;
                run_oneshot("go", &["run", src.to_str().unwrap_or_default()], cwd, timeout).await
            }
            ReplLang::Cpp => {
                let src = dir.join(format!("cell_{short}.cpp"));
                let bin = dir.join(format!("cell_{short}"));
                let wrapped = if code.contains("int main") {
                    code.to_string()
                } else {
                    format!("#include <iostream>\nint main() {{\n{code}\nreturn 0;\n}}\n")
                };
                if !bin.exists() {
                    std::fs::write(&src, wrapped)?;
                    let compiler = if which::which("c++").is_ok() {
                        "c++"
                    } else if which::which("g++").is_ok() {
                        "g++"
                    } else {
                        "clang++"
                    };
                    let (rc, out, err, timed_out) = run_oneshot(
                        compiler,
                        &[
                            "-std=c++20",
                            src.to_str().unwrap_or_default(),
                            "-o",
                            bin.to_str().unwrap_or_default(),
                        ],
                        cwd,
                        timeout,
                    )
                    .await?;
                    if timed_out || rc != 0 {
                        return Ok((rc, out, err, timed_out));
                    }
                }
                run_oneshot(bin.to_str().unwrap_or_default(), &[], cwd, timeout).await
            }
            _ => bail!("unsupported compiled lang: {}", lang.as_str()),
        }
    }
}

impl Drop for ReplPool {
    fn drop(&mut self) {
        self.workers.clear();
        let _ = std::fs::remove_dir_all(&self.scratch_root);
    }
}

async fn run_oneshot(
    program: &str,
    args: &[&str],
    cwd: &Path,
    timeout: Duration,
) -> Result<(i32, String, String, bool)> {
    let mut cmd = Command::new(program);
    configure_env(&mut cmd);
    cmd.args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = cmd
        .spawn()
        .with_context(|| format!("failed to spawn `{program}`"))?;
    let mut out_pipe = child.stdout.take().ok_or_else(|| anyhow!("missing stdout"))?;
    let mut err_pipe = child.stderr.take().ok_or_else(|| anyhow!("missing stderr"))?;

    let wait_fut = async move {
        let mut out_buf = Vec::new();
        let mut err_buf = Vec::new();
        let (r1, r2) = tokio::join!(
            out_pipe.read_to_end(&mut out_buf),
            err_pipe.read_to_end(&mut err_buf)
        );
        r1?;
        r2?;
        let status = child.wait().await?;
        Ok::<_, anyhow::Error>((
            status.code().unwrap_or(1),
            clamp_output(String::from_utf8_lossy(&out_buf).into_owned()),
            clamp_output(String::from_utf8_lossy(&err_buf).into_owned()),
        ))
    };

    match tokio::time::timeout(timeout, wait_fut).await {
        Ok(Ok((rc, out, err))) => Ok((rc, out, err, false)),
        Ok(Err(e)) => Err(e),
        Err(_) => Ok((
            124,
            String::new(),
            format!("repl timed out after {}s", timeout.as_secs()),
            true,
        )),
    }
}

pub struct ReplTool {
    pool: Arc<Mutex<ReplPool>>,
}

impl ReplTool {
    pub fn new() -> Self {
        Self {
            pool: Arc::new(Mutex::new(ReplPool::new())),
        }
    }

    pub fn schema() -> Value {
        json!({
            "name": "repl",
            "description": "Run stateful code in a persistent workspace REPL (py default; ts, js, rs, go, cpp, sh). Rejects \"p\" and unknown languages.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "code": {
                        "type": "string",
                        "description": "Source code to execute in the workspace REPL."
                    },
                    "lang": {
                        "type": "string",
                        "enum": ["py", "ts", "js", "rs", "go", "cpp", "sh"],
                        "default": "py",
                        "description": "REPL language (default: \"py\"; \"p\" is explicitly rejected)."
                    },
                    "reset": {
                        "type": "boolean",
                        "default": false,
                        "description": "Reset persistent session state for this language before executing."
                    },
                    "timeout_secs": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Per-call timeout in seconds (default: 30, max: 300)."
                    },
                    "cwd": {
                        "type": "string",
                        "description": "Optional working directory for execution."
                    }
                },
                "required": ["code"],
                "additionalProperties": false
            }
        })
    }
}

impl Default for ReplTool {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl MCPTool for ReplTool {
    fn name(&self) -> &str {
        "repl"
    }

    fn description(&self) -> &str {
        "Run stateful code in a persistent workspace REPL (py default; ts, js, rs, go, cpp, sh). Rejects \"p\" and unknown languages."
    }

    fn parameters(&self) -> Value {
        Self::schema()["inputSchema"].clone()
    }

    async fn execute(&self, params: Value) -> Result<ToolResult> {
        let args: ReplArgs = match serde_json::from_value(params) {
            Ok(a) => a,
            Err(e) => {
                return Ok(ToolResult::ok(envelope_err(
                    "repl",
                    "parse",
                    "INVALID_ARGS",
                    e.to_string(),
                )));
            }
        };

        let lang = match ReplLang::parse(args.lang.as_deref()) {
            Ok(l) => l,
            Err(msg) => {
                return Ok(ToolResult::ok(envelope_err(
                    "repl",
                    args.lang.as_deref().unwrap_or("py"),
                    "INVALID_ARGS",
                    msg,
                )));
            }
        };

        if let Some(0) = args.timeout_secs {
            return Ok(ToolResult::ok(envelope_err(
                "repl",
                lang.as_str(),
                "INVALID_ARGS",
                "timeout_secs must be >= 1",
            )));
        }

        let timeout = Duration::from_secs(
            args.timeout_secs
                .unwrap_or(DEFAULT_TIMEOUT_SECS)
                .clamp(1, MAX_TIMEOUT_SECS),
        );

        let cwd = match args.cwd.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(p) => {
                let pb = PathBuf::from(p);
                if !pb.is_dir() {
                    return Ok(ToolResult::ok(envelope_err(
                        "repl",
                        lang.as_str(),
                        "INVALID_ARGS",
                        format!("cwd does not exist or is not a directory: {p}"),
                    )));
                }
                pb
            }
            None => std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
        };

        let started = Instant::now();
        let mut pool = self.pool.lock().await;
        if args.reset {
            pool.reset_lang(lang);
        }

        let res = match lang {
            ReplLang::Py | ReplLang::Js | ReplLang::Ts | ReplLang::Sh => {
                pool.run_persistent(lang, &args.code, &cwd, timeout).await
            }
            ReplLang::Rs | ReplLang::Go | ReplLang::Cpp => {
                pool.run_compiled(lang, &args.code, &cwd, timeout).await
            }
        };

        let duration_ms = started.elapsed().as_millis() as u64;
        match res {
            Ok((exit_code, stdout, stderr, timed_out)) => Ok(ToolResult::ok(envelope_ok(
                "repl",
                lang.as_str(),
                json!({
                    "lang": lang.as_str(),
                    "exit_code": exit_code,
                    "timed_out": timed_out,
                    "duration_ms": duration_ms,
                    "stdout": stdout,
                    "stderr": stderr,
                    "reset": args.reset,
                }),
            ))),
            Err(e) => Ok(ToolResult::ok(envelope_err(
                "repl",
                lang.as_str(),
                "REPL_ERROR",
                e.to_string(),
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repl_lang_defaults_to_py_and_rejects_p() {
        assert_eq!(ReplLang::parse(None).unwrap(), ReplLang::Py);
        assert_eq!(ReplLang::parse(Some("py")).unwrap(), ReplLang::Py);
        assert_eq!(ReplLang::parse(Some("ts")).unwrap(), ReplLang::Ts);
        assert_eq!(ReplLang::parse(Some("js")).unwrap(), ReplLang::Js);
        assert_eq!(ReplLang::parse(Some("rs")).unwrap(), ReplLang::Rs);
        assert_eq!(ReplLang::parse(Some("go")).unwrap(), ReplLang::Go);
        assert_eq!(ReplLang::parse(Some("cpp")).unwrap(), ReplLang::Cpp);
        assert_eq!(ReplLang::parse(Some("sh")).unwrap(), ReplLang::Sh);
        let err = ReplLang::parse(Some("p")).unwrap_err();
        assert!(err.contains("invalid repl lang 'p'"), "{err}");
        assert!(ReplLang::parse(Some("python")).is_err());
        assert!(ReplLang::parse(Some("")).is_err());
    }
}
