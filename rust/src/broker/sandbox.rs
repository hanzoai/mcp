//! Starting an installed tool and speaking MCP to it over stdio, inside a sandbox.
//!
//! What the child gets, and nothing more:
//! - on Linux, its own user, network, mount and PID namespaces
//!   (`unshare --user --map-current-user --net --mount --pid --fork`), and a root built for it:
//!   the whole filesystem read-only (a recursive read-only bind of `/`, so this holds even when
//!   the broker runs as root); a fresh PID-isolated `/proc` (or empty read-only tmpfs fallback
//!   when an outer container masks `/proc`); empty filesystems over the person's home, the
//!   broker's root (consent, trust, other tools, the audit trail), `/home`, `/root`, `/tmp`,
//!   `/var/tmp`, `/dev/shm`, `/mnt`, `/media`, `/srv`, `/opt`, `/sys` and `/run` (session bus,
//!   keyring, sockets); its package read-only at `/run/hanzo/pkg`; and its own data directory at
//!   `/run/hanzo/data`, the one writable place, which is its `HOME`, `TMPDIR` and working
//!   directory. It runs chrooted there in a second, unmapped user namespace, so the kernel
//!   locks that layout and the tool keeps no capabilities: it cannot unmount, remount or leave;
//! - on macOS, a strict `(deny default)` `sandbox-exec` profile with network and Mach IPC
//!   denied, `/private/tmp`, `/Users/Shared`, `/private/var/folders`, the broker's root and the
//!   person's home explicitly denied, minimal read-only system runtime paths, its package
//!   read-only, and its data directory read-write, verified by a live fail-closed probe;
//! - an environment built from nothing: `PATH` (the system directories and the directory of
//!   the program it needs), `HOME`, `TMPDIR`, `LANG`, `PYTHONDONTWRITEBYTECODE`, the manifest's
//!   non-secret `env`, and the secrets it declared, under their names. Not one variable of
//!   this process is inherited.
//!
//! Where none of this is available the call is refused, never run with less. The system
//! directories (`/usr`, `/etc`, ...) stay readable, as a program needs them; the microVM
//! (hanzo-inc/universe#224) is what removes those too.
//!
//! A listing that asks `network:<host>` installs, and its tools that need the host report
//! themselves unavailable: holding a process to one host is the egress boundary's job
//! (HIP-0143), not something this layer can do.

use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use super::manifest::Manifest;
use hanzo_actions::redact::redact;

const MAX_LINE: usize = 16 * 1024 * 1024;
const PROTOCOL: &str = "2025-06-18";

/// A sandboxed call that did not produce a result.
#[derive(Debug, Clone, PartialEq)]
pub struct Failure {
    pub code: &'static str,
    pub reason: String,
}

fn fail(code: &'static str, reason: impl Into<String>) -> Failure {
    Failure { code, reason: reason.into() }
}

/// Builds the tool's root inside the new namespaces, then runs the tool chrooted into it, in a
/// further user and mount namespace with no id mapping.
///
/// The root is a recursive **read-only** bind of `/`, so nothing on the machine is writable,
/// whoever the broker runs as (root included). `/dev` is not the host's (whose submounts the
/// recursive bind leaves writable): it is a read-only tmpfs holding only `null`, `zero`,
/// `full`, `random`, `urandom` and `tty`, and a private devpts, so no host terminal, console,
/// kernel log or device is reachable. Over it go empty filesystems for the private
/// places (`$@` up to `--`), then a fresh `/run` holding the package (read-only) and the
/// listing's data directory, the one writable place. The last namespace is what makes it hold:
/// mounts a less privileged namespace inherits are locked by the kernel, and with no mapping the
/// tool keeps no capabilities across `exec`, so it can neither unmount a cover, remount anything
/// read-write, nor break out of the chroot. Paths arrive as arguments, never in the script text.
const STAGE: &str = r#"set -eu
pkg=$1; data=$2; shift 2
mount -t tmpfs -o mode=0755 tmpfs /run
new=/run/.root
mkdir -p "$new"
mount --rbind -o ro=recursive / "$new"
if [ -d "$new/proc" ]; then
  mount -t proc -o nosuid,nodev,noexec proc "$new/proc" 2>/dev/null || mount -t tmpfs -o mode=0555 tmpfs "$new/proc"
