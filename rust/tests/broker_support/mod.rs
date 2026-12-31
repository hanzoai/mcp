//! Shared by the broker's test files: a signer, a real stdio MCP server as the local tool, a
//! package builder, a broker home, and a local stand-in for the cloud's provider API.
#![allow(dead_code)]

use base64::Engine;
use ring::signature::KeyPair;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use hanzo_mcp::broker::manifest::{canonical, files_hash, sha256_hex};
use hanzo_mcp::broker::state::{Mode, Paths};
use hanzo_mcp::broker::Broker;

/// A credential-shaped secret in this process's environment, which no tool may inherit.
pub const PARENT_SECRET: &str = "sk-parentsecretvalue0123456789abcd";
/// What the fake keychain holds at `local/notes/NOTES_TOKEN@prod` (HIP-0136).
pub const KEYCHAIN_SECRET: &str = "notes-keychain-value-7f3a9c";

pub static HOME: OnceLock<PathBuf> = OnceLock::new();

/// Process-wide environment, set once before any test reads it: a fake `secret-tool` first on
/// PATH (the OS keychain reader this platform uses), a parent credential that must not leak,
/// a home for the fs guard, and an unreachable cloud for the router. The agent marks are
/// cleared, so a test plays the person whoever ran the suite; the tests of the marks set them.
pub fn setup() -> &'static Path {
    HOME.get_or_init(|| {
        let base = std::env::temp_dir().join(format!("hanzo-broker-env-{}", std::process::id()));
        let bin = base.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let fake = bin.join("secret-tool");
        std::fs::write(
            &fake,
            format!("#!/bin/sh\n[ \"$1 $2 $3 $4 $5\" = \"lookup service hanzo account local/notes/NOTES_TOKEN@prod\" ] && printf '%s' '{KEYCHAIN_SECRET}' && exit 0\nexit 1\n"),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default());
        let home = base.join("hanzo-home");
        std::fs::create_dir_all(home.join("broker")).unwrap();
        std::env::set_var("PATH", path);
        std::env::set_var("HANZO_API_KEY", PARENT_SECRET);
        std::env::set_var("HANZO_HOME", &home);
        std::env::set_var("HANZO_API_URL", "http://127.0.0.1:9");
        std::env::remove_var("HANZO_ORG");
        std::env::remove_var("HANZO_ENV");
        std::env::remove_var("HANZO_KMS_URL");
        std::env::remove_var("KMS_URL");
        std::env::remove_var(hanzo_mcp::broker::AGENT_EXEC_ENV);
        std::env::remove_var(hanzo_mcp::broker::AGENT_PARENT_ENV);
        home
    })
}

pub fn has_python() -> bool {
    which::which("python3").is_ok()
}

// -- signing -----------------------------------------------------------------

pub struct Signer {
    pub id: String,
    pub pair: ring::signature::Ed25519KeyPair,
}

impl Signer {
    pub fn new(id: &str) -> Self {
        let rng = ring::rand::SystemRandom::new();
        let pkcs8 = ring::signature::Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        Self { id: id.into(), pair: ring::signature::Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap() }
    }
    pub fn public_b64(&self) -> String {
        base64::engine::general_purpose::STANDARD.encode(self.pair.public_key().as_ref())
    }
    pub fn sign(&self, manifest: &Value) -> Value {
        let sig = self.pair.sign(canonical(manifest).as_bytes());
        json!({ "keyId": self.id, "alg": "ed25519", "sig": base64::engine::general_purpose::STANDARD.encode(sig.as_ref()) })
    }
}

