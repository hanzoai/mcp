//! Pure-Rust persistent Chromium CDP fallback (`HeadlessCdpFallback`) for
//! `browser` and `cdp` tools.
//!
//! Automatically activates when the Hanzo Browser Extension over native ZAP is
//! unpaired or unreachable, or when `target_browser` is `"embedded"`,
//! `"sandbox"`, or `"nanobrowser"`. Uses zero external Node/JS driver scripts — only
//! `tokio-tungstenite` (RFC6455 CDP WebSocket) and `reqwest`, plus Unix
//! `SIGSTOP`/`SIGCONT` for rapid low-overhead suspend/resume with a persistent
//! user profile.

use anyhow::{anyhow, Context, Result};
use base64::Engine as _;
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::sync::Mutex;
use tokio_tungstenite::{tungstenite::Message, WebSocketStream};
use walkdir::WalkDir;

use super::browser_tool::{capture, BrowserToolArgs};

/// Backend tag surfaced in every response from this fallback.
pub const FALLBACK_BACKEND: &str = "headless_cdp_fallback";

const DEFAULT_CDP_TIMEOUT: Duration = Duration::from_secs(30);
const LAUNCH_POLL_INTERVAL: Duration = Duration::from_millis(50);
const LAUNCH_TIMEOUT: Duration = Duration::from_secs(12);

/// Lifecycle state persisted in `state.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SandboxState {
    Running,
    Suspended,
    Stopped,
}

impl SandboxState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Suspended => "suspended",
            Self::Stopped => "stopped",
        }
    }
}

/// Persistent state schema stored at `state.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BrowserSandboxState {
    pub state: SandboxState,
    pub pid: Option<u32>,
    pub cdp_port: Option<u16>,
    pub url: Option<String>,
    pub updated_at: String,
}

impl Default for BrowserSandboxState {
    fn default() -> Self {
        Self {
            state: SandboxState::Stopped,
            pid: None,
            cdp_port: None,
            url: None,
            updated_at: now_rfc3339(),
        }
    }
}

fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339()
}

/// Resolve the persistent profile directory and `state.json` path.
pub fn default_profile_and_state_paths() -> (PathBuf, PathBuf) {
    if let Ok(raw) = std::env::var("HANZO_BROWSER_PROFILE") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            let expanded = PathBuf::from(shellexpand::tilde(trimmed).into_owned());
            let state_path = if expanded.file_name() == Some(OsStr::new("profile")) {
                expanded
                    .parent()
                    .unwrap_or(&expanded)
                    .join("state.json")
            } else {
                expanded.join("state.json")
            };
            return (expanded, state_path);
        }
    }
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    let sandbox = home.join(".hanzo").join("browser-sandbox");
    (sandbox.join("profile"), sandbox.join("state.json"))
}

fn read_state(path: &Path) -> Option<BrowserSandboxState> {
    let raw = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
}

fn write_state(path: &Path, st: &BrowserSandboxState) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("failed to create state dir {}", parent.display()))?;
    }
    let tmp = path.with_extension(format!("json.tmp.{}", std::process::id()));
    let body = serde_json::to_string_pretty(st)?;
    std::fs::write(&tmp, body)
        .with_context(|| format!("failed to write temp state {}", tmp.display()))?;
    std::fs::rename(&tmp, path)
        .with_context(|| format!("failed to commit state {}", path.display()))?;
    Ok(())
}

fn is_executable_file(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path)
            .map(|m| (m.permissions().mode() & 0o111) != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn is_headless_shell_binary(bin: &Path) -> bool {
    bin.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|s| s.contains("headless-shell") || s.contains("headless_shell"))
}

/// Discover a local Chromium-family binary (system installs, `CHROME_BIN`, or
/// cached Chromium binaries as raw executables without invoking Node/JS).
pub fn find_chromium_binary() -> Result<PathBuf> {
    let env_bins = [
        std::env::var("CHROME_BIN").ok(),
        std::env::var("HANZO_BROWSER_BIN").ok(),
    ];
    let home = dirs::home_dir();
    let system_candidates = system_chromium_candidates(home.as_deref());
    let cache_roots = cached_chromium_roots(home.as_deref());
    let path_names = [
        "google-chrome-stable",
        "google-chrome",
        "chromium",
        "chromium-browser",
        "brave-browser",
        "microsoft-edge",
        "microsoft-edge-stable",
    ];
    resolve_chromium_binary_with(&env_bins, &system_candidates, &path_names, &cache_roots)
}

fn system_chromium_candidates(home: Option<&Path>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    #[cfg(target_os = "macos")]
    {
        let apps = [
            "Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            "Applications/Google Chrome Canary.app/Contents/MacOS/Google Chrome Canary",
            "Applications/Chromium.app/Contents/MacOS/Chromium",
            "Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
            "Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
        ];
        for rel in apps {
            out.push(PathBuf::from("/").join(rel));
            if let Some(h) = home {
                out.push(h.join(rel));
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        let _ = home;
        for p in [
            "/usr/local/bin/google-chrome-stable",
            "/usr/local/bin/google-chrome",
            "/usr/local/bin/chromium",
            "/usr/local/bin/brave-browser",
            "/usr/local/bin/microsoft-edge",
            "/usr/bin/google-chrome-stable",
            "/usr/bin/google-chrome",
            "/usr/bin/chromium",
            "/usr/bin/chromium-browser",
            "/usr/bin/brave-browser",
            "/usr/bin/microsoft-edge",
            "/snap/bin/chromium",
            "/snap/bin/brave",
        ] {
            out.push(PathBuf::from(p));
        }
    }
    #[cfg(target_os = "windows")]
    {
        let _ = home;
        for env_key in ["PROGRAMFILES", "PROGRAMFILES(X86)", "LOCALAPPDATA"] {
            if let Ok(base) = std::env::var(env_key) {
                let b = PathBuf::from(base);
                out.push(b.join("Google/Chrome/Application/chrome.exe"));
                out.push(b.join("BraveSoftware/Brave-Browser/Application/brave.exe"));
                out.push(b.join("Microsoft/Edge/Application/msedge.exe"));
                out.push(b.join("Chromium/Application/chrome.exe"));
            }
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        let _ = home;
    }
    out
}

fn cached_chromium_roots(home: Option<&Path>) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Ok(xdg) = std::env::var("XDG_CACHE_HOME") {
        let t = xdg.trim();
        if !t.is_empty() {
            roots.push(PathBuf::from(t).join("hanzo-browser"));
        }
    }
    if let Some(h) = home {
        #[cfg(target_os = "macos")]
        roots.push(h.join("Library/Caches/hanzo-browser"));
        roots.push(h.join(".cache/hanzo-browser"));
        roots.push(h.join(".hanzo/browsers"));
        #[cfg(target_os = "windows")]
        roots.push(h.join("AppData/Local/hanzo-browser"));
    }
    roots
}

pub(crate) fn resolve_chromium_binary_with(
    env_bins: &[Option<String>],
    system_candidates: &[PathBuf],
    path_names: &[&str],
    cache_roots: &[PathBuf],
) -> Result<PathBuf> {
    for raw in env_bins.iter().flatten() {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let p = PathBuf::from(shellexpand::tilde(trimmed).into_owned());
        if is_executable_file(&p) {
            return Ok(p);
        }
    }

    for cand in system_candidates {
        if is_executable_file(cand) {
            return Ok(cand.clone());
        }
    }

    for name in path_names {
        if let Ok(found) = which::which(name) {
            if is_executable_file(&found) {
                return Ok(found);
            }
        }
    }

    for root in cache_roots {
        if let Some(bin) = find_cached_chromium_in(root) {
            return Ok(bin);
        }
    }

    Err(anyhow!(
        "No Chromium, Google Chrome, Brave, or Microsoft Edge binary found. \
         Install a Chromium-family browser or set CHROME_BIN."
    ))
}

fn parse_rev_suffix(name: &str) -> u64 {
    name.rsplit('-')
        .next()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0)
}

fn find_cached_chromium_in(root: &Path) -> Option<PathBuf> {
    let entries = std::fs::read_dir(root).ok()?;
    let mut full_dirs: Vec<(u64, PathBuf)> = Vec::new();
    let mut shell_dirs: Vec<(u64, PathBuf)> = Vec::new();

    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with("chromium-") {
            full_dirs.push((parse_rev_suffix(name), path));
        } else if name.starts_with("chromium_headless_shell-") {
            shell_dirs.push((parse_rev_suffix(name), path));
        }
    }

    // Prefer newest full Chromium first, then newest headless shell.
    full_dirs.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    shell_dirs.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));

    let known_rel_bins = [
        "chrome-mac-arm64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing",
        "chrome-mac/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing",
        "chrome-mac-arm64/Chromium.app/Contents/MacOS/Chromium",
        "chrome-mac/Chromium.app/Contents/MacOS/Chromium",
        "chrome-linux64/chrome",
        "chrome-linux/chrome",
        "chrome-headless-shell-mac-arm64/chrome-headless-shell",
        "chrome-headless-shell-mac-x64/chrome-headless-shell",
        "chrome-headless-shell-linux64/chrome-headless-shell",
        "chrome-headless-shell-linux/chrome-headless-shell",
        "chrome-linux/headless_shell",
        "chrome-win64/chrome.exe",
        "chrome-win/chrome.exe",
    ];
    let exec_names = [
        "Google Chrome for Testing",
        "Chromium",
        "chrome",
        "chrome-headless-shell",
        "headless_shell",
        "chrome.exe",
    ];

    for (_, dir) in full_dirs.into_iter().chain(shell_dirs) {
        for rel in known_rel_bins {
            let p = dir.join(rel);
            if is_executable_file(&p) {
                return Some(p);
            }
        }
        for entry in WalkDir::new(&dir).max_depth(4).into_iter().flatten() {
            let p = entry.path();
            if let Some(fname) = p.file_name().and_then(|s| s.to_str()) {
                if exec_names.contains(&fname) && is_executable_file(p) {
                    return Some(p.to_path_buf());
                }
            }
        }
    }
    None
}

// ---- OS process lifecycle helpers -------------------------------------------

#[cfg(unix)]
fn process_state_char(pid: u32) -> Option<char> {
    #[cfg(target_os = "linux")]
    if let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        if let Some(idx) = stat.rfind(')') {
            return stat[idx + 1..].trim_start().chars().next();
        }
    }
    let out = Command::new("ps")
        .args(["-o", "state=", "-p", &pid.to_string()])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .chars()
        .next()
}

#[cfg(unix)]
pub(crate) fn is_pid_alive(pid: u32) -> bool {
    use nix::errno::Errno;
    use nix::sys::signal::kill;
    use nix::unistd::Pid;

    if pid <= 1 {
        return false;
    }
    let res = kill(Pid::from_raw(pid as i32), None);
    match res {
        Ok(()) | Err(Errno::EPERM) => process_state_char(pid) != Some('Z'),
        Err(Errno::ESRCH) | Err(_) => false,
    }
}

#[cfg(not(unix))]
pub(crate) fn is_pid_alive(_pid: u32) -> bool {
    false
}

#[cfg(unix)]
fn is_pid_stopped(pid: u32) -> bool {
    process_state_char(pid) == Some('T')
}

#[cfg(not(unix))]
fn is_pid_stopped(_pid: u32) -> bool {
    false
}

#[cfg(unix)]
fn signal_process_tree(pid: u32, sig: nix::sys::signal::Signal) -> Result<()> {
    use nix::sys::signal::{kill, killpg};
    use nix::unistd::{getpgid, Pid};

    let raw = Pid::from_raw(pid as i32);
    match getpgid(Some(raw)) {
        Ok(pgid) if pgid == raw => killpg(pgid, sig)
            .with_context(|| format!("failed to send {sig:?} to process group {pid}")),
        _ => kill(raw, sig).with_context(|| format!("failed to send {sig:?} to pid {pid}")),
    }
}

fn allocate_loopback_port() -> Result<u16> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")
        .context("failed to bind ephemeral loopback port")?;
    Ok(listener.local_addr()?.port())
}

// ---- Minimal RFC6455 CDP WebSocket client -----------------------------------

pub(crate) struct CdpClient {
    ws: WebSocketStream<TcpStream>,
    next_id: u64,
}