fi
mount -t tmpfs -o mode=0755 tmpfs "$new/dev"
for d in null zero full random urandom tty; do
  touch "$new/dev/$d"
  mount --bind "/dev/$d" "$new/dev/$d"
done
mkdir -p "$new/dev/pts" "$new/dev/shm"
if mount -t devpts -o newinstance,ptmxmode=0666,mode=0620 devpts "$new/dev/pts" 2>/dev/null; then
  ln -s pts/ptmx "$new/dev/ptmx"
fi
ln -s /proc/self/fd "$new/dev/fd"
mount -o remount,ro,bind "$new/dev"
while [ "$1" != "--" ]; do
  if [ -d "$new$1" ]; then mount -t tmpfs -o mode=0755 tmpfs "$new$1"; fi
  shift
done
shift
mount -t tmpfs -o mode=0755 tmpfs "$new/run"
mkdir -p "$new/run/hanzo/pkg" "$new/run/hanzo/data"
mount --bind "$pkg" "$new/run/hanzo/pkg"
mount -o remount,bind,ro "$new/run/hanzo/pkg"
mount --bind "$data" "$new/run/hanzo/data"
exec unshare --user --mount --root="$new" --wd=/run/hanzo/data -- "$@"
"#;

/// Inside the sandbox, where the package and the data directory are.
pub const PKG: &str = "/run/hanzo/pkg";
pub const DATA: &str = "/run/hanzo/data";

/// The argv that runs `inner` in the Linux sandbox (with PID namespace isolation).
pub fn linux_argv(package: &Path, data: &Path, hide: &[PathBuf], inner: &[String]) -> Vec<String> {
    let mut argv: Vec<String> = [
        "unshare",
        "--user",
        "--map-current-user",
        "--net",
        "--mount",
        "--pid",
        "--fork",
        "--",
        "/bin/sh",
        "-c",
        STAGE,
        "hanzo-sandbox",
    ]
    .map(String::from)
    .to_vec();
    argv.push(package.to_string_lossy().into_owned());
    argv.push(data.to_string_lossy().into_owned());
    for h in hide {
        argv.push(h.to_string_lossy().into_owned());
    }
    argv.push("--".into());
    argv.extend(inner.iter().cloned());
    argv
}

/// Whether this machine can sandbox a tool, checked once by doing it.
pub fn offline_support() -> Result<(), String> {
    static PROBE: OnceLock<Result<(), String>> = OnceLock::new();
    PROBE
        .get_or_init(|| {
            if cfg!(target_os = "linux") {
                let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
                let (pkg, data) = (dir.path().join("p"), dir.path().join("d"));
                std::fs::create_dir_all(&pkg).and_then(|_| std::fs::create_dir_all(&data)).map_err(|e| e.to_string())?;
                let hide = vec![std::env::temp_dir()];
                let argv = linux_argv(&pkg, &data, &hide, &["/bin/sh".into(), "-c".into(), "test -d /run/hanzo/pkg && ! test -e /run/hanzo/pkg/x 2>/dev/null && ! touch /run/hanzo/pkg/x 2>/dev/null".into()]);
                let ok = Command::new(&argv[0])
                    .args(&argv[1..])
                    .env_clear()
                    .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .map(|s| s.success())
                    .unwrap_or(false);
                if ok {
                    Ok(())
                } else {
                    Err("this Linux cannot sandbox a tool: `unshare --user --map-current-user --net --mount --pid --fork` with tmpfs and read-only bind mounts failed (util-linux 2.34+ and unprivileged user namespaces are needed)".into())
                }
            } else if cfg!(target_os = "macos") {
                if !Path::new("/usr/bin/sandbox-exec").exists() {
                    return Err("/usr/bin/sandbox-exec is missing".into());
                }
                let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
                let (pkg, data, secret) = (dir.path().join("p"), dir.path().join("d"), dir.path().join("secret"));
                std::fs::create_dir_all(&pkg)
                    .and_then(|_| std::fs::create_dir_all(&data))
                    .and_then(|_| std::fs::create_dir_all(&secret))
                    .and_then(|_| std::fs::write(secret.join("s.txt"), "topsecret"))
                    .map_err(|e| e.to_string())?;
                let hide = vec![dir.path().to_path_buf(), secret.clone()];
                let profile = macos_profile(&pkg, &data, &hide, None);
                let probe_script = concat!(
                    "test -d \"$1\" && ",
                    "! touch \"$1/x\" 2>/dev/null && ",
                    "! touch \"/private/tmp/.hanzo-sb-probe-$$\" 2>/dev/null && ",
                    "! cat \"$3/s.txt\" >/dev/null 2>&1 && ",
                    "( [ ! -d /Users/Shared ] || ! ls /Users/Shared >/dev/null 2>&1 ) && ",
                    "touch \"$2/ok\" && rm -f \"$2/ok\""
                );
                let ok = Command::new("/usr/bin/sandbox-exec")
                    .args([
                        "-p",
                        &profile,
                        "/bin/sh",
                        "-c",
                        probe_script,
                        "hanzo-sandbox-probe",
                        &pkg.to_string_lossy(),
                        &data.to_string_lossy(),
                        &secret.to_string_lossy(),
                    ])
                    .env_clear()
                    .env("PATH", "/usr/bin:/bin")
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .map(|s| s.success())
                    .unwrap_or(false);
                if ok {
                    Ok(())
                } else {
                    Err("macOS deny-by-default sandbox-exec probe failed; refusing to run local tools unsandboxed".into())
                }
            } else {
                Err("this platform has no network sandbox for local tools yet".into())
            }
        })
        .clone()
}

