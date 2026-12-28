//! Hanzo API client — the shared conduit to the live api.hanzo.ai backend.
//!
//! One value owns credentials, base URL, and the HTTP client so every
//! cloud-backed tool composes over the same seam (HIP-0300).
//!
//! Auth, in this order: the runner-owned `HANZO_API_KEY_FILE`, if configured;
//! otherwise a bearer key from `HANZO_API_KEY` (explicit);
//! else the person's `hanzo` login, the short-lived token `hanzo auth token`
//! prints. The CLI owns the credential store, its refresh and its refresh lock;
//! this module holds no token, so a sign-out anywhere is a sign-out here on the
//! very next request, and concurrent requests on an expired login are one
//! refresh in the CLI. So a desktop app that starts `hanzo-mcp` with no
//! environment of its own reaches Kai and Enso as the signed-in person.
//!
//! A login that is not signed in, and a 401, are the person being signed out:
//! [`SIGNED_OUT_TEXT`], never the status code or the server's body.
//!
//! A login holds several identities. The CLI's active one answers by default;
//! naming one (`as` on a call, `use` for this process) asks the CLI for that
//! identity's token (`hanzo auth token --as`), whatever key is set. Base URL:
//! `HANZO_API_BASE`, else `https://api.hanzo.ai`.

use anyhow::{anyhow, Result};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

/// Process-wide pooled HTTP/2 + TLS client reference, lazily initialized on first network use.
pub(crate) fn shared_http_client_ref() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(Duration::from_secs(120))
            .user_agent(concat!("hanzo-mcp/", env!("CARGO_PKG_VERSION")))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    })
}

/// Process-wide pooled HTTP/2 + TLS client shared across `HanzoApi`, `ZapClient`,
/// and cloud-backed MCP tools (eliminating per-call TCP+TLS handshake churn).
pub fn shared_http_client() -> reqwest::Client {
    shared_http_client_ref().clone()
}

// Hold the exact initialization result. Assigned run payloads can only use
// a client that successfully installed the no-redirect policy.
fn private_client_pool() -> &'static std::result::Result<reqwest::Client, reqwest::Error> {
    static CLIENT: OnceLock<std::result::Result<reqwest::Client, reqwest::Error>> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(120))
            .user_agent(concat!("hanzo-mcp/", env!("CARGO_PKG_VERSION")))
            .build()
    })
}

/// Reuse the existing shared private client and preserve legacy initialization behavior.
pub fn shared_no_redirect_client() -> reqwest::Client {
    static FALLBACK: OnceLock<reqwest::Client> = OnceLock::new();
    private_client_pool()
        .as_ref()
        .unwrap_or_else(|_| FALLBACK.get_or_init(reqwest::Client::new))
        .clone()
}

fn assignment_post(method: &reqwest::Method, path: &str, body: Option<&Value>) -> bool {
    method == reqwest::Method::POST
        && path == "/v1/research/runs"
        && body
            .and_then(|v| v.get("runs"))
            .and_then(Value::as_array)
            .is_some_and(|rows| rows.iter().any(|r| r.get("assignment").is_some()))
}

/// Default base URL for the Hanzo cloud API.
pub const DEFAULT_BASE_URL: &str = "https://api.hanzo.ai";

/// What every cloud-backed tool says when no key resolved — one sentence in one
/// place, so the shapes cannot drift apart tool by tool.
///
/// Cloud admits two: `pk-` is the publishable key you may ship in a browser
/// bundle, `sk-` is the one you may not. `APIKeyPrefixes` in cloud's
/// `auth_identity.go` is the authority; anything else resolves to no principal.
pub const NO_KEY: &str = "signed out — sign in: run `hanzo auth login` or set HANZO_API_KEY (pk-/sk-)";

/// What a 401, or a login that is not signed in, is shown as: `signed out — sign in`,
/// then the one action that signs in.
pub const SIGNED_OUT_TEXT: &str = "signed out — sign in: run `hanzo auth login`";

/// A request answered 401.
#[derive(Debug)]
pub struct SignedOut;

impl std::fmt::Display for SignedOut {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(SIGNED_OUT_TEXT)
    }
}

impl std::error::Error for SignedOut {}

/// What a call says when it names a login and there is no `hanzo` CLI to ask.
const NO_CLI: &str = "no `hanzo` CLI beside this binary or at ~/.local/bin/hanzo: install it from hanzo.sh";

/// The identity this process acts as, chosen with `auth use`. One per process,
/// whatever tool asks: every `HanzoApi` reads it.
static USING: Mutex<Option<String>> = Mutex::new(None);

/// Held by a test that sets the identity above, or reads a credential through it: tests share the process.
#[cfg(test)]
pub(crate) static TURNS: Mutex<()> = Mutex::new(());

/// The identity this process was told to act as, if any.
pub fn using() -> Option<String> {
    USING.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Act as `identity` in this process (`None`: back to the CLI's active one).
pub fn set_using(identity: Option<String>) {
    *USING.lock().unwrap_or_else(|e| e.into_inner()) = identity;
}

/// Whether `s` names an identity: an owner or `owner/name`, as the CLI spells
/// them. It reaches argv, so it cannot begin with `-` or hold anything else.
pub fn identity_ok(s: &str) -> bool {
    let mut parts = s.split('/');
    let (owner, name) = (parts.next().unwrap_or_default(), parts.next());
    let word = |w: &str| {
        w.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
            && w.chars().all(|c| c.is_ascii_alphanumeric() || "._@+-".contains(c))
    };
    s.len() <= 128 && parts.next().is_none() && word(owner) && name.is_none_or(word)
}

/// Where a credential came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// `HANZO_API_KEY`.
    Env,
    /// The person's `hanzo` login.
    Login,
}

impl Source {
    pub fn name(self) -> &'static str {
        match self {
            Source::Env => "env",
            Source::Login => "login",
        }
    }
}

/// The bearer a request carries and how it was found.
#[derive(Clone, Debug)]
pub struct Credential {
    pub source: Source,
    pub token: String,
    /// The identity asked for by name (`as`, or `use` in this process).
    pub named: Option<String>,
}

/// Client for the Hanzo cloud API (code knowledge, web, vision).
#[derive(Clone)]
pub struct HanzoApi {
    base_url: String,
    /// `HANZO_API_KEY`.
    env_key: Option<String>,
    /// Cloud runner credential, atomically replaced on renewal.
    key_file: Option<PathBuf>,
    /// The `hanzo` CLI whose login answers.
    login: Option<PathBuf>,
}

fn current_exe_dir() -> Option<&'static Path> {
    static DIR: OnceLock<Option<PathBuf>> = OnceLock::new();
    DIR.get_or_init(|| {
        std::env::current_exe()
            .ok()
            .and_then(|e| e.canonicalize().ok().or(Some(e)))
            .and_then(|e| e.parent().map(Path::to_path_buf))
    })
    .as_deref()
}

impl HanzoApi {
    /// Build a client from the environment: `HANZO_API_BASE` / `HANZO_API_URL` /
    /// `HANZO_CLOUD_API`, `HANZO_API_KEY` / `HANZO_USER_KEY` / `API_KEY` / `HANZO_TOKEN`,
    /// the `hanzo` CLI beside this binary, and the default base URL
    /// (`https://api.hanzo.ai`).
    pub fn from_env() -> Self {
        let base_url = env_base_url(|k| std::env::var(k).ok());
        let env_key = env_api_key(|k| std::env::var(k).ok());
        let mut api = Self::with(base_url, env_key, dirs::home_dir().as_deref(), current_exe_dir());
        api.key_file = std::env::var_os("HANZO_API_KEY_FILE").map(PathBuf::from);
        api
    }

    /// The same, from what `from_env` reads: the environment's key, the home
    /// directory and the directory of this binary.
    pub(crate) fn with(base_url: String, env_key: Option<String>, home: Option<&Path>, beside: Option<&Path>) -> Self {
        Self { base_url, env_key, key_file: None, login: hanzo_cli(beside, home) }
    }