impl CdpClient {
    pub async fn connect_ws(ws_url: &str) -> Result<Self> {
        let parsed =
            reqwest::Url::parse(ws_url).with_context(|| format!("invalid CDP WS URL {ws_url:?}"))?;
        let host = parsed
            .host_str()
            .ok_or_else(|| anyhow!("missing host in CDP WS URL {ws_url:?}"))?
            .to_string();
        let port = parsed.port_or_known_default().unwrap_or(80);

        let tcp = tokio::time::timeout(
            Duration::from_secs(5),
            TcpStream::connect((host.as_str(), port)),
        )
        .await
        .context("CDP TCP connect timed out")?
        .with_context(|| format!("CDP TCP connect to {host}:{port} failed"))?;

        let (ws, _) = tokio::time::timeout(
            Duration::from_secs(5),
            tokio_tungstenite::client_async(ws_url, tcp),
        )
        .await
        .context("CDP WebSocket handshake timed out")?
        .context("CDP WebSocket handshake failed")?;

        Ok(Self { ws, next_id: 0 })
    }

    pub async fn send(
        &mut self,
        method: &str,
        params: Value,
        session_id: Option<&str>,
        timeout: Duration,
    ) -> Result<Value> {
        self.next_id += 1;
        let id = self.next_id;
        let mut req = json!({
            "id": id,
            "method": method,
            "params": params,
        });
        if let Some(sid) = session_id {
            req["sessionId"] = json!(sid);
        }

        self.ws
            .send(Message::Text(req.to_string().into()))
            .await
            .with_context(|| format!("failed sending CDP method {method}"))?;

        tokio::time::timeout(timeout, async {
            while let Some(frame) = self.ws.next().await {
                let msg = frame.context("CDP WebSocket read error")?;
                let text = match msg {
                    Message::Text(t) => t.to_string(),
                    Message::Binary(b) => String::from_utf8_lossy(&b).into_owned(),
                    Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => continue,
                    Message::Close(_) => return Err(anyhow!("CDP WebSocket closed")),
                };
                let Ok(v) = serde_json::from_str::<Value>(&text) else {
                    continue;
                };
                if v.get("id").and_then(Value::as_u64) != Some(id) {
                    continue;
                }
                if let Some(err) = v.get("error").filter(|e| !e.is_null()) {
                    let msg = err
                        .get("message")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                        .unwrap_or_else(|| err.to_string());
                    return Err(anyhow!("CDP {method}: {msg}"));
                }
                return Ok(v.get("result").cloned().unwrap_or_else(|| json!({})));
            }
            Err(anyhow!("CDP WebSocket EOF waiting for {method}"))
        })
        .await
        .with_context(|| format!("CDP timeout after {}s waiting for {method}", timeout.as_secs()))?
    }

    pub async fn close(mut self) {
        let _ = self.ws.close(None).await;
    }
}

// ---- Key mapping for Input.dispatchKeyEvent ---------------------------------

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct KeySpec {
    pub key: String,
    pub code: String,
    pub vk: u32,
    pub text: Option<String>,
    pub modifiers: u32,
}

pub(crate) fn parse_key_spec(spec: &str) -> KeySpec {
    let mut modifiers = 0u32;
    let parts: Vec<&str> = if spec == "+" {
        vec!["+"]
    } else if let Some(prefix) = spec.strip_suffix("++") {
        let mut p: Vec<&str> = prefix.split('+').filter(|s| !s.is_empty()).collect();
        p.push("+");
        p
    } else {
        spec.split('+').collect()
    };

    let base = *parts.last().unwrap_or(&"Enter");
    for &m in &parts[..parts.len().saturating_sub(1)] {
        match m.trim().to_ascii_lowercase().as_str() {
            "alt" | "option" => modifiers |= 1,
            "control" | "ctrl" => modifiers |= 2,
            "meta" | "command" | "cmd" | "super" => modifiers |= 4,
            "shift" => modifiers |= 8,
            _ => {}
        }
    }

    let has_cmd_mod = (modifiers & (1 | 2 | 4)) != 0;
    let trimmed = base.trim();
    let lower = trimmed.to_ascii_lowercase();
    let (key, code, vk, text) = match lower.as_str() {
        "enter" | "return" => ("Enter".into(), "Enter".into(), 13, (!has_cmd_mod).then(|| "\r".into())),
        "tab" => ("Tab".into(), "Tab".into(), 9, None),
        "escape" | "esc" => ("Escape".into(), "Escape".into(), 27, None),
        "backspace" => ("Backspace".into(), "Backspace".into(), 8, None),
        "delete" | "del" => ("Delete".into(), "Delete".into(), 46, None),
        "space" | "" if base == " " || lower == "space" => {
            (" ".into(), "Space".into(), 32, (!has_cmd_mod).then(|| " ".into()))
        }
        "arrowup" | "up" => ("ArrowUp".into(), "ArrowUp".into(), 38, None),
        "arrowdown" | "down" => ("ArrowDown".into(), "ArrowDown".into(), 40, None),
        "arrowleft" | "left" => ("ArrowLeft".into(), "ArrowLeft".into(), 37, None),
        "arrowright" | "right" => ("ArrowRight".into(), "ArrowRight".into(), 39, None),
        "home" => ("Home".into(), "Home".into(), 36, None),
        "end" => ("End".into(), "End".into(), 35, None),
        "pageup" => ("PageUp".into(), "PageUp".into(), 33, None),
        "pagedown" => ("PageDown".into(), "PageDown".into(), 34, None),
        "insert" => ("Insert".into(), "Insert".into(), 45, None),
        _ if lower.starts_with('f') && lower[1..].parse::<u32>().is_ok_and(|n| (1..=12).contains(&n)) => {
            let n = lower[1..].parse::<u32>().unwrap();
            let k = format!("F{n}");
            (k.clone(), k, 111 + n, None)
        }
        _ => {
            let mut chars = trimmed.chars();
            match (chars.next(), chars.next()) {
                (Some(ch), None) => {
                    let ks = ch.to_string();
                    let code = if ch.is_ascii_alphabetic() {
                        format!("Key{}", ch.to_ascii_uppercase())
                    } else if ch.is_ascii_digit() {
                        format!("Digit{ch}")
                    } else {
                        ks.clone()
                    };
                    let vk = if ch.is_ascii() {
                        ch.to_ascii_uppercase() as u32
                    } else {
                        0
                    };
                    (ks.clone(), code, vk, (!has_cmd_mod).then_some(ks))
                }
                _ => (trimmed.to_string(), trimmed.to_string(), 0, None),
            }
        }
    };

    KeySpec {
        key,
        code,
        vk,
        text,
        modifiers,
    }
}

// ---- Embedded JS helpers for snapshot / read / DOM resolution ---------------

const DOM_HELPERS_JS: &str = r#"
const __hanzoResolve = (sel) => {
  const s = String(sel || '').trim();
  if (!s) return { err: 'selector required' };
  const m = s.match(/^@?(e\d+)$/);
  if (m) {
    const refs = globalThis.__hanzoRefs;
    const el = refs && refs[m[1]];
    if (!el || !el.isConnected) {
      return { err: '@' + m[1] + ' is stale: snapshot again' };
    }
    return { el };
  }
  const parts = s.split('>>>').map((p) => p.trim()).filter(Boolean);
  let root = document;
  let el = null;
  for (let i = 0; i < parts.length; i++) {
    if (!root || typeof root.querySelector !== 'function') {
      return { err: 'Element not found: ' + s };
    }
    el = root.querySelector(parts[i]);
    if (!el) return { err: 'Element not found: ' + s };
    if (i < parts.length - 1) {
      root = el.shadowRoot || el;
    }
  }
  return el ? { el } : { err: 'Element not found: ' + s };
};
"#;

const SNAPSHOT_BODY_JS: &str = r#"
  if (!globalThis.__hanzoRefs) globalThis.__hanzoRefs = Object.create(null);
  if (!globalThis.__hanzoElToRef) globalThis.__hanzoElToRef = new WeakMap();
  if (typeof globalThis.__hanzoRefSeq !== 'number') globalThis.__hanzoRefSeq = 0;

  let root = document.body || document.documentElement;
  if (opts.selector) {
    const r = __hanzoResolve(opts.selector);
    if (r.err) return { ok: false, error: r.err };
    root = r.el;
  }

  const INTERACTIVE_ROLES = new Set([
    'button', 'link', 'checkbox', 'radio', 'textbox', 'combobox',
    'menuitem', 'tab', 'switch', 'slider', 'option', 'searchbox', 'spinbutton'
  ]);
  const SKIP_TAGS = new Set(['SCRIPT', 'STYLE', 'NOSCRIPT', 'TEMPLATE']);

  const isVisible = (el) => {
    if (!el || el.nodeType !== 1) return false;
    const st = getComputedStyle(el);
    if (st.display === 'none' || st.visibility === 'hidden' || st.opacity === '0') return false;
    return true;
  };

  const getRole = (el) => {
    const explicit = (el.getAttribute('role') || '').trim().toLowerCase();
    if (explicit) return explicit;
    const tag = el.tagName.toLowerCase();
    if (tag === 'a' && el.hasAttribute('href')) return 'link';
    if (tag === 'button' || tag === 'summary') return 'button';
    if (tag === 'select') return 'combobox';
    if (tag === 'textarea') return 'textbox';
    if (tag === 'input') {
      const tp = (el.getAttribute('type') || 'text').toLowerCase();
      if (tp === 'hidden') return 'none';
      if (tp === 'checkbox') return 'checkbox';
      if (tp === 'radio') return 'radio';
      if (tp === 'submit' || tp === 'button' || tp === 'reset') return 'button';
      if (tp === 'range') return 'slider';
      return 'textbox';
    }
    if (/^h[1-6]$/.test(tag)) return 'heading';
    if (tag === 'img') return 'img';
    if (tag === 'nav') return 'navigation';
    if (tag === 'main') return 'main';
    if (tag === 'form') return 'form';
    if (tag === 'ul' || tag === 'ol') return 'list';
    if (tag === 'li') return 'listitem';
    return 'generic';
  };

  const isInteractive = (el, role) => {
    if (role === 'none') return false;
    if (INTERACTIVE_ROLES.has(role)) return true;
    const ce = el.getAttribute('contenteditable');
    if (ce === '' || ce === 'true') return true;
    const ti = el.getAttribute('tabindex');
    if (ti !== null && ti !== '-1') return true;
    if (el.hasAttribute('onclick')) return true;
    return false;
  };

  const cleanText = (s) => String(s || '').replace(/\s+/g, ' ').trim();
  const getLabel = (el, role) => {
    const aria = cleanText(el.getAttribute('aria-label'));
    if (aria) return aria.slice(0, 120);
    const labelledBy = cleanText(el.getAttribute('aria-labelledby'));
    if (labelledBy) {
      const parts = labelledBy.split(/\s+/).map((id) => cleanText(document.getElementById(id)?.innerText)).filter(Boolean);
      if (parts.length) return parts.join(' ').slice(0, 120);
    }
    if (el.id) {
      const lbl = document.querySelector('label[for="' + CSS.escape(el.id) + '"]');
      if (lbl) {
        const t = cleanText(lbl.innerText);
        if (t) return t.slice(0, 120);
      }
    }
    const wrapLabel = el.closest('label');
    if (wrapLabel && el.tagName !== 'LABEL') {
      const t = cleanText(wrapLabel.innerText);
      if (t) return t.slice(0, 120);
    }
    const attr = cleanText(el.getAttribute('alt') || el.getAttribute('title') || el.getAttribute('placeholder'));
    if (attr) return attr.slice(0, 120);
    if (role !== 'generic' && role !== 'list' && role !== 'form' && role !== 'main' && role !== 'navigation') {
      return cleanText(el.innerText || el.textContent).slice(0, 120);
    }
    let direct = '';
    for (const n of el.childNodes) {
      if (n.nodeType === 3) direct += ' ' + n.textContent;
    }
    return cleanText(direct).slice(0, 120);
  };

  const assignRef = (el) => {
    let id = globalThis.__hanzoElToRef.get(el);
    if (!id) {
      globalThis.__hanzoRefSeq += 1;
      id = 'e' + globalThis.__hanzoRefSeq;
      globalThis.__hanzoElToRef.set(el, id);
    }
    globalThis.__hanzoRefs[id] = el;
    return id;
  };

  const lines = [];
  let refCount = 0;
  const maxDepth = typeof opts.depth === 'number' ? opts.depth : 64;

  const walk = (el, d) => {
    if (!el || el.nodeType !== 1 || SKIP_TAGS.has(el.tagName)) return;
    if (!isVisible(el)) return;
    if (d > maxDepth) return;

    const role = getRole(el);
    const interactive = isInteractive(el, role);
    const label = getLabel(el, role);
    const shouldEmit = opts.interactive
      ? interactive
      : (interactive || (role !== 'generic' && (label || !opts.compact)) || (role === 'generic' && label && !opts.compact));

    if (shouldEmit && role !== 'none') {
      let line = (opts.interactive ? '' : '  '.repeat(d)) + '- ' + role;
      if (label) line += ' ' + JSON.stringify(label);
      if (interactive) {
        const ref = assignRef(el);
        refCount += 1;
        line += ' [ref=' + ref + ']';
      }
      if (el.tagName === 'INPUT' && (role === 'checkbox' || role === 'radio') && el.checked) {
        line += ' [checked]';
      } else if ((el.tagName === 'INPUT' || el.tagName === 'TEXTAREA' || el.tagName === 'SELECT') && el.value) {
        const tp = (el.getAttribute('type') || '').toLowerCase();
        if (tp !== 'password') line += ' value=' + JSON.stringify(String(el.value).slice(0, 80));
      }
      if (opts.urls && el.tagName === 'A' && el.getAttribute('href')) {
        line += ' href=' + JSON.stringify(el.getAttribute('href'));
      }
      lines.push(line);
    }

    const nextDepth = shouldEmit ? d + 1 : d;
    if (el.shadowRoot) {
      for (const ch of el.shadowRoot.children) walk(ch, nextDepth);
    }
    for (const ch of el.children) walk(ch, nextDepth);
  };

  if (root) walk(root, 0);
  return {
    ok: true,
    title: document.title || '',
    url: location.href || '',
    refs: refCount,
    tree: lines.join('\n')
  };