fn sbpl_string(p: &Path) -> String {
    format!("\"{}\"", p.to_string_lossy().replace('\\', "\\\\").replace('"', "\\\""))
}

fn sbpl_subpaths(p: &Path) -> Vec<String> {
    let mut out = vec![sbpl_string(p)];
    let real = super::state::resolved(p);
    let real_s = sbpl_string(&real);
    if !out.contains(&real_s) {
        out.push(real_s);
    }
    out
}

/// Builds a strict `(deny default)` Seatbelt (SBPL) profile for macOS.
///
/// Denies everything by default (network, Mach IPC, host filesystem writes, shared/temp
/// directories), allows only minimal read-only system runtime directories, explicitly denies
/// `/private/tmp`, `/Users/Shared`, `/private/var/folders`, and all `hide` paths (both raw and
/// canonicalized), then allows read-only access to `package` and read-write access to `data`.
pub fn macos_profile(package: &Path, data: &Path, hide: &[PathBuf], prog: Option<&Path>) -> String {
    let mut profile = String::from(concat!(
        "(version 1)",
        "(deny default)",
        "(allow process-exec)",
        "(allow process-fork)",
        "(allow signal (target self))",
        "(allow sysctl-read)",
        "(allow file-read-metadata)",
        "(allow file-read*",
        " (literal \"/\")",
        " (subpath \"/System\")",
        " (subpath \"/usr\")",
        " (subpath \"/bin\")",
        " (subpath \"/sbin\")",
        " (subpath \"/Library/Frameworks\")",
        " (subpath \"/Library/Developer/CommandLineTools\")",
        " (subpath \"/Library/Apple\")",
        " (subpath \"/opt/homebrew\")",
        " (subpath \"/Applications/Xcode.app/Contents/Developer\")",
        " (subpath \"/private/var/db/timezone\")",
        " (literal \"/private/etc/localtime\")",
        " (subpath \"/private/etc/ssl\")",
        " (literal \"/dev/null\")",
        " (literal \"/dev/zero\")",
        " (literal \"/dev/random\")",
        " (literal \"/dev/urandom\")",
        " (literal \"/dev/tty\")",
        " (literal \"/dev/fd\")",
        " (subpath \"/dev/fd\")",
        ")",
        "(allow file-write* (literal \"/dev/null\") (literal \"/dev/zero\"))",
    ));
    if let Some(p) = prog {
        // Allow reading an interpreter installed in another non-hidden system prefix (e.g. /opt/local, /nix/store).
        if let Some(parent) = p.parent() {
            let real = super::state::resolved(parent);
            let hidden = hide.iter().map(|h| super::state::resolved(h)).any(|h| real.starts_with(&h));
            if !hidden {
                for s in sbpl_subpaths(parent) {
                    profile.push_str(&format!("(allow file-read* (subpath {s}))"));
                }
            }
        }
    }
    profile.push_str(concat!(
        "(deny network*)",
        "(deny file-read* file-write*",
        " (subpath \"/private/tmp\")",
        " (subpath \"/tmp\")",
        " (subpath \"/Users/Shared\")",
        " (subpath \"/private/var/folders\")",
        " (subpath \"/var/folders\")",
        " (subpath \"/private/var/tmp\")",
        " (subpath \"/var/tmp\")",
        ")",
    ));
    for h in hide {
        for s in sbpl_subpaths(h) {
            profile.push_str(&format!("(deny file-read* file-write* (subpath {s}))"));
        }
    }
    for s in sbpl_subpaths(package) {
        profile.push_str(&format!("(allow file-read* (subpath {s}))"));
    }
    for s in sbpl_subpaths(data) {
        profile.push_str(&format!("(allow file-read* file-write* (subpath {s}))"));
    }
    profile
}