    #[inline]
    fn client(&self) -> &'static reqwest::Client {
        shared_http_client_ref()
    }

    /// Process-wide shared native binary `/v1/zap` client bound to this API base.
    pub fn zap(&self) -> Arc<crate::zap::ZapClient> {
        crate::zap::ZapClient::shared(&self.base_url)
    }

    /// Call local `hanzod` (or a configured Pure-PQ ZAP endpoint) for node/chain/mine/validate
    /// operations:
    /// 1. Explicit `HANZO_ZAP_ENDPOINT` / `HANZO_ZAP_URL` via native ZAP-HTTP (loopback TCP or TLS 1.3 Pure-PQ).
    /// 2. Local `hanzod.zap.sock` over Unix domain ZAP-HTTP (zero HTTP overhead).
    /// 3. Clean fallback to local `hanzod` loopback HTTP (`HANZOD_HTTP_ADDR` / `127.0.0.1:3690`).
    pub async fn local_node_call(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        org: Option<&str>,
    ) -> Result<Value> {
        let token = self.key();
        if let Some(ep) = crate::zap::configured_zap_endpoint() {
            let (status, val) = crate::zap::send_endpoint_zap_http(
                &ep,
                method,
                path,
                token.as_deref(),
                org,
                body,
            )
            .await
            .map_err(|e| anyhow!("ZAP endpoint {ep} failed for {method} {path}: {e}"))?;
            if !(200..300).contains(&status) {
                return Err(anyhow!("hanzod ZAP refused {method} {path} ({status}): {val}"));
            }
            return Ok(val);
        }
        #[cfg(unix)]
        if let Some(sock) = crate::zap::hanzod_zap_socket() {
            if let Ok((status, val)) =
                crate::zap::send_local_zap_http(&sock, method, path, token.as_deref(), org, body)
                    .await
            {
                if !(200..300).contains(&status) {
                    return Err(anyhow!("hanzod ZAP refused {method} {path} ({status}): {val}"));
                }
                return Ok(val);
            }
        }
        let addr = std::env::var("HANZOD_HTTP_ADDR")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "127.0.0.1:3690".to_string());
        let url = format!("http://{addr}{path}");
        let req_method = reqwest::Method::from_bytes(method.as_bytes())
            .map_err(|e| anyhow!("invalid HTTP method {method}: {e}"))?;
        let mut req = self.client().request(req_method, &url);
        if let Some(tok) = token.as_deref().filter(|s| !s.is_empty()) {
            req = req.bearer_auth(tok);
        }
        if let Some(o) = org.filter(|s| !s.is_empty()) {
            req = req.header("X-Org-Id", o);
        }
        if let Some(b) = body {
            req = req.json(b);
        }
        let resp = req.send().await.map_err(|e| {
            anyhow!(
                "local hanzod unavailable (tried hanzod.zap.sock and {url}): {e}. Start it with `hanzo host start` or set HANZO_ZAP_ENDPOINT"
            )
        })?;
        let status = resp.status().as_u16();
        let text = resp.text().await?;
        let val = serde_json::from_str::<Value>(&text)
            .unwrap_or_else(|_| Value::String(text.trim().to_string()));
        if !(200..300).contains(&status) {
            return Err(anyhow!("hanzod refused {method} {path} ({status}): {val}"));
        }
        Ok(val)
    }

    /// The credential a request carries, with how it was found. `who` names a
    /// login identity for this call; without it the one `auth use` chose applies.
    /// A named identity is always the login's, whatever key is set: asking for it
    /// is the more specific word. Unnamed, the order is the env key, then the
    /// login's active identity.
    pub fn credential(&self, who: Option<&str>) -> Result<Credential, String> {
        self.resolve(using().as_deref(), who)
    }

    fn resolve(&self, using: Option<&str>, who: Option<&str>) -> Result<Credential, String> {
        fn named(s: Option<&str>) -> Option<&str> {
            s.map(str::trim).filter(|s| !s.is_empty())
        }
        if let Some(file) = &self.key_file {
            if named(who).or(named(using)).is_some() {
                return Err("run credential cannot select a different login identity".into());
            }
            let token = std::fs::read_to_string(file)
                .map_err(|_| "cannot read run credential file".to_string())?;
            let token = token.trim();
            if token.is_empty() {
                return Err("run credential file is empty".into());
            }
            return Ok(Credential { source: Source::Env, token: token.to_owned(), named: None });
        }
        if let Some(id) = named(who).or(named(using)) {
            if !identity_ok(id) {
                return Err(format!("{id:?} is not an identity: say an owner or owner/name"));
            }
            let cli = self.login.as_deref().ok_or(NO_CLI)?;
            let token = login_token(cli, Some(id)).map_err(signed_out_or)?;
            return Ok(Credential { source: Source::Login, token, named: Some(id.to_string()) });
        }
        if let Some(key) = &self.env_key {
            return Ok(Credential { source: Source::Env, token: key.clone(), named: None });
        }
        match self.login.as_deref().map(|cli| login_token(cli, None)) {
            Some(Ok(token)) => Ok(Credential { source: Source::Login, token, named: None }),
            Some(Err(why)) => Err(match signed_out_or(why) {
                said if said == SIGNED_OUT_TEXT => said,
                why => format!("{NO_KEY} ({why})"),
            }),
            None => Err(format!("{NO_KEY} ({NO_CLI})")),
        }
    }

    /// The credential a request carries: the key, else the login's current token.
    pub fn key(&self) -> Option<String> {
        self.credential(None).ok().map(|c| c.token)
    }

    /// The CLI's identities that hold a usable credential: the rows of
    /// `hanzo auth list --json` with `live: true`.
    pub fn identities(&self) -> Result<Vec<Value>, String> {
        let out = run_cli(self.login.as_deref().ok_or(NO_CLI)?, &["auth", "list", "--json"])?;
        let rows: Vec<Value> = serde_json::from_str(&out).map_err(|e| format!("`hanzo auth list --json` did not print JSON: {e}"))?;
        Ok(rows.into_iter().filter(|r| r["live"] == true).collect())
    }

    /// Make `identity` the CLI's active one, for every tool on this machine.
    pub fn switch(&self, identity: &str) -> Result<String, String> {
        if !identity_ok(identity) {
            return Err(format!("{identity:?} is not an identity: say an owner or owner/name"));
        }
        let cli = self.login.as_deref().ok_or(NO_CLI)?;
        run_cli(cli, &["auth", "switch", identity])
    }

    /// Whether an API key was resolved. Tools surface a clear error when false.
    pub fn has_key(&self) -> bool {
        self.key().is_some()
    }

    /// Resolve the current bearer token or return the explicit auth error for callers.
    /// When `HANZO_API_KEY_FILE` is configured, surfaces its exact fail-closed error
    /// rather than suggesting interactive login or env fallback.
    pub fn require_key(&self) -> Result<String, String> {
        match self.credential(None) {
            Ok(cred) => Ok(cred.token),
            Err(msg) if self.key_file.is_some() => Err(msg),
            Err(_) => Err(NO_KEY.to_string()),
        }
    }

    /// The resolved base URL (no trailing slash).
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// GET `path` with query params, returning the parsed JSON body.
    pub async fn get(&self, path: &str, query: &[(&str, String)]) -> Result<Value> {
        let mut req = self.client().get(join_url(&self.base_url, path));
        if !query.is_empty() {
            req = req.query(query);
        }
        let research_read = path.starts_with("/v1/research/");
        if research_read || path.starts_with("/v1/tracker/") {
            return Ok(self.checked_request(req, research_read).await?.body);
        }
        self.send(req).await
    }

    /// POST `path` with a JSON body, returning the parsed JSON body.
    pub async fn post(&self, path: &str, body: Value) -> Result<Value> {
        let req = self.client().post(join_url(&self.base_url, path)).json(&body);
        self.send(req).await
    }

    /// PATCH `path` with a JSON body, returning the parsed JSON body.
    pub async fn patch(&self, path: &str, body: Value) -> Result<Value> {
        let req = self.client().patch(join_url(&self.base_url, path)).json(&body);
        self.send(req).await
    }

    /// POST `path` with a JSON body over `text/event-stream`, returning the
    /// stream's decoded `data:` frames in order.
    ///
    /// The body arrives complete before it is decoded: a tool answers its caller
    /// once, so nothing downstream can consume a partial stream, and the whole
    /// response is exactly what [`frames`] already parses. An HTTP failure is an
    /// `Err` carrying the status and body — a stream that never started is not
    /// an empty stream.
    pub async fn events(&self, path: &str, body: Value) -> Result<Vec<Value>> {
        let req = self
            .client()
            .post(join_url(&self.base_url, path))
            .header(reqwest::header::ACCEPT, "text/event-stream")
            .json(&body);
        let resp = self.auth(req)?.send().await?;
        let status = resp.status();
        if status.as_u16() == 401 {
            return Err(SignedOut.into());
        }
        let text = resp.text().await?;
        if !status.is_success() {
            return Err(anyhow!("{} {}", status.as_u16(), text.trim()));
        }
        Ok(frames(&text))
    }

    /// Send one JSON request and hold the answer to its status. A non-2xx, or a
    /// 2xx whose `/v1` envelope says `status: "error"`, is an `Err` carrying the
    /// status and the server's own sentence, so a refusal (a 402, a 429 plan cap)
    /// can never read as an empty success. `headers` ride beside the bearer —
    /// Enso's routing bounds, for one — and the answer keeps the response headers
    /// a caller reads back, such as `X-Routed-Model`.
    pub async fn call(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<Value>,
        headers: &[(&str, String)],
    ) -> Result<Answer> {
        let research_read = method == reqwest::Method::GET && path.starts_with("/v1/research/");
        let client = if assignment_post(&method, path, body.as_ref()) {
            private_client_pool()
                .as_ref()
                .map_err(|_| anyhow!("Cannot register an assignment with redirects enabled"))?
        } else {
            self.client()
        };
        let mut req = client.request(method, join_url(&self.base_url, path));
        for (k, v) in headers {
            req = req.header(*k, v);
        }
        if let Some(b) = body {
            req = req.json(&b);
        }
        self.checked_request(req, research_read).await
    }

    async fn response(&self, req: reqwest::RequestBuilder, research_read: bool) -> Result<reqwest::Response> {
        let retry = if research_read { req.try_clone() } else { None };
        let mut resp = self.auth(req)?.send().await?;
        if resp.status().as_u16() == 503 && !resp.headers().contains_key("retry-after") {
            if let Some(next) = retry {
                drop(resp);
                tokio::time::sleep(Duration::from_millis(500)).await;
                resp = self.auth(next)?.send().await?;
            }
        }
        let status = resp.status().as_u16();
        if status == 401 {
            return Err(SignedOut.into());
        }
        Ok(resp)
    }

    /// Upload one private, content-addressed report. The service derives the
    /// address independently. A 2xx status alone never proves the bytes landed.
    pub(crate) async fn write_research_artifact(
        &self,
        content: String,
        kind: &str,
        run: &str,
        expected: Option<&str>,
        project: Option<&str>,
        git_sha: Option<&str>,
    ) -> Result<Value> {
        use base64::{engine::general_purpose::STANDARD, Engine};
        use sha2::{Digest, Sha256};
        const MAX: usize = 16 << 20;
        if content.is_empty() || content.len() > MAX.div_ceil(3) * 4 {
            return Err(anyhow!(
                "expected 1 byte to 16 MiB of base64-encoded evidence"
            ));
        }
        let raw = STANDARD
            .decode(&content)
            .map_err(|_| anyhow!("invalid artifact base64"))?;
        if raw.is_empty() || raw.len() > MAX {
            return Err(anyhow!("artifact size outside 1 byte to 16 MiB"));
        }
        let sha = format!("{:x}", Sha256::digest(&raw));
        let size = raw.len();
        drop(raw);
        if let Some(h) = expected {
            if !sha.eq_ignore_ascii_case(h.strip_prefix("sha256:").unwrap_or(h)) {
                return Err(anyhow!("artifact bytes disagree with supplied digest"));
            }
        }
        let mut body = json!({"content":content, "run_id":run, "kind":kind,
                              "visibility":"private", "sha256":sha});
        if let Some(rev) = git_sha {
            if !matches!(rev.len(), 40 | 64) || !rev.bytes().all(|x| x.is_ascii_hexdigit()) {
                return Err(anyhow!("expected a full source commit ID"));
            }
            body["git_sha"] = json!(rev);
        }
        let url = join_url(&self.base_url, "/v1/research/artifacts");
        // Never replay a private request body to a redirect target.
        let client = shared_no_redirect_client();
        let req = Self::artifact_scope(client.post(url).json(&body), project)?;
        let mut resp = self.response(req, false).await?;
        if !resp.status().is_success() {
            return Err(anyhow!("artifact write failed: {}", resp.status()));
        }
        let mut buf = Vec::new();
        while let Some(chunk) = resp.chunk().await? {
            if chunk.len() > 65536 - buf.len() {
                return Err(anyhow!("oversized artifact receipt"));
            }
            buf.extend_from_slice(&chunk);
        }
        let answer: Value =
            serde_json::from_slice(&buf).map_err(|_| anyhow!("invalid artifact receipt"))?;
        let address = format!("sha256:{sha}");
        if answer["sha256"] != sha
            || answer["ref"] != address
            || answer.get("content_sha256").is_some_and(|v| v != &sha)
            || answer.get("visibility").is_some_and(|v| v != "private")
            || answer.get("ok").is_some_and(|v| v != true)
            || answer.get("error").is_some_and(|v| !v.is_null())
            || answer
                .get("project")
                .zip(project)
                .is_some_and(|(v, p)| v != p)
        {
            return Err(anyhow!(
                "artifact receipt does not match private submission"
            ));
        }
        // Don't echo arbitrary server fields: they could contain the uploaded bytes.
        let mut verified = json!({"sha256":sha,"ref":address,"size":size,"verified":true});
        for k in ["created", "rolled_up"] {
            if let Some(flag) = answer[k].as_bool() {
                verified[k] = Value::Bool(flag);
            }
        }
        Ok(verified)
    }

    fn artifact_scope(
        req: reqwest::RequestBuilder,
        project: Option<&str>,
    ) -> Result<reqwest::RequestBuilder> {
        match project {
            Some(p) if !p.is_empty() && p.bytes().all(|c| c.is_ascii_graphic()) => {
                Ok(req.header("X-Project-Id", p))
            }
            Some(_) => Err(anyhow!("artifact project must be a nonempty ID")),
            None => Ok(req),
        }
    }

    /// The artifact route returns content-addressed bytes, including non-JSON
    /// logs. Never put an unverified body (even an HTTP error) in an error string.
    pub(crate) async fn research_artifact(&self, sha: &str, format: &str, project: Option<&str>) -> Result<Value> {
        use base64::{engine::general_purpose::STANDARD, Engine};
        use sha2::{Digest, Sha256};

        const MAX: usize = 16 << 20; // same bound as the research diary writer
        let expected = sha.strip_prefix("sha256:").unwrap_or(sha);
        if expected.len() != 64 || !expected.bytes().all(|v| v.is_ascii_hexdigit()) {
            return Err(anyhow!("expected a SHA-256 artifact digest"));
        }
        if !matches!(format, "auto" | "receipt" | "base64") {
            return Err(anyhow!("artifact_format must be auto, receipt or base64"));
        }
        let expected = expected.to_ascii_lowercase();
        let path = format!("/v1/research/artifacts/{expected}");
        let req = self.client().get(join_url(&self.base_url, &path));
        let mut resp = self.response(Self::artifact_scope(req, project)?, true).await?;
        if resp.status() != reqwest::StatusCode::OK {
            return Err(anyhow!("artifact read failed: {}", resp.status()));
        }
        if resp.content_length().is_some_and(|n| n > MAX as u64) {
            return Err(anyhow!("artifact exceeds the 16 MiB limit"));
        }
        let mut bytes = Vec::new();
        let mut hash = Sha256::new();
        let mut size = 0;
        while let Some(chunk) = resp.chunk().await? {
            if chunk.len() > MAX - size {
                return Err(anyhow!("artifact exceeds the 16 MiB limit"));
            }
            hash.update(&chunk);
            size += chunk.len();
            if format != "receipt" {
                bytes.extend_from_slice(&chunk);
            }
        }
        if format!("{:x}", hash.finalize()) != expected {
            return Err(anyhow!("artifact SHA-256 mismatch"));
        }
        if format == "auto" {
            if let Ok(value) = serde_json::from_slice::<Value>(&bytes) {
                return Ok(value);
            }
        }
        let mut result = json!({"sha256":expected,"size":size});
        if format != "receipt" {
            result["content_b64"] = Value::String(STANDARD.encode(bytes));
        }
        Ok(result)
    }

    async fn checked_request(&self, req: reqwest::RequestBuilder, research_read: bool) -> Result<Answer> {
        let resp = self.response(req, research_read).await?;
        let status = resp.status().as_u16();
        let headers = resp.headers().clone();
        let text = resp.text().await?;
        let parsed = serde_json::from_str::<Value>(&text).ok();
        if let Some(r) = refusal(status, parsed.as_ref()) {
            return Err(r.into());
        }
        let refused = parsed.as_ref().is_some_and(refused);
        if !(200..300).contains(&status) || refused {
            return Err(anyhow!("{}: {}", status, reason(parsed.as_ref(), &text)));
        }
        let body = parsed.ok_or_else(|| anyhow!("{}: not JSON: {}", status, text.chars().take(200).collect::<String>()))?;
        Ok(Answer { body, headers })
    }

    async fn send(&self, req: reqwest::RequestBuilder) -> Result<Value> {
        // A transport error (DNS/refused/timeout) becomes Err so callers may
        // fall back to a local path; a 401 is `SignedOut`; any other HTTP error
        // body is still JSON we pass on.
        let resp = self.auth(req)?.send().await?;
        let status = resp.status().as_u16();
        if status == 401 {
            return Err(SignedOut.into());
        }
        let text = resp.text().await?;
        Ok(serde_json::from_str::<Value>(&text)
            .unwrap_or_else(|_| json!({ "status": status, "body": text })))
    }

    /// Attach the bearer key (and optional `HANZO_ORG` header). The one place credentials meet a request.
    /// When `HANZO_API_KEY_FILE` is configured, rereads the file and fails closed if missing or empty
    /// so no unauthenticated request ever leaves the process.
    fn auth(&self, req: reqwest::RequestBuilder) -> Result<reqwest::RequestBuilder> {
        let req = if self.key_file.is_some() {
            let cred = self.credential(None).map_err(|e| anyhow!(e))?;
            req.bearer_auth(cred.token)
        } else {
            match self.key() {
                Some(key) => req.bearer_auth(key),
                None => req,
            }
        };
        Ok(
            match std::env::var("HANZO_ORG")
                .ok()
                .map(|o| o.trim().to_string())
                .filter(|o| !o.is_empty())
            {
                Some(org) => req.header("X-Org-Id", org),
                None => req,
            },
        )
    }
}