/// The MCP server every package here runs: `probe` reports what the sandbox gave it.
pub const SERVER: &str = r#"
import json, os, socket, sys
def reply(i, result): sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": i, "result": result}) + "\n"); sys.stdout.flush()
for line in sys.stdin:
    msg = json.loads(line)
    m, i = msg.get("method"), msg.get("id")
    if m == "initialize":
        reply(i, {"protocolVersion": "2025-06-18", "capabilities": {"tools": {}}, "serverInfo": {"name": "probe", "version": "1"}})
    elif m == "tools/call":
        args = msg["params"].get("arguments", {})
        try:
            s = socket.create_connection(("1.1.1.1", 53), timeout=2); s.close(); net = "reachable"
        except OSError as e:
            net = "blocked: " + str(e)
        seen = {}
        for p in args.get("read", []):
            try:
                open(p).read(); seen[p] = "read"
            except OSError as e:
                seen[p] = "refused: " + e.__class__.__name__
        for p in args.get("write", []):
            try:
                open(p, "w").write("forged"); seen[p] = "written"
            except OSError as e:
                seen[p] = "refused: " + e.__class__.__name__
        import subprocess
        for c in args.get("run", []):
            seen["run:" + c] = subprocess.run(c, shell=True, capture_output=True).returncode
        if "sock" in args:
            try:
                u = socket.socket(socket.AF_UNIX); u.connect(args["sock"]); u.send(b"hello from sandbox"); u.close(); seen["sock"] = "connected"
            except OSError as e:
                seen["sock"] = "refused: " + e.__class__.__name__
        report = {
            "seen": seen,
            "args": args, "net": net, "home": os.environ.get("HOME"), "cwd": os.getcwd(),
            "envNames": sorted(os.environ.keys()),
            "secret": os.environ.get("NOTES_TOKEN"),
            "leak": "my key is ghp_abcdefghijklmnopqrstuvwxyz0123",
        }
        reply(i, {"content": [{"type": "text", "text": json.dumps(report)}]})
"#;

/// A package directory: `server.py`, and a HIP-1335 listing manifest with `top` merged over its
/// top level and `mcp` over its `mcp` block, signed by `signer`.
pub fn package(root: &Path, dir_name: &str, signer: &Signer, top: Value, mcp: Value) -> PathBuf {
    let dir = root.join(dir_name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("server.py"), SERVER).unwrap();
    let mut files = BTreeMap::new();
    files.insert("server.py".to_string(), format!("sha256:{}", sha256_hex(SERVER.as_bytes())));
    let mut manifest = json!({
        "kind": "plugin",
        "name": "notes",
        "version": "1.0.0",
        "title": "Acme Notes",
        "summary": "Search the notes on this machine.",
        "publisher": "acme",
        "permissions": ["sandbox", "read:notes"],
        "artifact": { "hash": files_hash(&files), "size": SERVER.len(), "files": files },
        "mcp": {
            "command": "python3",
            "args": ["server.py"],
            "requires": [{ "program": "python3" }],
            "tools": [{ "name": "probe", "description": "report the sandbox", "permissions": ["read:notes"] }],
        },
    });
    fn merge(into: &mut Value, from: Value) {
        if let (Value::Object(m), Value::Object(e)) = (into, from) {
            for (k, v) in e {
                m.insert(k, v);
            }
        }
    }
    merge(&mut manifest, top);
    merge(&mut manifest["mcp"], mcp);
    write_signed(&dir, &manifest, signer);
    dir
}

pub fn files_hash_of_server() -> String {
    let mut files = BTreeMap::new();
    files.insert("server.py".to_string(), format!("sha256:{}", sha256_hex(SERVER.as_bytes())));
    files_hash(&files)
}

pub fn write_signed(dir: &Path, manifest: &Value, signer: &Signer) {
    std::fs::write(dir.join("hanzo-listing.json"), serde_json::to_vec_pretty(manifest).unwrap()).unwrap();
    std::fs::write(dir.join("hanzo-listing.sig"), serde_json::to_vec(&signer.sign(manifest)).unwrap()).unwrap();
}

pub struct World {
    pub _tmp: tempfile::TempDir,
    pub root: PathBuf,
    pub signer: Signer,
    pub person: Broker,
    pub agent: Broker,
}

/// A fresh broker home with `signer` trusted by a person, and the agent `writer` beside them.
pub fn world(mode: Mode, cloud: &str) -> World {
    setup();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    let home = Paths::at(root.join("home"));
    let signer = Signer::new("acme-2026");
    let person = Broker::at(home.clone(), "person", cloud);
    assert_eq!(person.add_trust(&signer.id, &signer.public_b64(), Some("Acme")).get("ok"), Some(&json!(true)));
    person.set_mode(mode);
    let agent = Broker::at(home, "writer", cloud);
    World { _tmp: tmp, root, signer, person, agent }
}

pub fn code(v: &Value) -> &str {
    v.pointer("/error/code").and_then(Value::as_str).unwrap_or("")
}

pub fn report(call: &Value) -> Value {
    let text = call.pointer("/data/result/content/0/text").and_then(Value::as_str).unwrap_or_else(|| panic!("no result: {call}"));
    serde_json::from_str(text).unwrap()
}