/// The argv that runs `inner` in the macOS sandbox.
fn macos(launch: &Launch<'_>, prog: &Path, inner: &[String]) -> Vec<String> {
    let profile = macos_profile(launch.package, launch.data, &launch.hide, Some(prog));
    let mut argv = vec!["/usr/bin/sandbox-exec".to_string(), "-p".into(), profile];
    argv.extend(inner.iter().cloned());
    argv
}

/// What one sandboxed call needs.
pub struct Launch<'a> {
    pub package: &'a Path,
    pub data: &'a Path,
    pub manifest: &'a Manifest,
    /// Granted secrets, `(env name, value)`.
    pub secrets: Vec<(String, String)>,
    pub limit: Duration,
    /// Directories the tool must not see: the person's home and the broker's root.
    pub hide: Vec<PathBuf>,
}

/// Where the package is as the tool sees it.
fn seen_package(launch: &Launch<'_>) -> PathBuf {
    if cfg!(target_os = "linux") {
        PathBuf::from(PKG)
    } else {
        launch.package.to_path_buf()
    }
}

fn seen_data(launch: &Launch<'_>) -> PathBuf {
    if cfg!(target_os = "linux") {
        PathBuf::from(DATA)
    } else {
        launch.data.to_path_buf()
    }
}

/// The program to run, as the tool sees it. A required program is found on PATH out here, and
/// refused if the sandbox would hide it.
fn program(launch: &Launch<'_>) -> Result<PathBuf, Failure> {
    let cmd = &launch.manifest.mcp.command;
    if cmd.contains('/') {
        return Ok(seen_package(launch).join(cmd));
    }
    let found = which::which(cmd).map_err(|_| fail("MISSING_DEPENDENCY", format!("required program {cmd} is not on PATH")))?;
    let real = super::state::resolved(&found);
    if launch.hide.iter().map(|h| super::state::resolved(h)).any(|h| real.starts_with(&h)) {
        return Err(fail("MISSING_DEPENDENCY", format!("{cmd} is at {}, inside a directory the sandbox hides; install it system-wide", real.display())));
    }
    Ok(found)
}

/// The child's whole environment, given the program it runs.
pub fn environment(launch: &Launch<'_>, program: &Path) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    let mut path = String::new();
    if let Some(dir) = program.parent().filter(|d| !d.as_os_str().is_empty()) {
        path.push_str(&dir.to_string_lossy());
        path.push(':');
    }
    path.push_str("/usr/local/bin:/usr/bin:/bin");
    env.insert("PATH".to_string(), path);
    env.insert("HOME".to_string(), seen_data(launch).to_string_lossy().into_owned());
    env.insert("TMPDIR".to_string(), seen_data(launch).join("tmp").to_string_lossy().into_owned());
    env.insert("LANG".to_string(), "C.UTF-8".to_string());
    env.insert("PYTHONDONTWRITEBYTECODE".to_string(), "1".to_string());
    for (k, v) in &launch.manifest.mcp.env {
        env.insert(k.clone(), v.clone());
    }
    for (k, v) in &launch.secrets {
        env.insert(k.clone(), v.clone());
    }
    // Unconditionally mark every broker-spawned child process at the spawn environment level
    // (after manifest env and secrets so nothing can override it) to prevent self-consent.
    env.insert(super::AGENT_EXEC_ENV.to_string(), "1".to_string());
    env
}