/// The codes a plan refusal carries. Clients switch on these, never on the
/// message (hanzoai/ai `object.LimitHit`, `object.CodeInsufficientBalance`).
pub const REFUSAL_CODES: &[&str] = &[
    "plan_allowance_used",
    "paid_plan_required",
    "free_plan_cap",
    "model_cap",
    "usage_cap_exceeded",
    "insufficient_balance",
];

/// A plan refusal: a 402 or 429 whose code says the plan, a cap or the balance
/// declined the request. `error` is what a tool result carries — the status,
/// the code, the server's own sentence (which names no figure), the class, the
/// capped model and its fallback, the spent window, when it resets, and the
/// actions with their links — and nothing else from the body, so no amount,
/// count or cap reaches a result.
#[derive(Debug)]
pub struct Refusal {
    pub error: Value,
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}", self.error["status"], self.error["code"].as_str().unwrap_or_default())
    }
}

impl std::error::Error for Refusal {}

/// Read a non-2xx answer as a plan refusal, or `None` when it is any other error.
/// The gate answers `{error: {message, code, ...}}`; a controller answers the
/// `/v1` envelope `{status: "error", msg, code}`. Both read the same.
pub fn refusal(status: u16, body: Option<&Value>) -> Option<Refusal> {
    if status != 402 && status != 429 {
        return None;
    }
    let body = body?;
    let e = if body["error"].is_object() {
        body["error"].clone()
    } else if body["status"] == "error" {
        json!({ "code": body["code"], "message": body["msg"] })
    } else {
        return None;
    };
    let code = e["code"].as_str().filter(|c| REFUSAL_CODES.contains(c))?.to_string();
    let text = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(str::to_string);
    let mut actions: Vec<Value> = e["actions"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter(|x| text(&x["kind"]).is_some())
                .map(|x| {
                    let kept: serde_json::Map<String, Value> = ["kind", "label", "url", "plan", "model"]
                        .iter()
                        .filter_map(|k| text(&x[*k]).map(|v| (k.to_string(), json!(v))))
                        .collect();
                    Value::Object(kept)
                })
                .collect()
        })
        .unwrap_or_default();
    if let Some(up) = text(&e["upgrade_url"]) {
        if !actions.iter().any(|a| a["url"] == up.as_str()) {
            actions.insert(0, json!({ "kind": "upgrade", "url": up }));
        }
    }
    let mut error = serde_json::Map::new();
    error.insert("status".into(), json!(status));
    error.insert("code".into(), json!(code));
    // `limit` names the window that is spent (session or day), never its size.
    for (from, to) in [("message", "message"), ("class", "class"), ("model", "model"), ("fallback", "fallback"), ("limit", "window"), ("resets_at", "resets_at")] {
        if let Some(v) = text(&e[from]) {
            error.insert(to.into(), json!(v));
        }
    }
    error.insert("actions".into(), Value::Array(actions));
    Some(Refusal { error: Value::Object(error) })
}