"#;

// ---- Persistent Chromium CDP Manager ----------------------------------------

#[derive(Default)]
struct Runtime {
    child: Option<Child>,
    state: BrowserSandboxState,
    active_target_id: Option<String>,
    client: Option<CdpClient>,
}

/// Persistent local Chromium / Nanobrowser fallback manager.
#[derive(Clone)]
pub struct HeadlessCdpFallback {
    inner: Arc<Mutex<Runtime>>,
    profile_dir: PathBuf,
    state_file: PathBuf,
    http: reqwest::Client,
}

impl HeadlessCdpFallback {
    /// Process-wide singleton sharing one persistent sandbox lifecycle.
    pub fn shared() -> &'static Self {
        static INSTANCE: OnceLock<HeadlessCdpFallback> = OnceLock::new();
        INSTANCE.get_or_init(Self::new)
    }

    /// Create a manager configured from `HANZO_BROWSER_PROFILE` or `~/.hanzo/browser-sandbox/profile`.
    pub fn new() -> Self {
        let (profile_dir, state_file) = default_profile_and_state_paths();
        Self::with_paths(profile_dir, state_file)
    }

    /// Create an isolated manager using explicit profile and state file paths (ideal for tests).
    pub fn with_paths(profile_dir: PathBuf, state_file: PathBuf) -> Self {
        let loaded = read_state(&state_file).unwrap_or_default();
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            inner: Arc::new(Mutex::new(Runtime {
                child: None,
                state: loaded,
                active_target_id: None,
                client: None,
            })),
            profile_dir,
            state_file,
            http,
        }
    }

    pub fn profile_dir(&self) -> &Path {
        &self.profile_dir
    }

    pub fn state_file(&self) -> &Path {
        &self.state_file
    }

    fn mark_stopped_locked(&self, rt: &mut Runtime) {
        rt.child = None;
        rt.client = None;
        rt.active_target_id = None;
        rt.state.state = SandboxState::Stopped;
        rt.state.pid = None;
        rt.state.cdp_port = None;
        rt.state.updated_at = now_rfc3339();
        let _ = write_state(&self.state_file, &rt.state);
    }

    /// Reconcile in-memory and on-disk state against actual OS process liveness.
    fn reconcile_locked(&self, rt: &mut Runtime) {
        if let Some(disk) = read_state(&self.state_file) {
            if rt.child.is_none() && rt.state.pid.is_none() {
                rt.state = disk;
            }
        }
        if let Some(child) = rt.child.as_mut() {
            if let Ok(Some(_)) = child.try_wait() {
                self.mark_stopped_locked(rt);
                return;
            }
        }
        if let Some(pid) = rt.state.pid {
            if !is_pid_alive(pid) {
                self.mark_stopped_locked(rt);
            } else if is_pid_stopped(pid) && rt.state.state == SandboxState::Running {
                rt.state.state = SandboxState::Suspended;
                rt.state.updated_at = now_rfc3339();
                let _ = write_state(&self.state_file, &rt.state);
            }
        } else if rt.state.state != SandboxState::Stopped {
            self.mark_stopped_locked(rt);
        }
    }

    fn status_json(&self, st: &BrowserSandboxState) -> Value {
        json!({
            "success": true,
            "connected": st.state == SandboxState::Running,
            "running": st.state == SandboxState::Running,
            "suspended": st.state == SandboxState::Suspended,
            "backend": FALLBACK_BACKEND,
            "source": "headless-cdp",
            "transport": "cdp",
            "state": st.state.as_str(),
            "pid": st.pid,
            "cdp_port": st.cdp_port,
            "url": st.url,
            "updated_at": st.updated_at,
            "profile_dir": self.profile_dir.display().to_string(),
        })
    }

    /// Inspect current sandbox status without spawning Chromium.
    pub async fn status(&self) -> Result<Value> {
        let mut rt = self.inner.lock().await;
        self.reconcile_locked(&mut rt);
        Ok(self.status_json(&rt.state))
    }

    /// Start (or resume if suspended) the persistent Chromium sandbox.
    pub async fn start(&self, url: Option<&str>) -> Result<Value> {
        let mut rt = self.inner.lock().await;
        self.reconcile_locked(&mut rt);

        if rt.state.state == SandboxState::Suspended {
            if let Some(pid) = rt.state.pid {
                self.resume_locked(&mut rt, pid).await?;
                if let Some(u) = url {
                    let target = self.navigate_locked(&mut rt, u, DEFAULT_CDP_TIMEOUT).await?;
                    let mut out = self.status_json(&rt.state);
                    out["resumed"] = json!(true);
                    out["navigated"] = target;
                    return Ok(out);
                }
                let mut out = self.status_json(&rt.state);
                out["resumed"] = json!(true);
                return Ok(out);
            }
        }

        if rt.state.state == SandboxState::Running {
            if let Some(port) = rt.state.cdp_port {
                if self.discover_ws_url(port).await.is_ok() {
                    if let Some(u) = url {
                        let nav = self.navigate_locked(&mut rt, u, DEFAULT_CDP_TIMEOUT).await?;
                        let mut out = self.status_json(&rt.state);
                        out["already_running"] = json!(true);
                        out["navigated"] = nav;
                        return Ok(out);
                    }
                    let mut out = self.status_json(&rt.state);
                    out["already_running"] = json!(true);
                    return Ok(out);
                }
            }
            // Stale unresponsive process — clean it up before relaunch.
            self.stop_locked(&mut rt).await?;
        }

        let launch_url = url
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| rt.state.url.clone())
            .unwrap_or_else(|| "about:blank".to_string());

        self.spawn_chromium_locked(&mut rt, &launch_url, true).await?;
        let mut out = self.status_json(&rt.state);
        out["started"] = json!(true);
        Ok(out)
    }

    /// Pause the live Chromium process tree via `SIGSTOP` (~0 CPU, keeps tabs/logins).
    pub async fn suspend(&self) -> Result<Value> {
        let mut rt = self.inner.lock().await;
        self.reconcile_locked(&mut rt);

        let Some(pid) = rt.state.pid else {
            return Ok(json!({
                "success": false,
                "error": "headless browser is not running (state: stopped)",
                "backend": FALLBACK_BACKEND,
                "state": "stopped",
            }));
        };
        if rt.state.state == SandboxState::Suspended {
            let mut out = self.status_json(&rt.state);
            out["already_suspended"] = json!(true);
            return Ok(out);
        }

        if let Some(client) = rt.client.take() {
            client.close().await;
        }

        #[cfg(unix)]
        {
            signal_process_tree(pid, nix::sys::signal::Signal::SIGSTOP)?;
        }
        #[cfg(not(unix))]
        {
            let _ = pid;
            return Err(anyhow!("suspend via SIGSTOP is only supported on Unix"));
        }

        rt.state.state = SandboxState::Suspended;
        rt.state.updated_at = now_rfc3339();
        write_state(&self.state_file, &rt.state)?;
        Ok(self.status_json(&rt.state))
    }

    /// Wake a `SIGSTOP`ped Chromium process via `SIGCONT`, or restart if dead.
    pub async fn resume(&self) -> Result<Value> {
        let mut rt = self.inner.lock().await;
        self.reconcile_locked(&mut rt);

        if rt.state.state == SandboxState::Running {
            let mut out = self.status_json(&rt.state);
            out["already_running"] = json!(true);
            return Ok(out);
        }

        if rt.state.state == SandboxState::Suspended {
            if let Some(pid) = rt.state.pid {
                self.resume_locked(&mut rt, pid).await?;
                let mut out = self.status_json(&rt.state);
                out["resumed"] = json!(true);
                return Ok(out);
            }
        }

        let launch_url = rt
            .state
            .url
            .clone()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "about:blank".to_string());
        self.spawn_chromium_locked(&mut rt, &launch_url, true).await?;
        let mut out = self.status_json(&rt.state);
        out["restarted"] = json!(true);
        Ok(out)
    }

    /// Stop the Chromium sandbox cleanly (SIGTERM -> SIGKILL) and update `state.json`.
    pub async fn stop(&self) -> Result<Value> {
        let mut rt = self.inner.lock().await;
        self.reconcile_locked(&mut rt);
        let was_stopped = rt.state.state == SandboxState::Stopped && rt.state.pid.is_none();
        self.stop_locked(&mut rt).await?;
        let mut out = self.status_json(&rt.state);
        if was_stopped {
            out["already_stopped"] = json!(true);
        }
        Ok(out)
    }

    async fn resume_locked(&self, rt: &mut Runtime, pid: u32) -> Result<()> {
        #[cfg(unix)]
        {
            signal_process_tree(pid, nix::sys::signal::Signal::SIGCONT)?;
        }
        #[cfg(not(unix))]
        {
            let _ = pid;
        }
        if let Some(port) = rt.state.cdp_port {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
            while tokio::time::Instant::now() < deadline {
                if self.discover_ws_url(port).await.is_ok() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        }
        rt.state.state = SandboxState::Running;
        rt.state.updated_at = now_rfc3339();
        write_state(&self.state_file, &rt.state)?;
        Ok(())
    }

    async fn stop_locked(&self, rt: &mut Runtime) -> Result<()> {
        if let Some(client) = rt.client.take() {
            client.close().await;
        }
        if let Some(pid) = rt.state.pid {
            #[cfg(unix)]
            {
                // Wake first so SIGTERM is deliverable if process was SIGSTOPped.
                let _ = signal_process_tree(pid, nix::sys::signal::Signal::SIGCONT);
                let _ = signal_process_tree(pid, nix::sys::signal::Signal::SIGTERM);
                let deadline = tokio::time::Instant::now() + Duration::from_millis(1500);
                while tokio::time::Instant::now() < deadline {
                    if let Some(child) = rt.child.as_mut() {
                        if let Ok(Some(_)) = child.try_wait() {
                            rt.child = None;
                            break;
                        }
                    } else if !is_pid_alive(pid) {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(40)).await;
                }
                if is_pid_alive(pid) {
                    let _ = signal_process_tree(pid, nix::sys::signal::Signal::SIGKILL);
                }
            }
            if let Some(mut child) = rt.child.take() {
                #[cfg(not(unix))]
                {
                    let _ = child.kill();
                }
                let _ = child.wait();
            }
        }
        rt.active_target_id = None;
        rt.state.state = SandboxState::Stopped;
        rt.state.pid = None;
        rt.state.cdp_port = None;
        rt.state.updated_at = now_rfc3339();
        write_state(&self.state_file, &rt.state)?;
        Ok(())
    }

    async fn spawn_chromium_locked(
        &self,
        rt: &mut Runtime,
        initial_url: &str,
        headless: bool,
    ) -> Result<()> {
        let bin = find_chromium_binary()?;
        let port = allocate_loopback_port()?;
        std::fs::create_dir_all(&self.profile_dir).with_context(|| {
            format!("failed to create profile dir {}", self.profile_dir.display())
        })?;
        if let Some(parent) = self.state_file.parent() {
            std::fs::create_dir_all(parent)?;
        }

        let log_path = self
            .state_file
            .parent()
            .unwrap_or(&self.profile_dir)
            .join("chromium.log");
        let stderr_cfg = std::fs::File::create(&log_path)
            .map(Stdio::from)
            .unwrap_or_else(|_| Stdio::null());

        let env_headless = std::env::var("HANZO_BROWSER_HEADLESS")
            .ok()
            .map(|v| !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "false" | "no"));
        let use_headless = env_headless.unwrap_or(headless);

        let mut cmd = Command::new(&bin);
        cmd.args([
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-dev-shm-usage",
            "--disable-background-networking",
            "--disable-sync",
            "--password-store=basic",
            "--remote-debugging-address=127.0.0.1",
            &format!("--remote-debugging-port={port}"),
            &format!("--user-data-dir={}", self.profile_dir.display()),
            "--window-size=1440,900",
        ]);
        if use_headless && !is_headless_shell_binary(&bin) {
            cmd.args(["--headless=new", "--disable-gpu"]);
        } else if use_headless {
            cmd.arg("--disable-gpu");
        }
        let no_sandbox = std::env::var("HANZO_BROWSER_NO_SANDBOX").as_deref() == Ok("1")
            || std::env::var("CI").is_ok();
        #[cfg(unix)]
        let no_sandbox = no_sandbox || unsafe { nix::libc::geteuid() == 0 };
        if no_sandbox {
            cmd.arg("--no-sandbox");
        }
        cmd.arg(initial_url);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(stderr_cfg);

        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }

        let mut child = cmd
            .spawn()
            .with_context(|| format!("failed to spawn Chromium at {}", bin.display()))?;
        let pid = child.id();

        let deadline = tokio::time::Instant::now() + LAUNCH_TIMEOUT;
        let mut ws_url = None;
        while tokio::time::Instant::now() < deadline {
            if let Ok(Some(status)) = child.try_wait() {
                let tail = std::fs::read_to_string(&log_path).unwrap_or_default();
                let snippet: String = tail.chars().rev().take(600).collect::<String>().chars().rev().collect();
                return Err(anyhow!(
                    "Chromium exited immediately ({status}): {}",
                    snippet.trim()
                ));
            }
            if let Ok(u) = self.discover_ws_url(port).await {
                ws_url = Some(u);
                break;
            }
            tokio::time::sleep(LAUNCH_POLL_INTERVAL).await;
        }

        let Some(ws_url) = ws_url else {
            let _ = child.kill();
            let _ = child.wait();
            let tail = std::fs::read_to_string(&log_path).unwrap_or_default();
            return Err(anyhow!(
                "Timed out waiting for Chromium CDP on port {port}: {}",
                tail.trim()
            ));
        };

        let client = CdpClient::connect_ws(&ws_url).await?;
        rt.child = Some(child);
        rt.client = Some(client);
        rt.active_target_id = None;
        rt.state = BrowserSandboxState {
            state: SandboxState::Running,
            pid: Some(pid),
            cdp_port: Some(port),
            url: Some(initial_url.to_string()),
            updated_at: now_rfc3339(),
        };
        write_state(&self.state_file, &rt.state)?;
        Ok(())
    }

    async fn discover_ws_url(&self, port: u16) -> Result<String> {
        let url = format!("http://127.0.0.1:{port}/json/version");
        let resp = self
            .http
            .get(&url)
            .send()
            .await
            .with_context(|| format!("CDP discovery GET {url} failed"))?;
        let body: Value = resp.json().await.context("invalid JSON from /json/version")?;
        body.get("webSocketDebuggerUrl")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .ok_or_else(|| anyhow!("missing webSocketDebuggerUrl in /json/version"))
    }

    async fn ensure_connected_locked(&self, rt: &mut Runtime) -> Result<()> {
        self.reconcile_locked(rt);

        if rt.state.state == SandboxState::Suspended {
            if let Some(pid) = rt.state.pid {
                self.resume_locked(rt, pid).await?;
            }
        }

        if rt.state.state != SandboxState::Running {
            let launch_url = rt
                .state
                .url
                .clone()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "about:blank".to_string());
            return self.spawn_chromium_locked(rt, &launch_url, true).await;
        }

        if rt.client.is_some() {
            return Ok(());
        }

        if let Some(port) = rt.state.cdp_port {
            if let Ok(ws_url) = self.discover_ws_url(port).await {
                if let Ok(client) = CdpClient::connect_ws(&ws_url).await {
                    rt.client = Some(client);
                    return Ok(());
                }
            }
        }

        self.stop_locked(rt).await?;
        let launch_url = rt
            .state
            .url
            .clone()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "about:blank".to_string());
        self.spawn_chromium_locked(rt, &launch_url, true).await
    }

    /// Execute one browser tool action via the persistent headless Chromium fallback.
    pub async fn execute_action(&self, action: &str, args: &BrowserToolArgs) -> Result<Value> {
        match action {
            "status" => return self.status().await,
            "start" => return self.start(args.url.as_deref()).await,
            "stop" => return self.stop().await,
            "suspend" => return self.suspend().await,
            "resume" => return self.resume().await,
            _ => {}
        }

        let mut rt = self.inner.lock().await;
        self.ensure_connected_locked(&mut rt).await?;
        let res = self.dispatch_locked(&mut rt, action, args).await;
        if res.is_err() {
            // Reconnect once if a cached WS died unexpectedly, then retry.
            if let Some(c) = rt.client.take() {
                c.close().await;
            }
            if self.ensure_connected_locked(&mut rt).await.is_ok() {
                return self.dispatch_locked(&mut rt, action, args).await;
            }
        }
        res
    }

    /// Execute a raw CDP method against the fallback Chromium browser (used by `cdp` tool).
    pub async fn execute_raw_cdp(
        &self,
        method: &str,
        params: &Map<String, Value>,
        tab_id: Option<&Value>,
        timeout: Duration,
    ) -> Result<Value> {
        let mut rt = self.inner.lock().await;
        self.ensure_connected_locked(&mut rt).await?;

        let browser_level = method.starts_with("Target.") || method.starts_with("Browser.");
        let mut session_id = None;
        if !browser_level {
            let (_, sid) = self.attach_page_locked(&mut rt, tab_id, timeout).await?;
            session_id = Some(sid);
        }
        let client = rt
            .client
            .as_mut()
            .ok_or_else(|| anyhow!("CDP client unavailable"))?;
        let result = client
            .send(method, Value::Object(params.clone()), session_id.as_deref(), timeout)
            .await?;

        if method.ends_with("captureScreenshot") {
            if let Some(b64) = result.get("data").and_then(Value::as_str) {
                if let Ok(raw) = base64::engine::general_purpose::STANDARD.decode(b64.trim()) {
                    let mut out = capture(&raw, None);
                    out["backend"] = json!(FALLBACK_BACKEND);
                    out["source"] = json!("headless-cdp");
                    out["transport"] = json!("cdp");
                    out["method"] = json!(method);
                    return Ok(out);
                }
            }
        }
        Ok(json!({
            "success": true,
            "backend": FALLBACK_BACKEND,
            "source": "headless-cdp",
            "transport": "cdp",
            "method": method,
            "result": result,
        }))
    }

    /// Test helper: run a single browser action directly against an explicit CDP WebSocket URL.
    #[cfg(test)]
    pub(crate) async fn execute_action_on_ws(
        &self,
        ws_url: &str,
        action: &str,
        args: &BrowserToolArgs,
    ) -> Result<Value> {
        let mut rt = self.inner.lock().await;
        if rt.client.is_none() {
            rt.client = Some(CdpClient::connect_ws(ws_url).await?);
        }
        rt.state.state = SandboxState::Running;
        self.dispatch_locked(&mut rt, action, args).await
    }

    async fn list_pages_locked(
        &self,
        rt: &mut Runtime,
        timeout: Duration,
    ) -> Result<Vec<Value>> {
        let client = rt
            .client
            .as_mut()
            .ok_or_else(|| anyhow!("CDP client not connected"))?;
        let res = client
            .send("Target.getTargets", json!({}), None, timeout)
            .await?;
        let infos = res
            .get("targetInfos")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        Ok(infos
            .into_iter()
            .filter(|t| {
                t.get("type").and_then(Value::as_str) == Some("page")
                    && !t
                        .get("url")
                        .and_then(Value::as_str)
                        .is_some_and(|u| u.starts_with("devtools://"))
            })
            .collect())
    }

    fn resolve_target_id(&self, pages: &[Value], wanted: Option<&Value>) -> Result<Option<String>> {
        if let Some(w) = wanted {
            let exact = match w {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            let stripped = exact.strip_prefix("tab-").unwrap_or(&exact);
            if let Some(hit) = pages.iter().find(|p| {
                let tid = p.get("targetId").and_then(Value::as_str);
                tid == Some(exact.as_str()) || tid == Some(stripped)
            }) {
                return Ok(hit.get("targetId").and_then(Value::as_str).map(str::to_string));
            }
            if let Ok(idx) = stripped.parse::<usize>() {
                if let Some(hit) = pages.get(idx) {
                    return Ok(hit.get("targetId").and_then(Value::as_str).map(str::to_string));
                }
            }
            return Err(anyhow!("no tab {exact}"));
        }
        Ok(None)
    }

    async fn attach_page_locked(
        &self,
        rt: &mut Runtime,
        tab_id: Option<&Value>,
        timeout: Duration,
    ) -> Result<(String, String)> {
        let pages = self.list_pages_locked(rt, timeout).await?;
        let target_id = if let Some(explicit) = self.resolve_target_id(&pages, tab_id)? {
            explicit
        } else if let Some(active) = rt.active_target_id.as_ref().filter(|id| {
            pages
                .iter()
                .any(|p| p.get("targetId").and_then(Value::as_str) == Some(id.as_str()))
        }) {
            active.clone()
        } else if let Some(first) = pages
            .first()
            .and_then(|p| p.get("targetId").and_then(Value::as_str))
        {
            first.to_string()
        } else {
            let client = rt
                .client
                .as_mut()
                .ok_or_else(|| anyhow!("CDP client not connected"))?;
            let created = client
                .send("Target.createTarget", json!({ "url": "about:blank" }), None, timeout)
                .await?;
            created
                .get("targetId")
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow!("Target.createTarget missing targetId"))?
                .to_string()
        };

        let client = rt
            .client
            .as_mut()
            .ok_or_else(|| anyhow!("CDP client not connected"))?;
        let attached = client
            .send(
                "Target.attachToTarget",
                json!({ "targetId": target_id, "flatten": true }),
                None,
                timeout,
            )
            .await?;
        let session_id = attached
            .get("sessionId")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("Target.attachToTarget missing sessionId"))?
            .to_string();

        let _ = client.send("Page.enable", json!({}), Some(&session_id), timeout).await;
        let _ = client.send("Runtime.enable", json!({}), Some(&session_id), timeout).await;
        rt.active_target_id = Some(target_id.clone());
        Ok((target_id, session_id))
    }

    async fn eval_in_session(
        &self,
        rt: &mut Runtime,
        session_id: &str,
        expression: &str,
        timeout: Duration,
    ) -> Result<Value> {
        let client = rt
            .client
            .as_mut()
            .ok_or_else(|| anyhow!("CDP client not connected"))?;
        let res = client
            .send(
                "Runtime.evaluate",
                json!({
                    "expression": expression,
                    "returnByValue": true,
                    "awaitPromise": true,
                }),
                Some(session_id),
                timeout,
            )
            .await?;
        if let Some(ex) = res.get("exceptionDetails").filter(|v| !v.is_null()) {
            let msg = ex
                .pointer("/exception/description")
                .or_else(|| ex.pointer("/exception/value"))
                .or_else(|| ex.get("text"))
                .and_then(Value::as_str)
                .unwrap_or("JavaScript evaluation error");
            return Err(anyhow!("{msg}"));
        }
        let remote = res.get("result").cloned().unwrap_or(Value::Null);
        if let Some(val) = remote.get("value") {
            return Ok(val.clone());
        }
        if let Some(desc) = remote.get("description") {
            return Ok(desc.clone());
        }
        Ok(Value::Null)
    }

    async fn navigate_locked(
        &self,
        rt: &mut Runtime,
        raw_url: &str,
        timeout: Duration,
    ) -> Result<Value> {
        let url = raw_url.trim();
        if url.is_empty() {
            return Err(anyhow!("url required for navigate"));
        }
        let (target_id, sid) = self.attach_page_locked(rt, None, timeout).await?;
        let nav = {
            let client = rt.client.as_mut().unwrap();
            client
                .send("Page.navigate", json!({ "url": url }), Some(&sid), timeout)
                .await?
        };
        if let Some(err_txt) = nav.get("errorText").and_then(Value::as_str) {
            return Err(anyhow!("navigation failed ({url}): {err_txt}"));
        }

        let load_deadline = tokio::time::Instant::now() + timeout.min(Duration::from_secs(12));
        while tokio::time::Instant::now() < load_deadline {
            let ready = self
                .eval_in_session(rt, &sid, "document.readyState", Duration::from_secs(2))
                .await
                .ok()
                .and_then(|v| v.as_str().map(str::to_string));
            if matches!(ready.as_deref(), Some("complete" | "interactive")) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        let cur_url = self
            .eval_in_session(rt, &sid, "location.href", timeout)
            .await
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_else(|| url.to_string());
        let title = self
            .eval_in_session(rt, &sid, "document.title", timeout)
            .await
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default();

        rt.state.url = Some(cur_url.clone());
        rt.state.updated_at = now_rfc3339();
        let _ = write_state(&self.state_file, &rt.state);

        Ok(json!({
            "success": true,
            "backend": FALLBACK_BACKEND,
            "source": "headless-cdp",
            "transport": "cdp",
            "tab_id": target_id,
            "url": cur_url,
            "title": title,
        }))
    }

    async fn dispatch_locked(
        &self,
        rt: &mut Runtime,
        action: &str,
        args: &BrowserToolArgs,
    ) -> Result<Value> {
        let timeout = args
            .timeout
            .map(|ms| Duration::from_millis(ms.max(1000) as u64))
            .unwrap_or(DEFAULT_CDP_TIMEOUT);

        match action {
            "tabs" => {
                let pages = self.list_pages_locked(rt, timeout).await?;
                let active = rt.active_target_id.clone();
                let tabs: Vec<Value> = pages
                    .iter()
                    .enumerate()
                    .map(|(i, p)| {
                        let id = p.get("targetId").and_then(Value::as_str).unwrap_or("");
                        json!({
                            "index": i,
                            "id": id,
                            "tab_id": id,
                            "title": p.get("title").and_then(Value::as_str).unwrap_or(""),
                            "url": p.get("url").and_then(Value::as_str).unwrap_or(""),
                            "active": active.as_deref() == Some(id),
                        })
                    })
                    .collect();
                return Ok(json!({
                    "success": true,
                    "backend": FALLBACK_BACKEND,
                    "source": "headless-cdp",
                    "transport": "cdp",
                    "count": tabs.len(),
                    "tabs": tabs,
                }));
            }
            "new_tab" => {
                let url = args
                    .url
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("about:blank");
                let created = {
                    let client = rt.client.as_mut().unwrap();
                    client
                        .send("Target.createTarget", json!({ "url": url }), None, timeout)
                        .await?
                };
                let target_id = created
                    .get("targetId")
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow!("Target.createTarget missing targetId"))?
                    .to_string();
                rt.active_target_id = Some(target_id.clone());
                let (_, sid) = self
                    .attach_page_locked(rt, Some(&Value::String(target_id.clone())), timeout)
                    .await?;
                if url != "about:blank" {
                    let _ = self
                        .eval_in_session(rt, &sid, "document.readyState", Duration::from_secs(2))
                        .await;
                    rt.state.url = Some(url.to_string());
                    rt.state.updated_at = now_rfc3339();
                    let _ = write_state(&self.state_file, &rt.state);
                }
                return Ok(json!({
                    "success": true,
                    "backend": FALLBACK_BACKEND,
                    "source": "headless-cdp",
                    "transport": "cdp",
                    "tab_id": target_id,
                    "url": url,
                }));
            }
            "select_tab" => {
                let pages = self.list_pages_locked(rt, timeout).await?;
                let target_id = self
                    .resolve_target_id(&pages, args.tab_id.as_ref())?
                    .ok_or_else(|| anyhow!("tab_id required for select_tab"))?;
                {
                    let client = rt.client.as_mut().unwrap();
                    client
                        .send("Target.activateTarget", json!({ "targetId": target_id }), None, timeout)
                        .await?;
                }
                let (_, sid) = self
                    .attach_page_locked(rt, Some(&Value::String(target_id.clone())), timeout)
                    .await?;
                let cur_url = self
                    .eval_in_session(rt, &sid, "location.href", timeout)
                    .await
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_string))
                    .unwrap_or_default();
                let title = self
                    .eval_in_session(rt, &sid, "document.title", timeout)
                    .await
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_string))
                    .unwrap_or_default();
                if !cur_url.is_empty() {
                    rt.state.url = Some(cur_url.clone());
                    rt.state.updated_at = now_rfc3339();
                    let _ = write_state(&self.state_file, &rt.state);
                }
                return Ok(json!({
                    "success": true,
                    "backend": FALLBACK_BACKEND,
                    "source": "headless-cdp",
                    "transport": "cdp",
                    "tab_id": target_id,
                    "url": cur_url,
                    "title": title,
                }));
            }
            "close_tab" => {
                let pages = self.list_pages_locked(rt, timeout).await?;
                let target_id = self
                    .resolve_target_id(&pages, args.tab_id.as_ref())?
                    .ok_or_else(|| anyhow!("tab_id required for close_tab"))?;
                {
                    let client = rt.client.as_mut().unwrap();
                    client
                        .send("Target.closeTarget", json!({ "targetId": target_id }), None, timeout)
                        .await?;
                }
                if rt.active_target_id.as_deref() == Some(target_id.as_str()) {
                    rt.active_target_id = pages
                        .iter()
                        .filter_map(|p| p.get("targetId").and_then(Value::as_str))
                        .find(|id| *id != target_id.as_str())
                        .map(str::to_string);
                }
                return Ok(json!({
                    "success": true,
                    "backend": FALLBACK_BACKEND,
                    "source": "headless-cdp",
                    "transport": "cdp",
                    "closed_tab_id": target_id,
                }));
            }
            "navigate" => {
                let url = args
                    .url
                    .as_deref()
                    .ok_or_else(|| anyhow!("url required for navigate"))?;
                return self.navigate_locked(rt, url, timeout).await;
            }
            _ => {}
        }

        let (target_id, sid) = self
            .attach_page_locked(rt, args.tab_id.as_ref(), timeout)
            .await?;

        match action {
            "url" => {
                let url = self.eval_in_session(rt, &sid, "location.href", timeout).await?;
                Ok(json!({
                    "success": true,
                    "backend": FALLBACK_BACKEND,
                    "source": "headless-cdp",
                    "transport": "cdp",
                    "tab_id": target_id,
                    "url": url,
                }))
            }
            "title" => {
                let title = self.eval_in_session(rt, &sid, "document.title", timeout).await?;
                Ok(json!({
                    "success": true,
                    "backend": FALLBACK_BACKEND,
                    "source": "headless-cdp",
                    "transport": "cdp",
                    "tab_id": target_id,
                    "title": title,
                }))
            }
            "go_back" => {
                self.eval_in_session(rt, &sid, "history.back()", timeout).await?;
                Ok(json!({
                    "success": true,
                    "backend": FALLBACK_BACKEND,
                    "source": "headless-cdp",
                    "action": "go_back",
                }))
            }
            "go_forward" => {
                self.eval_in_session(rt, &sid, "history.forward()", timeout).await?;
                Ok(json!({
                    "success": true,
                    "backend": FALLBACK_BACKEND,
                    "source": "headless-cdp",
                    "action": "go_forward",
                }))
            }
            "reload" => {
                let client = rt.client.as_mut().unwrap();
                client.send("Page.reload", json!({}), Some(&sid), timeout).await?;
                Ok(json!({
                    "success": true,
                    "backend": FALLBACK_BACKEND,
                    "source": "headless-cdp",
                    "action": "reload",
                }))
            }
            "snapshot" => {
                let opts = json!({
                    "interactive": args.interactive,
                    "compact": args.compact,
                    "depth": args.depth,
                    "selector": args.selector,
                    "urls": args.urls,
                });
                let expr = format!(
                    "(() => {{ {DOM_HELPERS_JS}\nconst opts = {opts};\n{SNAPSHOT_BODY_JS} }})()"
                );
                let out = self.eval_in_session(rt, &sid, &expr, timeout).await?;
                if out.get("ok").and_then(Value::as_bool) != Some(true) {
                    let err = out
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("snapshot failed");
                    return Ok(json!({
                        "error": err,
                        "action": "snapshot",
                        "backend": FALLBACK_BACKEND,
                    }));
                }
                Ok(json!({
                    "success": true,
                    "backend": FALLBACK_BACKEND,
                    "source": "headless-cdp",
                    "transport": "cdp",
                    "tab_id": target_id,
                    "title": out.get("title").cloned().unwrap_or(json!("")),
                    "url": out.get("url").cloned().unwrap_or(json!("")),
                    "refs": out.get("refs").cloned().unwrap_or(json!(0)),
                    "tree": out.get("tree").cloned().unwrap_or(json!("")),
                }))
            }
            "read" => {
                let opts = json!({
                    "outline": args.outline,
                    "filter": args.filter,
                });
                let expr = format!(
                    r#"(() => {{
                      const opts = {opts};
                      const title = document.title || '';
                      const url = location.href || '';
                      let text = '';
                      if (opts.outline) {{
                        const hs = Array.from(document.querySelectorAll('h1,h2,h3,h4,h5,h6'));
                        text = hs.map((h) => '#'.repeat(Number(h.tagName[1])) + ' ' + (h.innerText || '').trim()).filter((l) => l.trim().length > 2).join('\n');
                      }} else {{
                        text = (document.body ? document.body.innerText : (document.documentElement ? document.documentElement.innerText : '')) || '';
                      }}
                      if (opts.filter) {{
                        const f = String(opts.filter).toLowerCase();
                        text = text.split(/\r?\n/).filter((l) => l.toLowerCase().includes(f)).join('\n');
                      }}
                      return {{ title, url, text }};
                    }})()"#
                );
                let out = self.eval_in_session(rt, &sid, &expr, timeout).await?;
                let text = out.get("text").and_then(Value::as_str).unwrap_or("").to_string();
                Ok(json!({
                    "success": true,
                    "backend": FALLBACK_BACKEND,
                    "source": "headless-cdp",
                    "transport": "cdp",
                    "tab_id": target_id,
                    "title": out.get("title").cloned().unwrap_or(json!("")),
                    "url": out.get("url").cloned().unwrap_or(json!("")),
                    "text": text,
                    "markdown": text,
                }))
            }
            "click" | "dblclick" | "hover" => {
                let sel = args
                    .selector
                    .as_deref()
                    .ok_or_else(|| anyhow!("selector required for {action}"))?;
                let sel_json = serde_json::to_string(sel)?;
                let expr = format!(
                    r#"(() => {{
                      {DOM_HELPERS_JS}
                      const r = __hanzoResolve({sel_json});
                      if (r.err) return {{ ok: false, error: r.err }};
                      const el = r.el;
                      el.scrollIntoView({{ block: 'center', inline: 'center', behavior: 'instant' }});
                      const rect = el.getBoundingClientRect();
                      const hasRect = rect.width > 0 && rect.height > 0;
                      const x = rect.left + rect.width / 2;
                      const y = rect.top + rect.height / 2;
                      if (!hasRect && {is_click}) {{
                        el.click();
                        return {{ ok: true, mode: 'dom_click', x, y }};
                      }}
                      return {{ ok: true, mode: hasRect ? 'mouse' : 'none', x, y }};
                    }})()"#,
                    is_click = if action == "click" { "true" } else { "false" }
                );
                let out = self.eval_in_session(rt, &sid, &expr, timeout).await?;
                if out.get("ok").and_then(Value::as_bool) != Some(true) {
                    let err = out.get("error").and_then(Value::as_str).unwrap_or("element error");
                    return Ok(json!({ "error": err, "action": action, "backend": FALLBACK_BACKEND }));
                }
                let x = out.get("x").and_then(Value::as_f64).unwrap_or(0.0);
                let y = out.get("y").and_then(Value::as_f64).unwrap_or(0.0);
                let mode = out.get("mode").and_then(Value::as_str).unwrap_or("mouse");
                if mode == "mouse" {
                    let client = rt.client.as_mut().unwrap();
                    client
                        .send(
                            "Input.dispatchMouseEvent",
                            json!({ "type": "mouseMoved", "x": x, "y": y }),
                            Some(&sid),
                            timeout,
                        )
                        .await?;
                    if action != "hover" {
                        let clicks = if action == "dblclick" { 2 } else { 1 };
                        for count in 1..=clicks {
                            client
                                .send(
                                    "Input.dispatchMouseEvent",
                                    json!({
                                        "type": "mousePressed",
                                        "x": x,
                                        "y": y,
                                        "button": "left",
                                        "clickCount": count,
                                    }),
                                    Some(&sid),
                                    timeout,
                                )
                                .await?;
                            client
                                .send(
                                    "Input.dispatchMouseEvent",
                                    json!({
                                        "type": "mouseReleased",
                                        "x": x,
                                        "y": y,
                                        "button": "left",
                                        "clickCount": count,
                                    }),
                                    Some(&sid),
                                    timeout,
                                )
                                .await?;
                        }
                    }
                }
                Ok(json!({
                    "success": true,
                    "backend": FALLBACK_BACKEND,
                    "source": "headless-cdp",
                    "action": action,
                    "selector": sel,
                    "x": x,
                    "y": y,
                }))
            }
            "fill" => {
                let sel = args
                    .selector
                    .as_deref()
                    .ok_or_else(|| anyhow!("selector required for fill"))?;
                let text = args.text.as_deref().unwrap_or("");
                let sel_json = serde_json::to_string(sel)?;
                let text_json = serde_json::to_string(text)?;
                let expr = format!(
                    r#"(() => {{
                      {DOM_HELPERS_JS}
                      const r = __hanzoResolve({sel_json});
                      if (r.err) return {{ ok: false, error: r.err }};
                      const el = r.el;
                      el.scrollIntoView({{ block: 'center', inline: 'center', behavior: 'instant' }});
                      el.focus();
                      const val = {text_json};
                      if (el.isContentEditable) {{
                        el.textContent = val;
                        el.dispatchEvent(new InputEvent('input', {{ bubbles: true, composed: true, data: val, inputType: 'insertReplacementText' }}));
                        return {{ ok: true }};
                      }}
                      const tag = el.tagName;
                      const proto = tag === 'TEXTAREA' ? HTMLTextAreaElement.prototype : (tag === 'SELECT' ? HTMLSelectElement.prototype : HTMLInputElement.prototype);
                      const setter = Object.getOwnPropertyDescriptor(proto, 'value')?.set;
                      if (el._valueTracker && typeof el._valueTracker.setValue === 'function') {{
                        el._valueTracker.setValue('__hanzo_prev_' + String(el.value || '').length + '__');
                      }}
                      if (setter) setter.call(el, val);
                      else el.value = val;
                      el.dispatchEvent(new InputEvent('input', {{ bubbles: true, composed: true, data: val, inputType: 'insertReplacementText' }}));
                      el.dispatchEvent(new Event('change', {{ bubbles: true }}));
                      return {{ ok: true }};
                    }})()"#
                );
                let out = self.eval_in_session(rt, &sid, &expr, timeout).await?;
                if out.get("ok").and_then(Value::as_bool) != Some(true) {
                    let err = out.get("error").and_then(Value::as_str).unwrap_or("fill failed");
                    return Ok(json!({ "error": err, "action": "fill", "backend": FALLBACK_BACKEND }));
                }
                Ok(json!({
                    "success": true,
                    "backend": FALLBACK_BACKEND,
                    "source": "headless-cdp",
                    "action": "fill",
                    "selector": sel,
                }))
            }
            "type" => {
                let text = args.text.as_deref().unwrap_or("");
                if let Some(sel) = args.selector.as_deref() {
                    let sel_json = serde_json::to_string(sel)?;
                    let expr = format!(
                        r#"(() => {{
                          {DOM_HELPERS_JS}
                          const r = __hanzoResolve({sel_json});
                          if (r.err) return {{ ok: false, error: r.err }};
                          r.el.scrollIntoView({{ block: 'center', inline: 'center', behavior: 'instant' }});
                          r.el.focus();
                          return {{ ok: true }};
                        }})()"#
                    );
                    let out = self.eval_in_session(rt, &sid, &expr, timeout).await?;
                    if out.get("ok").and_then(Value::as_bool) != Some(true) {
                        let err = out.get("error").and_then(Value::as_str).unwrap_or("focus failed");
                        return Ok(json!({ "error": err, "action": "type", "backend": FALLBACK_BACKEND }));
                    }
                }
                let client = rt.client.as_mut().unwrap();
                client
                    .send("Input.insertText", json!({ "text": text }), Some(&sid), timeout)
                    .await?;
                Ok(json!({
                    "success": true,
                    "backend": FALLBACK_BACKEND,
                    "source": "headless-cdp",
                    "action": "type",
                    "length": text.len(),
                }))
            }
            "press" => {
                if let Some(sel) = args.selector.as_deref() {
                    let sel_json = serde_json::to_string(sel)?;
                    let expr = format!(
                        r#"(() => {{
                          {DOM_HELPERS_JS}
                          const r = __hanzoResolve({sel_json});
                          if (r.err) return {{ ok: false, error: r.err }};
                          r.el.focus();
                          return {{ ok: true }};
                        }})()"#
                    );
                    let out = self.eval_in_session(rt, &sid, &expr, timeout).await?;
                    if out.get("ok").and_then(Value::as_bool) != Some(true) {
                        let err = out.get("error").and_then(Value::as_str).unwrap_or("focus failed");
                        return Ok(json!({ "error": err, "action": "press", "backend": FALLBACK_BACKEND }));
                    }
                }
                let raw_key = args.key.as_deref().unwrap_or("Enter");
                let ks = parse_key_spec(raw_key);
                let down_type = if ks.text.is_some() { "keyDown" } else { "rawKeyDown" };
                let mut down_params = json!({
                    "type": down_type,
                    "key": ks.key,
                    "code": ks.code,
                    "windowsVirtualKeyCode": ks.vk,
                    "nativeVirtualKeyCode": ks.vk,
                    "modifiers": ks.modifiers,
                });
                if let Some(txt) = &ks.text {
                    down_params["text"] = json!(txt);
                    down_params["unmodifiedText"] = json!(txt);
                }
                let up_params = json!({
                    "type": "keyUp",
                    "key": ks.key,
                    "code": ks.code,
                    "windowsVirtualKeyCode": ks.vk,
                    "nativeVirtualKeyCode": ks.vk,
                    "modifiers": ks.modifiers,
                });
                let client = rt.client.as_mut().unwrap();
                client
                    .send("Input.dispatchKeyEvent", down_params, Some(&sid), timeout)
                    .await?;
                client
                    .send("Input.dispatchKeyEvent", up_params, Some(&sid), timeout)
                    .await?;
                Ok(json!({
                    "success": true,
                    "backend": FALLBACK_BACKEND,
                    "source": "headless-cdp",
                    "action": "press",
                    "key": raw_key,
                }))
            }
            "evaluate" => {
                let code = args
                    .code
                    .as_deref()
                    .ok_or_else(|| anyhow!("code required for evaluate"))?;
                let value = self.eval_in_session(rt, &sid, code, timeout).await?;
                Ok(json!({
                    "success": true,
                    "backend": FALLBACK_BACKEND,
                    "source": "headless-cdp",
                    "transport": "cdp",
                    "result": value,
                }))
            }
            "screenshot" => {
                let mut params = Map::new();
                if args.full_res {
                    params.insert("format".into(), json!("png"));
                } else {
                    params.insert("format".into(), json!("jpeg"));
                    params.insert("quality".into(), json!(args.quality.unwrap_or(70)));
                }
                if args.full_page == Some(true) {
                    params.insert("captureBeyondViewport".into(), json!(true));
                }
                let res = {
                    let client = rt.client.as_mut().unwrap();
                    client
                        .send("Page.captureScreenshot", Value::Object(params), Some(&sid), timeout)
                        .await?
                };
                let b64 = res
                    .get("data")
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow!("Page.captureScreenshot missing data"))?;
                let raw = base64::engine::general_purpose::STANDARD
                    .decode(b64.trim())
                    .context("invalid base64 screenshot payload")?;
                let mut out = capture(&raw, args.path.as_deref());
                out["backend"] = json!(FALLBACK_BACKEND);
                out["source"] = json!("headless-cdp");
                out["transport"] = json!("cdp");
                Ok(out)
            }
            "focus" | "check" | "uncheck" | "scroll_into_view" => {
                let sel = args
                    .selector
                    .as_deref()
                    .ok_or_else(|| anyhow!("selector required for {action}"))?;
                let sel_json = serde_json::to_string(sel)?;
                let op_js = match action {
                    "focus" => "el.focus(); return { ok: true };",
                    "scroll_into_view" => "el.scrollIntoView({ block: 'center', inline: 'center', behavior: 'instant' }); return { ok: true };",
                    "check" => "if (!el.checked) { el.checked = true; el.dispatchEvent(new Event('input', { bubbles: true })); el.dispatchEvent(new Event('change', { bubbles: true })); } return { ok: true, checked: Boolean(el.checked) };",
                    "uncheck" => "if (el.checked) { el.checked = false; el.dispatchEvent(new Event('input', { bubbles: true })); el.dispatchEvent(new Event('change', { bubbles: true })); } return { ok: true, checked: Boolean(el.checked) };",
                    _ => unreachable!(),
                };
                let expr = format!(
                    "(() => {{ {DOM_HELPERS_JS} const r = __hanzoResolve({sel_json}); if (r.err) return {{ ok: false, error: r.err }}; const el = r.el; {op_js} }})()"
                );
                let out = self.eval_in_session(rt, &sid, &expr, timeout).await?;
                if out.get("ok").and_then(Value::as_bool) != Some(true) {
                    let err = out.get("error").and_then(Value::as_str).unwrap_or("element error");
                    return Ok(json!({ "error": err, "action": action, "backend": FALLBACK_BACKEND }));
                }
                Ok(json!({
                    "success": true,
                    "backend": FALLBACK_BACKEND,
                    "source": "headless-cdp",
                    "action": action,
                    "selector": sel,
                }))
            }
            "select" => {
                let sel = args
                    .selector
                    .as_deref()
                    .ok_or_else(|| anyhow!("selector required for select"))?;
                let wanted = args
                    .value
                    .as_ref()
                    .map(|v| match v {
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    })
                    .unwrap_or_default();
                let sel_json = serde_json::to_string(sel)?;
                let val_json = serde_json::to_string(&wanted)?;
                let expr = format!(
                    r#"(() => {{
                      {DOM_HELPERS_JS}
                      const r = __hanzoResolve({sel_json});
                      if (r.err) return {{ ok: false, error: r.err }};
                      const el = r.el;
                      const w = {val_json};
                      const opt = Array.from(el.options || []).find((o) => o.value === w || o.text === w);
                      if (!opt) return {{ ok: false, error: 'Option not found: ' + w }};
                      el.value = opt.value;
                      el.dispatchEvent(new Event('input', {{ bubbles: true }}));
                      el.dispatchEvent(new Event('change', {{ bubbles: true }}));
                      return {{ ok: true, value: el.value }};
                    }})()"#
                );
                let out = self.eval_in_session(rt, &sid, &expr, timeout).await?;
                if out.get("ok").and_then(Value::as_bool) != Some(true) {
                    let err = out.get("error").and_then(Value::as_str).unwrap_or("select failed");
                    return Ok(json!({ "error": err, "action": "select", "backend": FALLBACK_BACKEND }));
                }
                Ok(json!({
                    "success": true,
                    "backend": FALLBACK_BACKEND,
                    "source": "headless-cdp",
                    "action": "select",
                    "value": out.get("value").cloned().unwrap_or(json!(wanted)),
                }))
            }
            "scroll" => {
                let dx = args.delta_x.unwrap_or(0);
                let dy = args.delta_y.unwrap_or(300);
                let expr = if let Some(sel) = args.selector.as_deref() {
                    let sel_json = serde_json::to_string(sel)?;
                    format!(
                        "(() => {{ {DOM_HELPERS_JS} const r = __hanzoResolve({sel_json}); if (r.err) return {{ ok: false, error: r.err }}; r.el.scrollBy({dx}, {dy}); return {{ ok: true }}; }})()"
                    )
                } else {
                    format!("(() => {{ window.scrollBy({dx}, {dy}); return {{ ok: true }}; }})()")
                };
                let out = self.eval_in_session(rt, &sid, &expr, timeout).await?;
                if out.get("ok").and_then(Value::as_bool) != Some(true) {
                    let err = out.get("error").and_then(Value::as_str).unwrap_or("scroll failed");
                    return Ok(json!({ "error": err, "action": "scroll", "backend": FALLBACK_BACKEND }));
                }
                Ok(json!({
                    "success": true,
                    "backend": FALLBACK_BACKEND,
                    "source": "headless-cdp",
                    "dx": dx,
                    "dy": dy,
                }))
            }
            "get_text" => {
                let sel = args
                    .selector
                    .as_deref()
                    .ok_or_else(|| anyhow!("selector required for get_text"))?;
                let sel_json = serde_json::to_string(sel)?;
                let expr = format!(
                    "(() => {{ {DOM_HELPERS_JS} const r = __hanzoResolve({sel_json}); if (r.err) return {{ ok: false, error: r.err }}; const el = r.el; const t = ('value' in el && (el.tagName === 'INPUT' || el.tagName === 'TEXTAREA' || el.tagName === 'SELECT')) ? el.value : (el.innerText || el.textContent || ''); return {{ ok: true, text: String(t) }}; }})()"
                );
                let out = self.eval_in_session(rt, &sid, &expr, timeout).await?;
                if out.get("ok").and_then(Value::as_bool) != Some(true) {
                    let err = out.get("error").and_then(Value::as_str).unwrap_or("get_text failed");
                    return Ok(json!({ "error": err, "action": "get_text", "backend": FALLBACK_BACKEND }));
                }
                Ok(json!({
                    "success": true,
                    "backend": FALLBACK_BACKEND,
                    "source": "headless-cdp",
                    "text": out.get("text").cloned().unwrap_or(json!("")),
                }))
            }
            "get_attribute" => {
                let sel = args
                    .selector
                    .as_deref()
                    .ok_or_else(|| anyhow!("selector required for get_attribute"))?;
                let attr = args
                    .attribute
                    .as_deref()
                    .ok_or_else(|| anyhow!("args.attribute required for get_attribute"))?;
                let sel_json = serde_json::to_string(sel)?;
                let attr_json = serde_json::to_string(attr)?;
                let expr = format!(
                    "(() => {{ {DOM_HELPERS_JS} const r = __hanzoResolve({sel_json}); if (r.err) return {{ ok: false, error: r.err }}; return {{ ok: true, value: r.el.getAttribute({attr_json}) }}; }})()"
                );
                let out = self.eval_in_session(rt, &sid, &expr, timeout).await?;
                if out.get("ok").and_then(Value::as_bool) != Some(true) {
                    let err = out.get("error").and_then(Value::as_str).unwrap_or("get_attribute failed");
                    return Ok(json!({ "error": err, "action": "get_attribute", "backend": FALLBACK_BACKEND }));
                }
                Ok(json!({
                    "success": true,
                    "backend": FALLBACK_BACKEND,
                    "source": "headless-cdp",
                    "value": out.get("value").cloned().unwrap_or(Value::Null),
                }))
            }
            "count" => {
                let sel = args
                    .selector
                    .as_deref()
                    .ok_or_else(|| anyhow!("selector required for count"))?;
                let sel_json = serde_json::to_string(sel)?;
                let expr = format!("document.querySelectorAll({sel_json}).length");
                let n = self.eval_in_session(rt, &sid, &expr, timeout).await?;
                Ok(json!({
                    "success": true,
                    "backend": FALLBACK_BACKEND,
                    "source": "headless-cdp",
                    "count": n,
                }))
            }
            "get_html" => {
                let expr = if let Some(sel) = args.selector.as_deref() {
                    let sel_json = serde_json::to_string(sel)?;
                    format!(
                        "(() => {{ {DOM_HELPERS_JS} const r = __hanzoResolve({sel_json}); if (r.err) return {{ ok: false, error: r.err }}; return {{ ok: true, html: r.el.outerHTML }}; }})()"
                    )
                } else {
                    "({ ok: true, html: document.documentElement.outerHTML })".to_string()
                };
                let out = self.eval_in_session(rt, &sid, &expr, timeout).await?;
                if out.get("ok").and_then(Value::as_bool) != Some(true) {
                    let err = out.get("error").and_then(Value::as_str).unwrap_or("get_html failed");
                    return Ok(json!({ "error": err, "action": "get_html", "backend": FALLBACK_BACKEND }));
                }
                Ok(json!({
                    "success": true,
                    "backend": FALLBACK_BACKEND,
                    "source": "headless-cdp",
                    "html": out.get("html").cloned().unwrap_or(json!("")),
                }))
            }
            "cookies" => {
                let client = rt.client.as_mut().unwrap();
                let res = client
                    .send("Network.getCookies", json!({}), Some(&sid), timeout)
                    .await?;
                let cookies = res.get("cookies").cloned().unwrap_or_else(|| json!([]));
                Ok(json!({
                    "success": true,
                    "backend": FALLBACK_BACKEND,
                    "source": "headless-cdp",
                    "cookies": cookies,
                }))
            }
            "wait" => {
                let start = tokio::time::Instant::now();
                let sel_json = serde_json::to_string(&args.selector)?;
                let txt_json = serde_json::to_string(&args.text)?;
                let hidden = args.state.as_deref() == Some("hidden");
                let expr = format!(
                    r#"(() => {{
                      {DOM_HELPERS_JS}
                      const sel = {sel_json};
                      const txt = {txt_json};
                      const wantHidden = {hidden};
                      let present = false;
                      if (sel) {{
                        const r = __hanzoResolve(sel);
                        if (!r.err && r.el) {{
                          const st = getComputedStyle(r.el);
                          present = st.display !== 'none' && st.visibility !== 'hidden';
                        }}
                      }} else if (txt) {{
                        present = (document.body?.innerText || '').includes(txt);
                      }}
                      return wantHidden ? !present : present;
                    }})()"#
                );
                loop {
                    if self
                        .eval_in_session(rt, &sid, &expr, Duration::from_secs(2))
                        .await
                        .ok()
                        .and_then(|v| v.as_bool())
                        == Some(true)
                    {
                        return Ok(json!({
                            "success": true,
                            "backend": FALLBACK_BACKEND,
                            "source": "headless-cdp",
                            "met": true,
                            "waited_ms": start.elapsed().as_millis() as u64,
                        }));
                    }
                    if start.elapsed() >= timeout {
                        return Ok(json!({
                            "error": format!("Timed out after {}ms waiting", timeout.as_millis()),
                            "action": "wait",
                            "backend": FALLBACK_BACKEND,
                        }));
                    }
                    tokio::time::sleep(Duration::from_millis(80)).await;
                }
            }
            other => Ok(json!({
                "error": format!("{other} requires a connected Hanzo Browser Extension over ZAP."),
                "action": other,
                "backend": FALLBACK_BACKEND,
            })),
        }
    }
}