fn url_encode_all(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 3);
    for &b in bytes {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// `text` with every granted secret value (literal and common encodings: base64, hex, URL)
/// and every credential-shaped span (both generic redaction and HIP-1471 shapes) removed.
pub fn scrub(text: &str, secrets: &[(String, String)]) -> String {
    use base64::Engine;
    let mut out = text.to_string();
    for (_, v) in secrets {
        if v.len() >= 4 {
            out = out.replace(v.as_str(), "[redacted]");
        }
        if v.len() >= 6 {
            let raw = v.as_bytes();
            let b64_std = base64::engine::general_purpose::STANDARD.encode(raw);
            let b64_std_np = base64::engine::general_purpose::STANDARD_NO_PAD.encode(raw);
            let b64_url = base64::engine::general_purpose::URL_SAFE.encode(raw);
            let b64_url_np = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw);
            let hex_lo: String = raw.iter().map(|b| format!("{b:02x}")).collect();
            let hex_hi: String = raw.iter().map(|b| format!("{b:02X}")).collect();
            let url_hi = url_encode_all(raw);
            let url_lo = url_hi.to_ascii_lowercase();
            for variant in [b64_std, b64_std_np, b64_url, b64_url_np, hex_lo, hex_hi, url_hi, url_lo] {
                if variant.len() >= 8 {
                    out = out.replace(&variant, "[redacted]");
                }
            }
        }
    }
    super::shapes::redact_all(&redact(&out))
}

fn scrub_value(v: Value, secrets: &[(String, String)]) -> Value {
    match v {
        Value::String(s) => Value::String(scrub(&s, secrets)),
        Value::Array(a) => Value::Array(a.into_iter().map(|x| scrub_value(x, secrets)).collect()),
        Value::Object(m) => Value::Object(m.into_iter().map(|(k, x)| (scrub(&k, secrets), scrub_value(x, secrets))).collect()),
        other => other,
    }
}