/// A 2xx answer: the parsed body and the response headers.
pub struct Answer {
    pub body: Value,
    pub headers: reqwest::header::HeaderMap,
}

/// The sentence in a refusal: the gateway's `error.message` or `msg`, else the
/// body itself.
/// The keys a `/v1` envelope carries: `{status,msg,data}`, IAM's `sub`, `name` and
/// `data2`, and the bare `error`/`code` form.
const ENVELOPE: &[&str] = &["status", "msg", "data", "data2", "sub", "name", "error", "code"];

/// A 2xx that is a refusal: an envelope whose `status` is `error`. Only a body made
/// of envelope keys is an envelope. A body with any other key is a resource, and its
/// `status` is its own state: a failed coding run is `{"id":…,"status":"error",…}`,
/// an answer to return, not a refusal.
fn refused(body: &Value) -> bool {
    body.as_object().is_some_and(|o| o.keys().all(|k| ENVELOPE.contains(&k.as_str())))
        && body["status"] == "error"
}

fn reason(body: Option<&Value>, text: &str) -> String {
    let said = body.and_then(|b| {
        [&b["error"]["message"], &b["msg"], &b["message"], &b["error"]]
            .into_iter()
            .find_map(|v| v.as_str().filter(|s| !s.is_empty()).map(str::to_string))
    });
    said.unwrap_or_else(|| text.trim().chars().take(200).collect())
}

impl Default for HanzoApi {
    fn default() -> Self {
        Self::from_env()
    }
}