impl Default for HeadlessCdpFallback {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[cfg(unix)]
    fn make_executable(p: &Path) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(p, b"#!/bin/sh\n").unwrap();
        let mut perms = std::fs::metadata(p).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(p, perms).unwrap();
    }

    #[cfg(not(unix))]
    fn make_executable(p: &Path) {
        std::fs::write(p, b"stub").unwrap();
    }

    #[test]
    fn sandbox_state_serialization_and_roundtrip() {
        let tmp = tempfile::tempdir().unwrap();
        let state_path = tmp.path().join("state.json");
        let st = BrowserSandboxState {
            state: SandboxState::Suspended,
            pid: Some(4242),
            cdp_port: Some(9222),
            url: Some("https://hanzo.ai/".into()),
            updated_at: "2026-12-30T10:00:00Z".into(),
        };
        write_state(&state_path, &st).unwrap();
        let raw = std::fs::read_to_string(&state_path).unwrap();
        let v: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(v["state"], "suspended");
        assert_eq!(v["pid"], 4242);
        assert_eq!(v["cdp_port"], 9222);
        assert_eq!(v["url"], "https://hanzo.ai/");
        assert_eq!(v["updated_at"], "2026-12-30T10:00:00Z");
        assert_eq!(read_state(&state_path).unwrap(), st);
    }

    #[test]
    fn chromium_binary_resolution_order_and_cache_fallback() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();

        let cache = root.join("cache");
        let old_shell = cache.join("chromium_headless_shell-1200/chrome-headless-shell-mac-arm64/chrome-headless-shell");
        let new_shell = cache.join("chromium_headless_shell-1255/chrome-headless-shell-mac-arm64/chrome-headless-shell");
        std::fs::create_dir_all(old_shell.parent().unwrap()).unwrap();
        std::fs::create_dir_all(new_shell.parent().unwrap()).unwrap();
        make_executable(&old_shell);
        make_executable(&new_shell);

        // Falls back to newest cached headless-shell when no env/system/PATH binary exists.
        let picked = resolve_chromium_binary_with(&[], &[], &[], std::slice::from_ref(&cache)).unwrap();
        assert_eq!(picked, new_shell);

        // Full chromium-* cache beats chromium_headless_shell-*.
        let full_cache = cache.join("chromium-1190/chrome-linux64/chrome");
        std::fs::create_dir_all(full_cache.parent().unwrap()).unwrap();
        make_executable(&full_cache);
        let picked = resolve_chromium_binary_with(&[], &[], &[], std::slice::from_ref(&cache)).unwrap();
        assert_eq!(picked, full_cache);

        // System candidate beats cache.
        let sys = root.join("Applications/Google Chrome");
        std::fs::create_dir_all(sys.parent().unwrap()).unwrap();
        make_executable(&sys);
        let picked = resolve_chromium_binary_with(
            &[],
            std::slice::from_ref(&sys),
            &[],
            std::slice::from_ref(&cache),
        )
        .unwrap();
        assert_eq!(picked, sys);

        // CHROME_BIN env override beats system candidate.
        let env_bin = root.join("custom-chrome");
        make_executable(&env_bin);
        let picked = resolve_chromium_binary_with(
            &[Some(env_bin.display().to_string())],
            std::slice::from_ref(&sys),
            &[],
            std::slice::from_ref(&cache),
        )
        .unwrap();
        assert_eq!(picked, env_bin);

        // Non-executable file is ignored.
        let non_exec = root.join("not-exec");
        std::fs::write(&non_exec, b"nope").unwrap();
        #[cfg(unix)]
        {
            let err = resolve_chromium_binary_with(
                &[Some(non_exec.display().to_string())],
                &[],
                &[],
                &[],
            );
            assert!(err.is_err());
        }
    }

    #[test]
    fn key_spec_parsing_handles_named_keys_and_modifiers() {
        let enter = parse_key_spec("Enter");
        assert_eq!(enter.key, "Enter");
        assert_eq!(enter.vk, 13);
        assert_eq!(enter.text.as_deref(), Some("\r"));
        assert_eq!(enter.modifiers, 0);

        let ctrl_a = parse_key_spec("Control+a");
        assert_eq!(ctrl_a.key, "a");
        assert_eq!(ctrl_a.code, "KeyA");
        assert_eq!(ctrl_a.vk, 'A' as u32);
        assert_eq!(ctrl_a.modifiers, 2);
        assert_eq!(ctrl_a.text, None);

        let shift_tab = parse_key_spec("Shift+Tab");
        assert_eq!(shift_tab.key, "Tab");
        assert_eq!(shift_tab.vk, 9);
        assert_eq!(shift_tab.modifiers, 8);
    }

    #[tokio::test]
    async fn lifecycle_reconciles_dead_pid_and_handles_stop_suspend() {
        let tmp = tempfile::tempdir().unwrap();
        let profile = tmp.path().join("profile");
        let state_file = tmp.path().join("state.json");

        // Spawn a child that exits immediately so we have a guaranteed-dead PID.
        let mut short = Command::new("/bin/sh")
            .args(["-c", "exit 0"])
            .spawn()
            .unwrap();
        let dead_pid = short.id();
        let _ = short.wait();

        write_state(
            &state_file,
            &BrowserSandboxState {
                state: SandboxState::Running,
                pid: Some(dead_pid),
                cdp_port: Some(59999),
                url: Some("https://example.com".into()),
                updated_at: now_rfc3339(),
            },
        )
        .unwrap();

        let mgr = HeadlessCdpFallback::with_paths(profile, state_file.clone());
        let st = mgr.status().await.unwrap();
        assert_eq!(st["state"], "stopped");
        assert_eq!(st["connected"], false);
        assert!(st["pid"].is_null());
        assert_eq!(st["backend"], FALLBACK_BACKEND);

        let sus = mgr.suspend().await.unwrap();
        assert_eq!(sus["success"], false);
        assert_eq!(sus["state"], "stopped");

        let stp = mgr.stop().await.unwrap();
        assert_eq!(stp["success"], true);
        assert_eq!(stp["state"], "stopped");
        assert_eq!(stp["already_stopped"], true);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unix_sigstop_sigcont_and_stop_transitions() {
        use std::os::unix::process::CommandExt;

        let tmp = tempfile::tempdir().unwrap();
        let profile = tmp.path().join("profile");
        let state_file = tmp.path().join("state.json");

        // Idle child blocked on stdin pipe (zero polling/sleep).
        let mut cmd = Command::new("/bin/cat");
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0);
        let child = cmd.spawn().unwrap();
        let pid = child.id();

        let mgr = HeadlessCdpFallback::with_paths(profile, state_file.clone());
        {
            let mut rt = mgr.inner.lock().await;
            rt.child = Some(child);
            rt.state = BrowserSandboxState {
                state: SandboxState::Running,
                pid: Some(pid),
                cdp_port: None,
                url: Some("about:blank".into()),
                updated_at: now_rfc3339(),
            };
            write_state(&state_file, &rt.state).unwrap();
        }

        let sus = mgr.suspend().await.unwrap();
        assert_eq!(sus["state"], "suspended");
        assert_eq!(sus["connected"], false);
        assert_eq!(sus["suspended"], true);
        assert!(is_pid_stopped(pid));

        let res = mgr.resume().await.unwrap();
        assert_eq!(res["state"], "running");
        assert_eq!(res["connected"], true);
        assert_eq!(res["resumed"], true);
        assert!(!is_pid_stopped(pid));

        let stp = mgr.stop().await.unwrap();
        assert_eq!(stp["state"], "stopped");
        assert!(!is_pid_alive(pid));
    }

    #[tokio::test]
    async fn mock_cdp_websocket_executes_all_core_actions() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let ws_url = format!("ws://127.0.0.1:{}/devtools/browser/mock", addr.port());

        let methods_seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen_clone = methods_seen.clone();
        let state_url = Arc::new(Mutex::new("about:blank".to_string()));
        let state_title = Arc::new(Mutex::new("Mock Page".to_string()));
        let targets = Arc::new(Mutex::new(vec!["tab-1".to_string()]));

        let server = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let seen_conn = seen_clone.clone();
                let url_conn = state_url.clone();
                let title_conn = state_title.clone();
                let targets_conn = targets.clone();
                tokio::spawn(async move {
                    let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
                    while let Some(Ok(msg)) = ws.next().await {
                        let Message::Text(txt) = msg else { continue };
                        let req: Value = serde_json::from_str(&txt).unwrap();
                        let id = req["id"].as_u64().unwrap();
                        let method = req["method"].as_str().unwrap();
                        let params = &req["params"];
                        seen_conn.lock().await.push(method.to_string());

                        let cur_url = url_conn.lock().await.clone();
                        let cur_title = title_conn.lock().await.clone();
                        let result = match method {
                            "Target.getTargets" => {
                                let list = targets_conn.lock().await.clone();
                                let infos: Vec<Value> = list
                                    .into_iter()
                                    .map(|tid| json!({ "targetId": tid, "type": "page", "url": cur_url, "title": cur_title }))
                                    .collect();
                                json!({ "targetInfos": infos })
                            }
                            "Target.attachToTarget" => json!({ "sessionId": "sid-1" }),
                            "Target.createTarget" => {
                                targets_conn.lock().await.push("tab-2".to_string());
                                json!({ "targetId": "tab-2" })
                            }
                            "Target.closeTarget" => {
                                let tid = params["targetId"].as_str().unwrap_or("");
                                targets_conn.lock().await.retain(|t| t != tid);
                                json!({})
                            }
                            "Target.activateTarget" | "Page.enable" | "Runtime.enable" => json!({}),
                            "Page.navigate" => {
                                *url_conn.lock().await = params["url"].as_str().unwrap().to_string();
                                *title_conn.lock().await = "Loaded".to_string();
                                json!({ "frameId": "f1" })
                            }
                            "Input.dispatchMouseEvent" | "Input.insertText" | "Input.dispatchKeyEvent" => json!({}),
                            "Page.captureScreenshot" => {
                                let png: &[u8] = &[
                                    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d,
                                    0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01,
                                    0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4, 0x89, 0x00, 0x00, 0x00,
                                    0x0a, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0x00, 0x01, 0x00, 0x00,
                                    0x05, 0x00, 0x01, 0x0d, 0x0a, 0x2d, 0xb4, 0x00, 0x00, 0x00, 0x00, 0x49,
                                    0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
                                ];
                                json!({ "data": base64::engine::general_purpose::STANDARD.encode(png) })
                            }
                            "Runtime.evaluate" => {
                                let expr = params["expression"].as_str().unwrap_or("");
                                if expr == "document.readyState" {
                                    json!({ "result": { "value": "complete" } })
                                } else if expr == "location.href" {
                                    json!({ "result": { "value": cur_url } })
                                } else if expr == "document.title" {
                                    json!({ "result": { "value": cur_title } })
                                } else if expr.contains("__hanzoRefs") && expr.contains("walk") {
                                    json!({ "result": { "value": { "ok": true, "title": cur_title, "url": cur_url, "refs": 1, "tree": "- button \"Go\" [ref=e1]" } } })
                                } else if expr.contains("document.body ? document.body.innerText") {
                                    json!({ "result": { "value": { "title": cur_title, "url": cur_url, "text": "Hello Body" } } })
                                } else if expr.contains("getBoundingClientRect") {
                                    json!({ "result": { "value": { "ok": true, "mode": "mouse", "x": 42.0, "y": 24.0 } } })
                                } else if expr.contains("insertReplacementText") || expr.contains("r.el.focus()") {
                                    json!({ "result": { "value": { "ok": true } } })
                                } else if expr == "1 + 1" {
                                    json!({ "result": { "value": 2 } })
                                } else {
                                    json!({ "result": { "value": null } })
                                }
                            }
                            _ => json!({}),
                        };

                        let resp = json!({ "id": id, "result": result });
                        if ws.send(Message::Text(resp.to_string().into())).await.is_err() {
                            break;
                        }
                    }
                });
            }
        });

        let tmp = tempfile::tempdir().unwrap();
        let mgr = HeadlessCdpFallback::with_paths(tmp.path().join("profile"), tmp.path().join("state.json"));

        let nav = mgr
            .execute_action_on_ws(
                &ws_url,
                "navigate",
                &BrowserToolArgs { url: Some("https://hanzo.ai".into()), ..Default::default() },
            )
            .await
            .unwrap();
        assert_eq!(nav["backend"], FALLBACK_BACKEND);
        assert_eq!(nav["url"], "https://hanzo.ai");

        let url_res = mgr.execute_action_on_ws(&ws_url, "url", &BrowserToolArgs::default()).await.unwrap();
        assert_eq!(url_res["url"], "https://hanzo.ai");

        let title_res = mgr.execute_action_on_ws(&ws_url, "title", &BrowserToolArgs::default()).await.unwrap();
        assert_eq!(title_res["title"], "Loaded");

        let tabs = mgr.execute_action_on_ws(&ws_url, "tabs", &BrowserToolArgs::default()).await.unwrap();
        assert_eq!(tabs["count"], 1);
        assert_eq!(tabs["tabs"][0]["id"], "tab-1");

        let nt = mgr
            .execute_action_on_ws(
                &ws_url,
                "new_tab",
                &BrowserToolArgs { url: Some("https://docs.hanzo.ai".into()), ..Default::default() },
            )
            .await
            .unwrap();
        assert_eq!(nt["tab_id"], "tab-2");

        let st = mgr
            .execute_action_on_ws(
                &ws_url,
                "select_tab",
                &BrowserToolArgs { tab_id: Some(json!("tab-1")), ..Default::default() },
            )
            .await
            .unwrap();
        assert_eq!(st["tab_id"], "tab-1");

        let ct = mgr
            .execute_action_on_ws(
                &ws_url,
                "close_tab",
                &BrowserToolArgs { tab_id: Some(json!("tab-1")), ..Default::default() },
            )
            .await
            .unwrap();
        assert_eq!(ct["closed_tab_id"], "tab-1");

        let snap = mgr.execute_action_on_ws(&ws_url, "snapshot", &BrowserToolArgs::default()).await.unwrap();
        assert_eq!(snap["refs"], 1);
        assert_eq!(snap["backend"], FALLBACK_BACKEND);

        let read = mgr.execute_action_on_ws(&ws_url, "read", &BrowserToolArgs::default()).await.unwrap();
        assert_eq!(read["text"], "Hello Body");

        let clk = mgr
            .execute_action_on_ws(
                &ws_url,
                "click",
                &BrowserToolArgs { selector: Some("@e1".into()), ..Default::default() },
            )
            .await
            .unwrap();
        assert_eq!(clk["success"], true);

        let fill = mgr
            .execute_action_on_ws(
                &ws_url,
                "fill",
                &BrowserToolArgs { selector: Some("#email".into()), text: Some("a@b.co".into()), ..Default::default() },
            )
            .await
            .unwrap();
        assert_eq!(fill["success"], true);

        let typ = mgr
            .execute_action_on_ws(
                &ws_url,
                "type",
                &BrowserToolArgs { text: Some("hi".into()), ..Default::default() },
            )
            .await
            .unwrap();
        assert_eq!(typ["length"], 2);

        let prs = mgr
            .execute_action_on_ws(
                &ws_url,
                "press",
                &BrowserToolArgs { key: Some("Enter".into()), ..Default::default() },
            )
            .await
            .unwrap();
        assert_eq!(prs["key"], "Enter");

        let ev = mgr
            .execute_action_on_ws(
                &ws_url,
                "evaluate",
                &BrowserToolArgs { code: Some("1 + 1".into()), ..Default::default() },
            )
            .await
            .unwrap();
        assert_eq!(ev["result"], 2);

        let shot_path = tmp.path().join("shot.png");
        let shot = mgr
            .execute_action_on_ws(
                &ws_url,
                "screenshot",
                &BrowserToolArgs {
                    full_res: true,
                    path: Some(shot_path.display().to_string()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(shot["backend"], FALLBACK_BACKEND);
        assert!(shot_path.exists());

        let seen = methods_seen.lock().await.clone();
        for expected in [
            "Page.navigate",
            "Target.getTargets",
            "Target.createTarget",
            "Target.activateTarget",
            "Target.closeTarget",
            "Input.dispatchMouseEvent",
            "Input.insertText",
            "Input.dispatchKeyEvent",
            "Runtime.evaluate",
            "Page.captureScreenshot",
        ] {
            assert!(seen.iter().any(|m| m == expected), "missing CDP call {expected} in {seen:?}");
        }

        drop(mgr);
        server.abort();
    }
}