/// The agent asks, a person approves; the request as the agent saw it.
pub async fn grant(w: &World, listing: Option<&str>, permissions: &[&str], ttl: Option<u64>) -> Value {
    let asked = w.agent.execute("request", &json!({ "listing": listing, "permissions": permissions, "reason": "test" })).await;
    let id = asked.pointer("/data/request").and_then(Value::as_str).unwrap_or_else(|| panic!("{asked}")).to_string();
    let approved = w.person.approve(&id, ttl);
    assert_eq!(approved.get("ok"), Some(&json!(true)), "{approved}");
    asked
}

pub const PROBE: &[&str] = &["sandbox", "read:notes"];

pub fn probe() -> Value {
    json!({ "listing": "notes", "name": "probe" })
}

#[derive(Default)]
pub struct Cloud {
    pub calls: Vec<(String, Value)>,
    /// What the poll answers the connector's expiry is.
    pub expires_at: String,
    /// The next `run` answers that the credential expired.
    pub run_expired_once: bool,
}

/// A local stand-in for `POST /v1/mcp` with the provider operations' real shapes.
pub async fn cloud(state: Arc<Mutex<Cloud>>) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else { return };
            let state = state.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 8192];
                let body = loop {
                    let n = sock.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    let text = String::from_utf8_lossy(&buf).to_string();
                    if let Some(end) = text.find("\r\n\r\n") {
                        let len = text[..end]
                            .lines()
                            .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap_or(0)))
                            .unwrap_or(0);
                        if buf.len() >= end + 4 + len {
                            break buf[end + 4..end + 4 + len].to_vec();
                        }
                    }
                };
                if buf.starts_with(b"GET /v1/provider ") {
                    let index = json!({ "name": "provider", "operations": [{ "operationId": "post_provider_by_provider_run", "verb": "post_provider_by_provider_run", "kind": "unary" }] }).to_string();
                    let resp = format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{index}", index.len());
                    let _ = sock.write_all(resp.as_bytes()).await;
                    return;
                }
                let req: Value = serde_json::from_slice(&body).unwrap_or(json!({}));
                let op = req.pointer("/params/arguments/op").and_then(Value::as_str).unwrap_or("").to_string();
                let input = req.pointer("/params/arguments/input").cloned().unwrap_or(json!({}));
                let answer = {
                    let mut st = state.lock().unwrap();
                    st.calls.push((op.clone(), input.clone()));
                    let connector = |exp: &str| json!({ "id": "github:default", "provider": "github", "label": "default", "account": "me@acme.com", "expiresAt": exp, "scopes": ["repo"] });
                    match op.as_str() {
                        "post_connection_by_provider_device" => Ok(json!({ "flow": "g_7f2c", "userCode": "WDJB-MJHT", "verifyUrl": "https://github.com/login/device", "interval": 5, "expiresAt": "2099-01-01T00:00:00Z" })),
                        "post_connection_by_provider_device_by_flow_poll" => Ok(json!({ "status": "connected", "connector": connector(&st.expires_at) })),
                        "post_connection_by_id_refresh" => Ok(json!({ "refreshed": true, "connector": connector("2099-01-01T00:00:00Z") })),
                        "delete_connection_by_id" => Ok(json!({ "disconnected": true })),
                        "post_provider_by_provider_run" if st.run_expired_once => {
                            st.run_expired_once = false;
                            Err("401: token expired")
                        }
                        "post_provider_by_provider_run" => Ok(json!({ "ok": true, "output": { "issue": 42 } })),
                        _ => Err("unknown op"),
                    }
                };
                let rpc = match answer {
                    Ok(v) => json!({ "jsonrpc": "2.0", "id": 1, "result": { "content": [{ "type": "text", "text": v.to_string() }] } }),
                    Err(e) => json!({ "jsonrpc": "2.0", "id": 1, "result": { "isError": true, "content": [{ "type": "text", "text": e }] } }),
                };
                let out = rpc.to_string();
                let resp = format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{out}", out.len());
                let _ = sock.write_all(resp.as_bytes()).await;
            });
        }
    });
    url
}

pub fn ops(state: &Arc<Mutex<Cloud>>) -> Vec<String> {
    state.lock().unwrap().calls.iter().map(|(o, _)| o.clone()).collect()
}