/// Decode an SSE body into its `data:` payloads, in order.
///
/// Hanzo's streams are data-only JSON that self-describes via `type`, so an
/// `event:` line carries nothing and is skipped. Per the SSE rule, repeated
/// `data:` lines within one frame join with a newline. The terminal `[DONE]`
/// sentinel mirrors the OpenAI convention and is a marker, not an event, so it
/// is dropped along with any payload that is not JSON.
pub fn frames(body: &str) -> Vec<Value> {
    fn flush(data: &mut String, out: &mut Vec<Value>) {
        let payload = std::mem::take(data);
        let payload = payload.trim();
        if payload.is_empty() || payload == "[DONE]" {
            return;
        }
        if let Ok(v) = serde_json::from_str::<Value>(payload) {
            out.push(v);
        }
    }

    let mut out = Vec::new();
    let mut data = String::new();
    for line in body.lines() {
        if line.trim().is_empty() {
            flush(&mut data, &mut out);
            continue;
        }
        if let Some(rest) = line.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(rest.strip_prefix(' ').unwrap_or(rest));
        }
    }
    flush(&mut data, &mut out);
    out
}

/// The `hanzo` CLI: the one beside this binary (hanzo.sh and `hanzo upgrade`
/// install them together), else at hanzo.sh's install path under `home`. Never a
/// `hanzo` found on PATH: the Hanzo IDE package installs `/usr/bin/hanzo`, which
/// opens its window on any arguments, `auth token` included.
fn hanzo_cli(beside: Option<&Path>, home: Option<&Path>) -> Option<PathBuf> {
    let name = if cfg!(windows) { "hanzo.exe" } else { "hanzo" };
    let installed = home.map(|h| h.join(".local").join("bin"));
    beside.into_iter().map(Path::to_path_buf).chain(installed).map(|d| d.join(name)).find(|p| p.is_file())
}

/// Run the CLI and return what it printed, or the sentence it failed with.
fn run_cli(cli: &Path, args: &[&str]) -> Result<String, String> {
    let out = std::process::Command::new(cli)
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("cannot run {}: {e}", cli.display()))?;
    if out.status.success() {
        return Ok(plain(&out.stdout).trim().to_string());
    }
    Err(said(&out.stderr, args))
}

/// `bytes` as text without terminal colour codes.
fn plain(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        for n in chars.by_ref() {
            if n.is_ascii_alphabetic() {
                break;
            }
        }
    }
    out
}

/// The last line a failed CLI wrote, without colour codes and with anything
/// shaped like a token dropped: it goes into results a model reads.
fn said(stderr: &[u8], args: &[&str]) -> String {
    let text = plain(stderr);
    let line = text.lines().rev().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default();
    let words: Vec<&str> = line.split_whitespace().map(|w| if w.starts_with("eyJ") { "…" } else { w }).collect();
    let line: String = words.join(" ").chars().take(200).collect();
    if line.is_empty() {
        format!("`hanzo {}` failed", args.join(" "))
    } else {
        line
    }
}

/// The login's access token, as `hanzo auth token` prints it (for `who`, the
/// identity named: `--as`), asked of the CLI on every request: it is the one that
/// knows whether the person is still signed in, and it refreshes an expired
/// login under its own lock, so concurrent asks are one refresh. An `Err` is the
/// CLI's own sentence: not signed in, a session that ended, an identity not held.
fn login_token(cli: &Path, who: Option<&str>) -> Result<String, String> {
    let mut args = vec!["auth", "token"];
    args.extend(who.iter().flat_map(|id| ["--as", *id]));
    let out = run_cli(cli, &args)?;
    let token = out.lines().last().unwrap_or_default().trim().to_string();
    if token.is_empty() || token.contains(char::is_whitespace) {
        return Err("`hanzo auth token` printed no token".into());
    }
    Ok(token)
}

/// `SIGNED_OUT_TEXT` when the CLI's sentence says there is no login (not signed in,
/// signed out, run `hanzo auth login`), else the sentence itself.
fn signed_out_or(cli_said: String) -> String {
    let lower = cli_said.to_lowercase();
    if ["not signed in", "signed out", "auth login"].iter().any(|w| lower.contains(w)) {
        SIGNED_OUT_TEXT.to_string()
    } else {
        cli_said
    }
}

/// The claims of a JWT, unverified: for saying who a token is, never for
/// trusting it. `None` when `token` is not one.
pub fn claims(token: &str) -> Option<Value> {
    use base64::Engine;
    let payload = token.split('.').nth(1)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// What may be said of a key: its prefix, `sk-…` or `pk-…`, and no more.
pub fn key_prefix(key: &str) -> &'static str {
    match key.get(..3) {
        Some("sk-") => "sk-…",
        Some("pk-") => "pk-…",
        _ => "…",
    }
}

/// Resolve the Hanzo Cloud base URL from environment variables in priority order:
/// `HANZO_API_BASE` -> `HANZO_API_URL` -> `HANZO_CLOUD_API` -> `DEFAULT_BASE_URL`.
/// Strips any trailing `/v1` so `/v1/...` routes never double-prefix.
pub fn env_base_url<F: Fn(&str) -> Option<String>>(var: F) -> String {
    ["HANZO_API_BASE", "HANZO_API_URL", "HANZO_CLOUD_API"]
        .into_iter()
        .find_map(|k| var(k).map(|s| s.trim().trim_end_matches('/').to_string()).filter(|s| !s.is_empty()))
        .map(|s| s.strip_suffix("/v1").map(str::to_string).unwrap_or(s))
        .unwrap_or_else(|| DEFAULT_BASE_URL.to_string())
}

/// Resolve the explicit bearer key from environment variables in priority order:
/// `HANZO_API_KEY` -> `HANZO_USER_KEY` (set by `hanzo` / `hanzo-gen` coding sessions) ->
/// `API_KEY` -> `HANZO_TOKEN`.
pub fn env_api_key<F: Fn(&str) -> Option<String>>(var: F) -> Option<String> {
    ["HANZO_API_KEY", "HANZO_USER_KEY", "API_KEY", "HANZO_TOKEN"]
        .into_iter()
        .find_map(|k| var(k).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()))
}

/// Join a base URL and a path with exactly one separating slash.
fn join_url(base: &str, path: &str) -> String {
    format!(
        "{}/{}",
        base.trim_end_matches('/'),
        path.trim_start_matches('/')
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assigned_run_writes_only_use_the_private_policy() {
        use reqwest::Method;
        let route = "/v1/research/runs";
        let body = json!({"runs":[{"id":"first"},{"assignment":{"namespace":"gpu","workflow_id":"task","execution_id":"execution","attempt":1}}]});
        assert!(assignment_post(&Method::POST, route, Some(&body)));
        for method in [Method::GET, Method::PUT, Method::PATCH, Method::DELETE] {
            assert!(!assignment_post(&method, route, Some(&body)));
        }
        for other in [
            "/v1/research/studies",
            "/v1/science/runs",
            "/v1/research/runs/other",
        ] {
            assert!(!assignment_post(&Method::POST, other, Some(&body)));
        }
        assert!(!assignment_post(&Method::POST, route, None));
        for plain in [
            json!({"runs":[{"id":"r"}]}),
            json!({"runs":[]}),
            json!({"runs":[{"notes":"assignment"}]}),
        ] {
            assert!(!assignment_post(&Method::POST, route, Some(&plain)));
        }
    }

    /// Write `body` as an executable shell script at `path`. A file just written can fail to spawn with
    /// "Text file busy" while another test thread's fork still holds its write descriptor, so it is run
    /// once, retrying, before the test uses it.
    #[cfg(unix)]
    fn executable(path: &Path, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(path, format!("#!/bin/sh\n[ \"$1\" = --ready ] && exit 0\n{body}")).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        for _ in 0..200 {
            match std::process::Command::new(path).arg("--ready").status() {
                Ok(_) => return,
                Err(e) if e.raw_os_error() == Some(26) => std::thread::sleep(Duration::from_millis(10)),
                Err(e) => panic!("{e}"),
            }
        }
        panic!("{} stayed busy", path.display());
    }

    /// A `hanzo` stand-in in `dir` that logs its arguments to `dir/asked` and answers
    /// like the CLI: the active token, a named identity's token, the list, a switch.
    #[cfg(unix)]
    fn cli(dir: &Path) -> PathBuf {
        let path = dir.join("hanzo");
        let body = format!(
            r#"echo "$@" >> {log}
case "$*" in
  "auth token") echo tok-active ;;
  "auth token --as "*) case "$4" in nobody) echo "no stored identity for nobody (see hanzo auth list)" >&2; exit 1 ;; *) echo "tok-$4" ;; esac ;;
  "auth list --json") echo '[{{"key":"admin/a","owner":"admin","subject":"","active":false,"live":false}},{{"key":"hanzo/a","owner":"hanzo","subject":"a@hanzo.ai","active":false,"live":true}},{{"key":"hanzo/z","owner":"hanzo","subject":"z@hanzo.ai","active":true,"live":true}}]' ;;
  "auth switch "*) echo "Switched to $3" ;;
  *) echo "unknown" >&2; exit 2 ;;