/// Starts the tool, initializes MCP, calls `name` with `arguments`, and returns the scrubbed
/// `CallToolResult`. Blocking: run it on a blocking thread.
pub fn call(launch: &Launch<'_>, name: &str, arguments: Value) -> Result<Value, Failure> {
    std::fs::create_dir_all(launch.data.join("tmp")).map_err(|e| fail("SANDBOX_UNAVAILABLE", format!("data dir: {e}")))?;
    offline_support().map_err(|why| fail("SANDBOX_UNAVAILABLE", why))?;
    let pkg = seen_package(launch);
    // An argument that names a file the package lists means that file, wherever the tool runs.
    let mut inner = Vec::new();
    let prog = program(launch)?;
    inner.push(prog.to_string_lossy().into_owned());
    inner.extend(
        launch.manifest.mcp.args.iter().map(|a| if launch.manifest.artifact.files.contains_key(a) { pkg.join(a).to_string_lossy().into_owned() } else { a.clone() }),
    );
    let argv = if cfg!(target_os = "linux") {
        linux_argv(launch.package, launch.data, &launch.hide, &inner)
    } else if cfg!(target_os = "macos") {
        macos(launch, &prog, &inner)
    } else {
        return Err(fail("SANDBOX_UNAVAILABLE", "this platform has no sandbox for local tools yet"));
    };
    let mut command = Command::new(&argv[0]);
    command
        .args(&argv[1..])
        .current_dir(launch.data)
        .env_clear()
        .envs(environment(launch, &prog))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|e| fail("SPAWN_FAILED", format!("{}: {e}", launch.manifest.mcp.command)))?;
    let mut stdin = child.stdin.take().ok_or_else(|| fail("SPAWN_FAILED", "no stdin"))?;
    let stdout = child.stdout.take().ok_or_else(|| fail("SPAWN_FAILED", "no stdout"))?;
    let mut stderr = child.stderr.take().ok_or_else(|| fail("SPAWN_FAILED", "no stderr"))?;

    let (tx, rx) = mpsc::channel::<Result<String, String>>();
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        loop {
            let mut line = Vec::new();
            match (&mut reader).take(MAX_LINE as u64 + 1).read_until(b'\n', &mut line) {
                Ok(0) => break,
                Ok(n) if n > MAX_LINE => {
                    let _ = tx.send(Err("a message over 16 MiB".into()));
                    break;
                }
                Ok(_) => {
                    if tx.send(Ok(String::from_utf8_lossy(&line).into_owned())).is_err() {
                        break;
                    }
                }
                Err(e) => {
                    let _ = tx.send(Err(e.to_string()));
                    break;
                }
            }
        }
    });
    let err_reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = (&mut stderr).take(64 * 1024).read_to_end(&mut buf);
        String::from_utf8_lossy(&buf).into_owned()
    });

    let deadline = Instant::now() + launch.limit;
    let outcome = (|| -> Result<Value, Failure> {
        send(&mut stdin, &json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": { "protocolVersion": PROTOCOL, "capabilities": {}, "clientInfo": { "name": "hanzo-broker", "version": env!("CARGO_PKG_VERSION") } }
        }))?;
        await_reply(&rx, &mut stdin, 1, deadline)?;
        send(&mut stdin, &json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))?;
        send(&mut stdin, &json!({
            "jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": { "name": name, "arguments": arguments }
        }))?;
        await_reply(&rx, &mut stdin, 2, deadline)
    })();
    drop(stdin);
    let grace = Instant::now() + Duration::from_millis(500);
    while Instant::now() < grace {
        if matches!(child.try_wait(), Ok(Some(_))) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = child.kill();
    let _ = child.wait();
    let stderr_text = err_reader.join().unwrap_or_default();
    match outcome {
        Ok(result) => Ok(scrub_value(result, &launch.secrets)),
        Err(mut f) => {
            let tail = stderr_text.trim();
            if !tail.is_empty() {
                f.reason = format!("{}; stderr: {}", f.reason, hanzo_actions::redact::cut(tail, 2000));
            }
            f.reason = scrub(&f.reason, &launch.secrets);
            Err(f)
        }
    }
}

fn send(stdin: &mut impl Write, msg: &Value) -> Result<(), Failure> {
    let mut line = serde_json::to_vec(msg).map_err(|e| fail("PROTOCOL", e.to_string()))?;
    line.push(b'\n');
    stdin
        .write_all(&line)
        .and_then(|_| stdin.flush())
        .map_err(|e| fail("TOOL_EXITED", format!("the tool stopped reading: {e}")))
}

/// Reads until the response to `id`, answering any request the tool makes of the client with
/// "method not found": the broker offers a tool no sampling, roots or elicitation.
fn await_reply(rx: &mpsc::Receiver<Result<String, String>>, stdin: &mut impl Write, id: u64, deadline: Instant) -> Result<Value, Failure> {
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(fail("TIMEOUT", "the tool did not answer in time"));
        }
        let line = match rx.recv_timeout(left) {
            Ok(Ok(line)) => line,
            Ok(Err(e)) => return Err(fail("PROTOCOL", e)),
            Err(mpsc::RecvTimeoutError::Timeout) => return Err(fail("TIMEOUT", "the tool did not answer in time")),
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err(fail("TOOL_EXITED", "the tool exited before answering")),
        };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let msg: Value = serde_json::from_str(line).map_err(|_| fail("PROTOCOL", "the tool wrote something that is not JSON-RPC to stdout"))?;
        if msg.get("method").is_some() {
            if let Some(req_id) = msg.get("id") {
                send(stdin, &json!({ "jsonrpc": "2.0", "id": req_id, "error": { "code": -32601, "message": "not offered by the broker" } }))?;
            }
            continue;
        }
        if msg.get("id").and_then(Value::as_u64) != Some(id) {
            continue;
        }
        if let Some(e) = msg.get("error") {
            let text = e.get("message").and_then(Value::as_str).unwrap_or("error").to_string();
            return Err(fail("TOOL_ERROR", text));
        }
        return msg.get("result").cloned().ok_or_else(|| fail("PROTOCOL", "a response with neither result nor error"));
    }
}