esac
"#,
            log = dir.join("asked").display()
        );
        executable(&path, &body);
        path
    }

    #[cfg(unix)]
    fn asked(dir: &Path) -> Vec<String> {
        std::fs::read_to_string(dir.join("asked")).unwrap_or_default().lines().map(str::to_string).collect()
    }

    fn api(env: Option<&str>, home: &Path, beside: &Path) -> HanzoApi {
        HanzoApi::with(DEFAULT_BASE_URL.into(), env.map(str::to_string), Some(home), Some(beside))
    }

    /// A fresh machine: an empty home, no config, a `hanzo` beside the binary. The
    /// login answers, and is asked on every request: nothing is held.
    #[cfg(unix)]
    #[test]
    fn on_a_fresh_machine_the_login_is_the_credential() {
        let home = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        cli(bin.path());
        let api = api(None, home.path(), bin.path());
        let c = api.resolve(None, None).unwrap();
        assert_eq!((c.source, c.token.as_str(), c.named), (Source::Login, "tok-active", None));
        assert_eq!(api.resolve(None, None).unwrap().token, "tok-active");
        assert_eq!(asked(bin.path()), ["auth token", "auth token"], "asked each time, never kept");
        assert!(api.has_key());
    }

    /// The CLI at hanzo.sh's install path answers when none sits beside the binary.
    #[cfg(unix)]
    #[test]
    fn the_cli_is_found_at_the_install_path() {
        let home = tempfile::tempdir().unwrap();
        let installed = home.path().join(".local").join("bin");
        std::fs::create_dir_all(&installed).unwrap();
        cli(&installed);
        let bin = tempfile::tempdir().unwrap();
        assert_eq!(api(None, home.path(), bin.path()).resolve(None, None).unwrap().token, "tok-active");
    }

    /// The env key beats the login, which is then not asked. A config.json `apiKey` is no credential.
    #[cfg(unix)]
    #[test]
    fn the_order_is_the_env_key_then_the_login() {
        let home = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join(".hanzo")).unwrap();
        std::fs::write(home.path().join(".hanzo").join("config.json"), r#"{"apiKey":"sk-stored"}"#).unwrap();

        // No login, no env key: the stored key is not read, so there is no credential.
        let err = api(None, home.path(), bin.path()).resolve(None, None).unwrap_err();
        assert!(err.starts_with(NO_KEY) && err.contains("no `hanzo` CLI"), "{err}");

        // With a login, the login answers.
        cli(bin.path());
        let c = api(None, home.path(), bin.path()).resolve(None, None).unwrap();
        assert_eq!((c.source, c.token.as_str()), (Source::Login, "tok-active"));

        // The env key beats it, and the login is not asked.
        let before = asked(bin.path()).len();
        let c = api(Some("sk-env"), home.path(), bin.path()).resolve(None, None).unwrap();
        assert_eq!((c.source, c.token.as_str()), (Source::Env, "sk-env"));
        assert_eq!(asked(bin.path()).len(), before);
    }

    #[test]
    fn run_credential_rotation_never_falls_back() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("credential");
        let mut api = HanzoApi::with("https://example.test".into(), Some("stale".into()), None, None);
        api.key_file = Some(file.clone());
        assert_eq!(api.resolve(None, None).unwrap_err(), "cannot read run credential file");
        assert_eq!(api.require_key().unwrap_err(), "cannot read run credential file");
        std::fs::write(&file, "").unwrap();
        assert_eq!(api.resolve(None, None).unwrap_err(), "run credential file is empty");
        std::fs::write(&file, "   \n\t  ").unwrap();
        assert_eq!(api.resolve(None, None).unwrap_err(), "run credential file is empty");
        assert_eq!(api.require_key().unwrap_err(), "run credential file is empty");
        std::fs::write(&file, "first").unwrap();
        assert_eq!(api.resolve(None, None).unwrap().token, "first");
        let next = dir.path().join("next");
        std::fs::write(&next, "second\n").unwrap();
        std::fs::rename(next, &file).unwrap();
        assert_eq!(api.resolve(None, None).unwrap().token, "second");
        assert!(api.resolve(None, Some("hanzo/z")).is_err());
        std::fs::remove_file(&file).unwrap();
        assert_eq!(api.resolve(None, None).unwrap_err(), "cannot read run credential file");
        assert_eq!(api.require_key().unwrap_err(), "cannot read run credential file");
    }

    /// A login that is not signed in is `signed out — sign in`; any other failure says why, in the CLI's
    /// own words with nothing token-shaped or coloured.
    #[cfg(unix)]
    #[test]
    fn a_login_that_cannot_answer_says_so() {
        let home = tempfile::tempdir().unwrap();
        let fail = |said: &str| {
            let bin = tempfile::tempdir().unwrap();
            executable(&bin.path().join("hanzo"), &format!("echo '{said}' >&2\nexit 1\n"));
            let a = api(None, home.path(), bin.path());
            (a.resolve(None, None).unwrap_err(), a.resolve(None, Some("hanzo/a")).unwrap_err())
        };

        // The CLI's two sentences for no usable login: never signed in, and a session that ended.
        for said in [
            "Error: not signed in — run `hanzo auth login`",
            "Error: signed out — sign in (hanzo/a): hanzo auth login --account hanzo/a",
        ] {
            let (any, named) = fail(said);
            assert_eq!((any.as_str(), named.as_str()), (SIGNED_OUT_TEXT, SIGNED_OUT_TEXT), "{said}");
        }

        let (any, named) = fail("refresh failed: iam unreachable \x1b[31m eyJhbGciOi.x.y");
        assert!(any.starts_with(NO_KEY), "{any}");
        assert!(any.contains("iam unreachable") && !any.contains("eyJ") && !any.contains('\u{1b}'), "{any}");
        assert!(named.contains("iam unreachable") && !named.contains("eyJ"), "{named}");
    }

    #[tokio::test]
    async fn tracker_legacy_404_is_an_error_even_if_body_is_not_json() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let n = sock.read(&mut buf).await.unwrap();
            assert!(buf[..n].starts_with(b"GET /v1/tracker/projects "));
            sock.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 9\r\nConnection: close\r\n\r\nnot found").await.unwrap();
        });
        let api = HanzoApi::with(base, Some("test".into()), None, None);
        let err = api.get("/v1/tracker/projects", &[]).await.unwrap_err();
        assert!(err.to_string().contains("404"));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn research_read_retries_once_preserving_query_and_never_replays_writes() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            for (method, code) in [("GET",503),("GET",200),("POST",503),("GET",503),("GET",503)] {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap();
                assert!(String::from_utf8_lossy(&buf[..n]).starts_with(&format!("{method} /v1/research/runs?id=a%2Fb ")));
                let reply = format!("HTTP/1.1 {code} Test\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}");
                sock.write_all(reply.as_bytes()).await.unwrap();
            }
        });
        let api = HanzoApi::with(base, Some("test".into()), None, None);
        let query = [("id", "a/b".to_string())];
        assert!(api.get("/v1/research/runs", &query).await.is_ok());
        assert!(api.call(reqwest::Method::POST,"/v1/research/runs?id=a%2Fb",None,&[]).await.is_err());
        assert!(api.get("/v1/research/runs", &query).await.is_err());
        server.await.unwrap();
    }

    /// Revocation: the login prints a token, then the person signs out in another process. The very
    /// next ask is signed out, and no request carries the token that was.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_sign_out_elsewhere_is_signed_out_on_the_next_request() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let log = seen.clone();
        let server = tokio::spawn(async move {
            for _ in 0..2 {
                let Ok((mut sock, _)) = listener.accept().await else { break };
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_lowercase();
                log.lock().unwrap().push(req.lines().find(|l| l.starts_with("authorization:")).unwrap_or("").to_string());
                let body = r#"{"ok":true}"#;
                let reply = format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
                sock.write_all(reply.as_bytes()).await.unwrap();
            }
        });

        let home = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        // `hanzo auth logout` elsewhere is the `signed-out` marker appearing.
        executable(
            &bin.path().join("hanzo"),
            &format!(
                "if [ -e {out} ]; then echo 'Error: not signed in — run `hanzo auth login`' >&2; exit 1; fi\necho tok-live\n",
                out = bin.path().join("signed-out").display()
            ),
        );
        let a = HanzoApi::with(base, None, Some(home.path()), Some(bin.path()));

        assert_eq!(a.resolve(None, None).unwrap().token, "tok-live");
        a.call(reqwest::Method::GET, "/v1/x", None, &[]).await.unwrap();

        std::fs::write(bin.path().join("signed-out"), "").unwrap();
        assert_eq!(a.resolve(None, None).unwrap_err(), SIGNED_OUT_TEXT);
        assert!(!a.has_key());
        a.call(reqwest::Method::GET, "/v1/x", None, &[]).await.unwrap();
        server.await.unwrap();
        assert_eq!(*seen.lock().unwrap(), ["authorization: bearer tok-live", ""], "the second request carried no stale token");
    }

    /// Refresh: N concurrent requests on an expired login are N asks of `hanzo auth token` and one
    /// refresh, because the CLI's lock does it. The stand-in refresh is an exclusive lock file (`set -C`).
    #[cfg(unix)]
    #[test]
    fn concurrent_requests_on_an_expired_login_refresh_once() {
        let home = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        let d = bin.path().display();
        let body = format!(
            r#"echo "$@" >> {d}/asked
if [ ! -e {d}/fresh ]; then
  if (set -C; : > {d}/lock) 2>/dev/null; then
    if [ ! -e {d}/fresh ]; then sleep 0.4; echo refreshed >> {d}/refreshes; touch {d}/fresh; fi
    rm -f {d}/lock
  else while [ -e {d}/lock ]; do sleep 0.02; done; fi
fi
echo tok-fresh
"#
        );
        executable(&bin.path().join("hanzo"), &body);
        let a = api(None, home.path(), bin.path());

        let tokens: Vec<String> = (0..8)
            .map(|_| {
                let a = a.clone();
                std::thread::spawn(move || a.resolve(None, None).unwrap().token)
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|t| t.join().unwrap())
            .collect();
        assert!(tokens.iter().all(|t| t == "tok-fresh"));
        assert_eq!(asked(bin.path()), vec!["auth token"; 8], "only ever `hanzo auth token`, once per request");
        let refreshes = std::fs::read_to_string(bin.path().join("refreshes")).unwrap();
        assert_eq!(refreshes.lines().count(), 1, "one refresh for eight requests");
    }

    /// A request answered 401 is `SignedOut`, and carries nothing of the status or the body.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_401_is_signed_out_and_nothing_else() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            for _ in 0..3 {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 4096];
                let _ = sock.read(&mut buf).await;
                let body = r#"{"code":"unauthorized","detail":"a validated principal is required","status":401}"#;
                let reply = format!("HTTP/1.1 401 Unauthorized\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
                sock.write_all(reply.as_bytes()).await.unwrap();
            }
        });
        let home = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        executable(&bin.path().join("hanzo"), &format!("echo \"$@\" >> {}\necho tok-live\n", bin.path().join("asked").display()));
        let a = HanzoApi::with(base, None, Some(home.path()), Some(bin.path()));

        let outcomes = [
            a.call(reqwest::Method::GET, "/v1/x", None, &[]).await.map(|_| ()),
            a.get("/v1/x", &[]).await.map(|_| ()),
            a.events("/v1/x", json!({})).await.map(|_| ()),
        ];
        for outcome in outcomes {
            let err = outcome.unwrap_err();
            assert!(err.downcast_ref::<SignedOut>().is_some(), "{err}");
            assert_eq!(err.to_string(), SIGNED_OUT_TEXT);
            assert!(err.to_string().starts_with("signed out — sign in") && !err.to_string().contains("401") && !err.to_string().contains("principal"));
        }
        assert_eq!(asked(bin.path()).len(), 3, "one ask of the CLI per request, none kept");
        server.abort();
    }

    /// Only identities with a usable credential are listed: `live: true`.
    #[cfg(unix)]
    #[test]
    fn identities_are_the_live_rows() {
        let home = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        cli(bin.path());
        let keys: Vec<String> = api(None, home.path(), bin.path()).identities().unwrap().iter().map(|r| r["key"].as_str().unwrap().to_string()).collect();
        assert_eq!(keys, ["hanzo/a", "hanzo/z"], "admin/a is indexed but signed out");
    }

    /// A named identity is the login's token for it (`--as`), whatever key is set, and
    /// the call's word beats the process's.
    #[cfg(unix)]
    #[test]
    fn a_named_identity_asks_the_login_for_it() {
        let home = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        cli(bin.path());
        let api = api(Some("sk-env"), home.path(), bin.path());

        let c = api.resolve(None, Some("hanzo/a")).unwrap();
        assert_eq!((c.source, c.token.as_str(), c.named.as_deref()), (Source::Login, "tok-hanzo/a", Some("hanzo/a")));
        assert_eq!(asked(bin.path()), ["auth token --as hanzo/a"]);

        // The process chose one; a call that names another gets the other.
        assert_eq!(api.resolve(Some("admin"), None).unwrap().token, "tok-admin");
        assert_eq!(api.resolve(Some("admin"), Some("hanzo/z")).unwrap().token, "tok-hanzo/z");
        // An empty `as` names nothing, so the process's choice stands.
        assert_eq!(api.resolve(Some("admin"), Some(" ")).unwrap().token, "tok-admin");
        // Nothing named: the env key again.
        assert_eq!(api.resolve(None, None).unwrap().source, Source::Env);

        // An identity the CLI does not hold is the CLI's sentence, never another account's key.
        let err = api.resolve(None, Some("nobody")).unwrap_err();
        assert!(err.contains("no stored identity for nobody"), "{err}");
    }

    /// The identity reaches argv: it is an owner or owner/name, and nothing else.
    #[test]
    fn an_identity_is_an_owner_or_owner_slash_name() {
        for ok in ["hanzo", "hanzo/z", "admin/z", "hanzo/aworring98@gmail.com", "lux/a.b-c_d+e"] {
            assert!(identity_ok(ok), "{ok}");
        }
        for bad in ["", "--help", "-x", "a b", "../x", "a/b/c", "/z", "hanzo/", "a;b", "$(id)", "a\nb"] {
            assert!(!identity_ok(bad), "{bad:?}");
        }
        let api = HanzoApi::with(DEFAULT_BASE_URL.into(), Some("sk-env".into()), None, None);
        assert!(api.resolve(None, Some("--help")).unwrap_err().contains("not an identity"));
    }

    /// The CLI's list and switch ride through; a switch drops the token held for the old identity.
    #[cfg(unix)]
    #[test]
    fn identities_are_the_clis_and_a_switch_is_its_word() {
        let home = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        cli(bin.path());
        let api = api(None, home.path(), bin.path());
        let rows = api.identities().unwrap();
        assert_eq!(rows.len(), 2, "the signed-out row is not listed");
        assert_eq!(rows.iter().find(|r| r["active"] == true).unwrap()["key"], "hanzo/z");
        api.resolve(None, None).unwrap();
        assert_eq!(api.switch("hanzo/a").unwrap(), "Switched to hanzo/a");
        api.resolve(None, None).unwrap();
        assert_eq!(asked(bin.path()), ["auth list --json", "auth token", "auth switch hanzo/a", "auth token"], "asked again after a switch");
        assert!(api.switch("--help").unwrap_err().contains("not an identity"));
    }

    /// A token is read for who it is, and a key for its prefix only.
    #[test]
    fn claims_say_who_and_a_key_says_its_prefix() {
        use base64::Engine;
        let enc = |v: &Value| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(serde_json::to_vec(v).unwrap());
        let jwt = format!("{}.{}.sig", enc(&json!({"alg": "RS256"})), enc(&json!({"owner": "hanzo", "name": "z", "orgs": [{"org": "hanzo", "role": "admin"}]})));
        let c = claims(&jwt).unwrap();
        assert_eq!((c["owner"].as_str(), c["name"].as_str(), c["orgs"][0]["org"].as_str()), (Some("hanzo"), Some("z"), Some("hanzo")));
        assert!(claims("sk-not-a-jwt").is_none());
        assert_eq!((key_prefix("sk-abc123"), key_prefix("pk-abc"), key_prefix("hk-abc"), key_prefix("")), ("sk-…", "pk-…", "…", "…"));
    }

    /// A failed run is an answer; IAM's error envelope is a refusal.
    #[test]
    fn a_failed_resource_is_not_a_refusal() {
        let run = json!({"id": "sess_1", "kind": "coding", "status": "error", "error": "coding: clone: exit 128"});
        assert!(!refused(&run));
        assert!(!refused(&json!({"id": "b1", "status": "failed"})));
        assert!(!refused(&json!({"status": "ok", "data": {"id": 1}})));
        assert!(refused(&json!({"status": "error", "msg": "Unauthorized operation"})));
        assert!(refused(&json!({"status": "error", "msg": "nope", "sub": "", "name": "", "data": null, "data2": null})));
    }

    #[test]
    fn join_url_normalizes_slashes() {
        assert_eq!(join_url("https://api.hanzo.ai", "/v1/code/search"), "https://api.hanzo.ai/v1/code/search");
        assert_eq!(join_url("https://api.hanzo.ai/", "v1/code/search"), "https://api.hanzo.ai/v1/code/search");
        assert_eq!(join_url("https://api.hanzo.ai/", "/v1/code/search"), "https://api.hanzo.ai/v1/code/search");
    }

    #[test]
    fn default_base_url_is_wired() {
        assert_eq!(DEFAULT_BASE_URL, "https://api.hanzo.ai");
    }

    #[test]
    fn a_plan_refusal_keeps_the_code_the_sentence_and_the_actions_only() {
        let body = json!({ "error": {
            "message": "Free plan: today's Kai requests are used. Upgrade for more: https://hanzo.ai/pay",
            "type": "rate_limit_error", "code": "free_plan_cap", "class": "ours", "resets_at": "2026-10-05T00:00:00Z",
            "upgrade_url": "https://hanzo.ai/pay/cart?plan=dev",
            "actions": [
                { "kind": "upgrade", "label": "Upgrade your plan", "url": "https://hanzo.ai/pay/cart?plan=dev", "plan": "dev", "price_cents": 2000 },
                { "kind": "topup", "label": "Add prepaid credit", "url": "https://hanzo.ai/pay" }
            ],
            "used": 50, "cap": 50
        } });
        let r = refusal(429, Some(&body)).expect("a refusal");
        assert_eq!(r.error, json!({
            "status": 429, "code": "free_plan_cap",
            "message": "Free plan: today's Kai requests are used. Upgrade for more: https://hanzo.ai/pay",
            "class": "ours", "resets_at": "2026-10-05T00:00:00Z",
            "actions": [
                { "kind": "upgrade", "label": "Upgrade your plan", "url": "https://hanzo.ai/pay/cart?plan=dev", "plan": "dev" },
                { "kind": "topup", "label": "Add prepaid credit", "url": "https://hanzo.ai/pay" }
            ]
        }));
    }

    #[test]
    fn a_window_and_an_envelope_refusal_read_the_same_way() {
        let w = refusal(429, Some(&json!({ "error": { "message": "m", "code": "usage_cap_exceeded", "limit": "day" } }))).unwrap();
        assert_eq!(w.error["window"], "day");
        let e = refusal(402, Some(&json!({ "status": "error", "msg": "Insufficient balance.", "code": "insufficient_balance" }))).unwrap();
        assert_eq!(e.error, json!({ "status": 402, "code": "insufficient_balance", "message": "Insufficient balance.", "actions": [] }));
    }

    #[test]
    fn other_answers_are_not_refusals() {
        let pool = json!({ "error": { "message": "busy", "code": "pool_busy" } });
        assert!(refusal(429, Some(&pool)).is_none());
        let cap = json!({ "error": { "code": "free_plan_cap" } });
        assert!(refusal(400, Some(&cap)).is_none());
        assert!(refusal(402, None).is_none());
    }

    #[test]
    fn frames_decode_in_order_and_drop_the_done_sentinel() {
        let body = concat!(
            "data: {\"type\":\"status\",\"stage\":\"searching\"}\n\n",
            "data: {\"type\":\"text\",\"delta\":\"a\"}\n\n",
            "data: [DONE]\n\n",
        );
        let f = frames(body);
        assert_eq!(f.len(), 2, "[DONE] is a marker, not an event");
        assert_eq!(f[0]["stage"], "searching");
        assert_eq!(f[1]["delta"], "a");
    }

    #[test]
    fn frames_join_multiline_data_and_skip_non_events() {
        let body = ": keep-alive\nevent: ignored\ndata: {\"type\":\"text\",\n\
                    data: \"delta\":\"x\"}\n\nretry: 100\ndata: not json\n\n";
        let f = frames(body);
        assert_eq!(f.len(), 1);
        assert_eq!(f[0]["delta"], "x");
    }

    #[test]
    fn frames_read_crlf_and_an_unterminated_last_frame() {
        let f = frames("data: {\"type\":\"done\",\"answer\":\"ok\"}\r\n");
        assert_eq!(f.len(), 1);
        assert_eq!(f[0]["answer"], "ok");
    }

    #[test]
    fn unified_env_auth_resolves_user_key_and_cloud_api_urls() {
        assert_eq!(
            env_api_key(|k| match k {
                "HANZO_USER_KEY" => Some(" hk-session-123 ".into()),
                _ => None,
            }),
            Some("hk-session-123".into())
        );
        assert_eq!(
            env_api_key(|k| match k {
                "HANZO_API_KEY" => Some("sk-primary".into()),
                "HANZO_USER_KEY" => Some("hk-session-123".into()),
                _ => None,
            }),
            Some("sk-primary".into())
        );
        assert_eq!(
            env_base_url(|k| match k {
                "HANZO_API_URL" => Some("https://api.hanzo.ai/v1/".into()),
                _ => None,
            }),
            "https://api.hanzo.ai"
        );
        assert_eq!(
            env_base_url(|k| match k {
                "HANZO_CLOUD_API" => Some("http://127.0.0.1:8080/".into()),
                _ => None,
            }),
            "http://127.0.0.1:8080"
        );
        assert_eq!(env_base_url(|_| None), DEFAULT_BASE_URL);
    }
}
