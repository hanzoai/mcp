//! Native binary ZAP transport for `hanzo-mcp`:
//!
//! 1. **Local ZAP router (`zapd`)**: This process's seat on the user's local
//!    ZAP router (`mcp/hanzo-<pid>`) and browser extension routing (`browser/*`).
//! 2. **Cloud `/v1/zap` binary RPC client (`ZapClient`, HIP-1501)**: Shared
//!    process-wide native binary ZAP client speaking `FRAME_ROUTER (200)`
//!    envelopes over `POST /v1/zap` (`application/x-zap`) with automatic
//!    `"ZPT1"` stateless binary session ticket caching, proactive refresh,
//!    transparent 401 bearer fallback, and fail-closed `zap://` rejection.

use std::collections::HashMap;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::Result;

/// The id prefix of every browser node.
pub const BROWSER: &str = "browser/";

/// What a caller is told when no browser is on the router.
pub const UNPAIRED: &str = "no browser on the ZAP router: open Chrome with the Hanzo extension (1.9.59+); \
it joins on its own. A sandboxed browser (snap, Flatpak) pairs instead: `hanzo-mcp pair`, then paste the code \
into the extension's popup";

/// Stand for router and take this process's seat, once.
pub fn seat() -> &'static zapd::Node {
    static NODE: OnceLock<zapd::Node> = OnceLock::new();
    NODE.get_or_init(|| {
        zapd::embed();
        zapd::Node::join(
            &format!("mcp/hanzo-{}", std::process::id()),
            zapd::frame::ROLE_CONSUMER,
            "hanzo",
            &[],
        )
    })
}

/// The browser command body, peer of the extension's `decodeCmd`.
///
/// Little-endian: `method` (u16 len + bytes), u16 param count, then each param
/// `key` (u16 len + bytes) + `value` (u32 len + bytes).
pub fn encode(method: &str, params: &[(String, String)]) -> Vec<u8> {
    let cap = 2 + method.len() + 2 + params.iter().map(|(k, v)| 2 + k.len() + 4 + v.len()).sum::<usize>();
    let mut b = Vec::with_capacity(cap);
    zapd::frame::put_str(&mut b, method);
    b.extend_from_slice(&(params.len() as u16).to_le_bytes());
    for (k, v) in params {
        zapd::frame::put_str(&mut b, k);
        b.extend_from_slice(&(v.len() as u32).to_le_bytes());
        b.extend_from_slice(v.as_bytes());
    }
    b
}

/// Every browser on the router.
pub async fn browsers() -> Result<Vec<zapd::Entry>> {
    let nodes = seat().nodes(Duration::from_secs(2)).await?;
    Ok(nodes.into_iter().filter(|n| n.id.starts_with(BROWSER)).collect())
}

/// The browser to address: `client_id` exactly, else the first whose engine or
/// name is `browser`, else the first one.
pub async fn resolve(browser: Option<&str>, client_id: Option<&str>) -> Result<Option<String>> {
    let found = browsers().await?;
    if let Some(id) = client_id {
        return Ok(found.into_iter().find(|b| b.id == id).map(|b| b.id));
    }
    if let Some(want) = browser {
        let want = want.to_lowercase();
        return Ok(found
            .into_iter()
            .find(|b| {
                let name = b.id.rsplit('/').next().unwrap_or("");
                let engine = b.desc.attrs.iter().find(|(k, _)| k == "engine").map(|(_, v)| v.as_str());
                engine == Some(want.as_str()) || name.split('-').next() == Some(want.as_str())
            })
            .map(|b| b.id));
    }
    Ok(found.into_iter().next().map(|b| b.id))
}

/// Send `method` to `provider` and return its answer as text.
pub async fn route(provider: &str, method: &str, params: &[(String, String)], timeout: Duration) -> Result<String> {
    let out = seat().call(provider, encode(method, params), timeout).await?;
    Ok(String::from_utf8_lossy(&out).into_owned())
}

/// A browser node as a caller sees it: `{id, role, brand, caps, attrs}`.
pub fn describe(e: &zapd::Entry) -> serde_json::Value {
    let role = match e.desc.role {
        zapd::frame::ROLE_PROVIDER => "provider",
        zapd::frame::ROLE_CONSUMER => "consumer",
        _ => "router",
    };
    let attrs: serde_json::Map<String, serde_json::Value> =
        e.desc.attrs.iter().map(|(k, v)| (k.clone(), v.clone().into())).collect();
    serde_json::json!({ "id": e.id, "role": role, "brand": e.desc.brand, "caps": e.desc.caps, "attrs": attrs })
}

// ---- Cloud `/v1/zap` Binary ZAP RPC Codec & Shared ZapClient (HIP-1501) -----

const MAGIC: &[u8; 4] = b"ZAP\0";
const HEADER: usize = 16;
const FRAME_ROUTER: u16 = 200;

pub const CANONICAL_ZAP_PATH: &str = "/v1/zap";
pub const ZAP_CONTENT_TYPE: &str = "application/x-zap";
pub const ZAP_TICKET_HEADER: &str = "X-Zap-Ticket";
pub const ZAP_WIRE_V1: u8 = 1;

pub const METHOD_ZAP_AUTH: u32 = 0x0001;
pub const METHOD_ZAP_PING: u32 = 0x0002;
pub const METHOD_ZAP_TICKET: u32 = 0x0003;
pub const METHOD_ZAP_SUBSCRIBE: u32 = 0x0010;
pub const METHOD_ZAP_UNSUBSCRIBE: u32 = 0x0011;
pub const METHOD_ZAP_ACK: u32 = 0x0012;
pub const METHOD_ZAP_EVENT_PUSH: u32 = 0x0013;
pub const METHOD_ZAP_GRAPHQL: u32 = 0x0020;
pub const METHOD_ZAP_MCP: u32 = 0x0021;

pub const ZAP_TICKET_MAGIC: &[u8; 4] = b"ZPT1";
pub const ZAP_TICKET_MIN_BYTES: usize = 32;
pub const ZAP_TICKET_DEFAULT_TTL: Duration = Duration::from_secs(300);
pub const ZAP_TICKET_REFRESH_MARGIN: Duration = Duration::from_secs(60);

/// Returns true if `raw` is a well-formed `"ZPT1"` stateless binary session ticket.
pub fn is_session_ticket(raw: &[u8]) -> bool {
    raw.len() >= ZAP_TICKET_MIN_BYTES && raw.starts_with(ZAP_TICKET_MAGIC)
}

/// Normalizes an API base URL (`https://...`, `http://...`, or `zap+pq://...`) into
/// an HTTP(S) base for unary `POST /v1/zap` delivery, rejecting plain `zap://` fail-closed.
pub fn http_base_for(api_base: &str) -> io::Result<String> {
    let raw = api_base.trim();
    let lower = raw.to_ascii_lowercase();
    if lower.starts_with("zap://") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("fail-closed: plain zap:// is forbidden ({raw}); use zap+pq://"),
        ));
    }
    if lower.starts_with("zap+pq://") {
        let rest = raw["zap+pq://".len()..].trim_end_matches('/');
        if rest.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "zap+pq:// endpoint is missing host",
            ));
        }
        return Ok(format!("https://{rest}"));
    }
    let trimmed = raw.trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "empty API base URL"));
    }
    Ok(trimmed.to_string())
}

fn bad_wire(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why.to_string())
}

fn put_var(f: &mut Vec<u8>, slot: usize, data: &[u8]) {
    if data.is_empty() {
        return;
    }
    let start = f.len();
    f.extend_from_slice(data);
    let rel = (start - slot) as u32;
    let len = data.len() as u32;
    f[slot..slot + 4].copy_from_slice(&rel.to_le_bytes());
    f[slot + 4..slot + 8].copy_from_slice(&len.to_le_bytes());
}

fn read_var(f: &[u8], size: usize, slot: usize) -> io::Result<&[u8]> {
    if slot + 8 > size {
        return Err(bad_wire("slot past frame"));
    }
    let rel = u32::from_le_bytes(f[slot..slot + 4].try_into().unwrap()) as usize;
    if rel == 0 {
        return Ok(&[]);
    }
    let len = u32::from_le_bytes(f[slot + 4..slot + 8].try_into().unwrap()) as usize;
    let start = slot.checked_add(rel).ok_or_else(|| bad_wire("offset overflow"))?;
    let end = start.checked_add(len).ok_or_else(|| bad_wire("length overflow"))?;
    if start < HEADER || end > size {
        return Err(bad_wire("field past frame"));
    }
    Ok(&f[start..end])
}

fn valid_router_object(f: &[u8], object: usize) -> io::Result<usize> {
    if f.len() < HEADER || &f[0..4] != MAGIC {
        return Err(bad_wire("not a ZAP frame"));
    }
    if (u16::from_le_bytes([f[6], f[7]]) >> 8) != FRAME_ROUTER {
        return Err(bad_wire("not a router envelope"));
    }
    let root = u32::from_le_bytes(f[8..12].try_into().unwrap()) as usize;
    let size = u32::from_le_bytes(f[12..16].try_into().unwrap()) as usize;
    if size < HEADER || size > f.len() || root < HEADER || root + object > size {
        return Err(bad_wire("router envelope geometry"));
    }
    Ok(size)
}

/// Encodes a ZAP router request envelope byte-for-byte identical to `zap-proto.io/go/rpc.BuildRequest`.
pub fn router_request(method: u32, promise: u32, cap: &[u8], payload: &[u8]) -> Vec<u8> {
    let mut f = Vec::with_capacity(HEADER + 28 + cap.len() + payload.len());
    f.extend_from_slice(MAGIC);
    f.extend_from_slice(&2u16.to_le_bytes());
    f.extend_from_slice(&(FRAME_ROUTER << 8).to_le_bytes());
    f.extend_from_slice(&(HEADER as u32).to_le_bytes());
    f.extend_from_slice(&0u32.to_le_bytes());
    f.extend_from_slice(&method.to_le_bytes());
    f.extend_from_slice(&promise.to_le_bytes());
    f.extend_from_slice(&0u32.to_le_bytes());
    f.resize(HEADER + 28, 0);
    put_var(&mut f, HEADER + 12, cap);
    put_var(&mut f, HEADER + 20, payload);
    let size = f.len() as u32;
    f[12..16].copy_from_slice(&size.to_le_bytes());
    f
}

/// Zero-copy decode of a ZAP router request envelope: `(method, promise, cap, payload)`.
pub fn router_request_parts(f: &[u8]) -> io::Result<(u32, u32, &[u8], &[u8])> {
    let size = valid_router_object(f, 28)?;
    let root = u32::from_le_bytes(f[8..12].try_into().unwrap()) as usize;
    let word = |at: usize| u32::from_le_bytes(f[root + at..root + at + 4].try_into().unwrap());
    Ok((
        word(0),
        word(4),
        read_var(f, size, root + 12)?,
        read_var(f, size, root + 20)?,
    ))
}

/// Encodes a ZAP router response envelope byte-for-byte identical to `zap-proto.io/go/rpc.BuildResponse`.
pub fn router_response(status: u32, promise: u32, body: &[u8]) -> Vec<u8> {
    let mut f = Vec::with_capacity(HEADER + 20 + body.len());
    f.extend_from_slice(MAGIC);
    f.extend_from_slice(&2u16.to_le_bytes());
    f.extend_from_slice(&(FRAME_ROUTER << 8).to_le_bytes());
    f.extend_from_slice(&(HEADER as u32).to_le_bytes());
    f.extend_from_slice(&0u32.to_le_bytes());
    f.extend_from_slice(&status.to_le_bytes());
    f.extend_from_slice(&promise.to_le_bytes());
    f.resize(HEADER + 20, 0);
    put_var(&mut f, HEADER + 12, body);
    let size = f.len() as u32;
    f[12..16].copy_from_slice(&size.to_le_bytes());
    f
}

/// Zero-copy decode of a ZAP router response envelope: `(status, promise, body)`.
pub fn router_response_parts(f: &[u8]) -> io::Result<(u32, u32, &[u8])> {
    let size = valid_router_object(f, 20)?;
    let root = u32::from_le_bytes(f[8..12].try_into().unwrap()) as usize;
    let word = |at: usize| u32::from_le_bytes(f[root + at..root + at + 4].try_into().unwrap());
    Ok((word(0), word(4), read_var(f, size, root + 12)?))
}

/// Encodes `MethodMCP (0x0021)` per HIP-1501 / `sdk/zapmux/surface.go`:
/// `[u8 ver=1][u16 LE method_len][method][u32 LE params_len][params_bytes]`.
pub fn encode_mcp_req_bin(method: &str, params: &[u8]) -> Vec<u8> {
    let mb = method.as_bytes();
    let mn = mb.len().min(u16::MAX as usize);
    let mut out = Vec::with_capacity(1 + 2 + mn + 4 + params.len());
    out.push(ZAP_WIRE_V1);
    out.extend_from_slice(&(mn as u16).to_le_bytes());
    out.extend_from_slice(&mb[..mn]);
    out.extend_from_slice(&(params.len() as u32).to_le_bytes());
    out.extend_from_slice(params);
    out
}

/// Zero-copy decode of `MethodMCP (0x0021)`.
pub fn decode_mcp_req_bin(raw: &[u8]) -> io::Result<(&str, &[u8])> {
    if raw.len() < 7 || raw[0] != ZAP_WIRE_V1 {
        return Err(bad_wire("bad MCP request frame"));
    }
    let mn = u16::from_le_bytes([raw[1], raw[2]]) as usize;
    if 3 + mn + 4 > raw.len() {
        return Err(bad_wire("truncated MCP method"));
    }
    let method = std::str::from_utf8(&raw[3..3 + mn]).map_err(|_| bad_wire("invalid UTF-8 MCP method"))?;
    let off = 3 + mn;
    let pn = u32::from_le_bytes(raw[off..off + 4].try_into().unwrap()) as usize;
    if off + 4 + pn > raw.len() {
        return Err(bad_wire("truncated MCP params"));
    }
    Ok((method, &raw[off + 4..off + 4 + pn]))
}

/// Encodes `MethodGraphQL (0x0020)` per HIP-1501 / `sdk/zapmux/surface.go`:
/// `[u8 ver=1][u16 LE query_len][query][u16 LE op_len][operationName][u32 LE vars_len][variables]`.
pub fn encode_graphql_req_bin(query: &str, operation_name: &str, variables: &[u8]) -> Vec<u8> {
    let qb = query.as_bytes();
    let ob = operation_name.as_bytes();
    let qn = qb.len().min(u16::MAX as usize);
    let on = ob.len().min(u16::MAX as usize);
    let mut out = Vec::with_capacity(1 + 2 + qn + 2 + on + 4 + variables.len());
    out.push(ZAP_WIRE_V1);
    out.extend_from_slice(&(qn as u16).to_le_bytes());
    out.extend_from_slice(&qb[..qn]);
    out.extend_from_slice(&(on as u16).to_le_bytes());
    out.extend_from_slice(&ob[..on]);
    out.extend_from_slice(&(variables.len() as u32).to_le_bytes());
    out.extend_from_slice(variables);
    out
}

/// Zero-copy decode of `MethodGraphQL (0x0020)`.
pub fn decode_graphql_req_bin(raw: &[u8]) -> io::Result<(&str, &str, &[u8])> {
    if raw.len() < 9 || raw[0] != ZAP_WIRE_V1 {
        return Err(bad_wire("bad GraphQL request frame"));
    }
    let qn = u16::from_le_bytes([raw[1], raw[2]]) as usize;
    if 3 + qn + 2 > raw.len() {
        return Err(bad_wire("truncated GraphQL query"));
    }
    let query = std::str::from_utf8(&raw[3..3 + qn]).map_err(|_| bad_wire("invalid UTF-8 query"))?;
    let mut off = 3 + qn;
    let on = u16::from_le_bytes([raw[off], raw[off + 1]]) as usize;
    if off + 2 + on + 4 > raw.len() {
        return Err(bad_wire("truncated GraphQL operationName"));
    }
    let op = std::str::from_utf8(&raw[off + 2..off + 2 + on]).map_err(|_| bad_wire("invalid UTF-8 op"))?;
    off += 2 + on;
    let vn = u32::from_le_bytes(raw[off..off + 4].try_into().unwrap()) as usize;
    if off + 4 + vn > raw.len() {
        return Err(bad_wire("truncated GraphQL variables"));
    }
    Ok((query, op, &raw[off + 4..off + 4 + vn]))
}

#[derive(Debug, Clone)]
struct CachedZapTicket {
    raw: Arc<[u8]>,
    expires_at: Instant,
    bearer: String,
}

/// Shared process-wide native binary `/v1/zap` client (`POST /v1/zap`, `application/x-zap`).
///
/// Reuses the single pooled HTTP/2 + TLS client (`hanzo_api::shared_http_client`),
/// tracks monotonic `AtomicU32` promise IDs, and transparently mints, caches,
/// refreshes, and falls back from stateless `"ZPT1"` binary session tickets.
pub struct ZapClient {
    zap_url: Result<String, (io::ErrorKind, String)>,
    http: reqwest::Client,
    next_promise: AtomicU32,
    ticket: Mutex<Option<CachedZapTicket>>,
    ticket_unsupported: AtomicBool,
    ticket_ttl: Duration,
    ticket_refresh_margin: Duration,
}

impl ZapClient {
    /// Returns the process-wide shared `ZapClient` for `api_base` (one per origin).
    pub fn shared(api_base: &str) -> Arc<Self> {
        static POOL: OnceLock<Mutex<HashMap<String, Arc<ZapClient>>>> = OnceLock::new();
        let trimmed = api_base.trim().trim_end_matches('/');
        let mut map = POOL.get_or_init(|| Mutex::new(HashMap::new())).lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = map.get(trimmed) {
            return Arc::clone(existing);
        }
        let client = Arc::new(Self::new(trimmed));
        map.insert(trimmed.to_string(), Arc::clone(&client));
        client
    }

    pub fn new(api_base: impl Into<String>) -> Self {
        Self::with_ticket_config(
            api_base,
            crate::hanzo_api::shared_http_client(),
            ZAP_TICKET_DEFAULT_TTL,
            ZAP_TICKET_REFRESH_MARGIN,
        )
    }

    pub fn with_ticket_config(
        api_base: impl Into<String>,
        http: reqwest::Client,
        ticket_ttl: Duration,
        ticket_refresh_margin: Duration,
    ) -> Self {
        let raw_base = api_base.into();
        let zap_url = match http_base_for(&raw_base) {
            Ok(base) => Ok(format!("{base}{CANONICAL_ZAP_PATH}")),
            Err(e) => Err((e.kind(), e.to_string())),
        };
        Self {
            zap_url,
            http,
            next_promise: AtomicU32::new(1),
            ticket: Mutex::new(None),
            ticket_unsupported: AtomicBool::new(false),
            ticket_ttl,
            ticket_refresh_margin,
        }
    }

    fn endpoint_url(&self) -> io::Result<&str> {
        match &self.zap_url {
            Ok(u) => Ok(u.as_str()),
            Err((kind, msg)) => Err(io::Error::new(*kind, msg.clone())),
        }
    }

    fn next_promise(&self) -> u32 {
        let p = self.next_promise.fetch_add(1, Ordering::Relaxed);
        if p == 0 {
            self.next_promise.fetch_add(1, Ordering::Relaxed)
        } else {
            p
        }
    }

    /// Inspects the cached ticket under a single lock, returning `(active_ticket, needs_refresh)`.
    fn ticket_state(&self, bearer: &str) -> (Option<Arc<[u8]>>, bool) {
        let now = Instant::now();
        let guard = self.ticket.lock().unwrap_or_else(|e| e.into_inner());
        match guard.as_ref() {
            Some(t) if t.bearer == bearer => {
                let active = (t.expires_at > now).then(|| Arc::clone(&t.raw));
                let needs_refresh = now + self.ticket_refresh_margin >= t.expires_at;
                (active, needs_refresh)
            }
            _ => (None, true),
        }
    }

    fn store_ticket(&self, bearer: &str, raw: &[u8]) {
        if !is_session_ticket(raw) {
            return;
        }
        let mut guard = self.ticket.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(CachedZapTicket {
            raw: Arc::from(raw),
            expires_at: Instant::now() + self.ticket_ttl,
            bearer: bearer.to_string(),
        });
    }

    async fn post_envelope(&self, url: &str, org: Option<&str>, env: Vec<u8>) -> io::Result<(u32, Vec<u8>)> {
        let mut req = self
            .http
            .post(url)
            .header(reqwest::header::CONTENT_TYPE, ZAP_CONTENT_TYPE)
            .body(env);
        if let Some(o) = org.filter(|s| !s.is_empty()) {
            req = req.header("X-Org-Id", o);
        }
        let resp = req.send().await.map_err(|e| io::Error::other(e.to_string()))?;
        let http_status = resp.status().as_u16();
        let bytes = resp.bytes().await.map_err(|e| io::Error::other(e.to_string()))?;
        if bytes.len() >= HEADER && &bytes[0..4] == MAGIC {
            let (status, _promise, body) = router_response_parts(&bytes)?;
            return Ok((status, body.to_vec()));
        }
        Ok((u32::from(http_status), bytes.to_vec()))
    }

    /// Sends one unary binary ZAP RPC over `POST /v1/zap` (`application/x-zap`),
    /// auto-minting and caching a stateless `"ZPT1"` ticket when supported and
    /// transparently retrying once with the IAM bearer on `401`.
    pub async fn call_http(
        &self,
        method: u32,
        bearer: &str,
        org: Option<&str>,
        payload: &[u8],
    ) -> io::Result<(u32, Vec<u8>)> {
        let url = self.endpoint_url()?;

        if method == METHOD_ZAP_TICKET {
            let env = router_request(method, self.next_promise(), bearer.as_bytes(), payload);
            let (st, body) = self.post_envelope(url, org, env).await?;
            if st == 200 && is_session_ticket(&body) {
                self.store_ticket(bearer, &body);
                self.ticket_unsupported.store(false, Ordering::Relaxed);
            }
            return Ok((st, body));
        }

        let (mut ticket, needs_refresh) = if bearer.is_empty() {
            (None, false)
        } else {
            self.ticket_state(bearer)
        };

        if needs_refresh && !self.ticket_unsupported.load(Ordering::Relaxed) {
            let t_env = router_request(METHOD_ZAP_TICKET, self.next_promise(), bearer.as_bytes(), &[]);
            if let Ok((st, body)) = self.post_envelope(url, org, t_env).await {
                if st == 200 && is_session_ticket(&body) {
                    self.store_ticket(bearer, &body);
                    ticket = Some(Arc::from(body));
                } else if matches!(st, 404 | 405 | 501) {
                    self.ticket_unsupported.store(true, Ordering::Relaxed);
                }
            }
        }

        let used_ticket = ticket.is_some();
        let cap = ticket.as_deref().unwrap_or(bearer.as_bytes());
        let env = router_request(method, self.next_promise(), cap, payload);
        let (st, body) = self.post_envelope(url, org, env).await?;
        if used_ticket && st == 401 {
            *self.ticket.lock().unwrap_or_else(|e| e.into_inner()) = None;
            let retry_env = router_request(method, self.next_promise(), bearer.as_bytes(), payload);
            return self.post_envelope(url, org, retry_env).await;
        }
        Ok((st, body))
    }

    /// Binary keepalive (`METHOD_ZAP_PING = 0x0002`) over `/v1/zap`.
    pub async fn ping(&self, bearer: &str) -> io::Result<(u32, Vec<u8>)> {
        self.call_http(METHOD_ZAP_PING, bearer, None, &[]).await
    }

    /// Invokes Cloud's MCP surface natively over binary `POST /v1/zap` (`METHOD_ZAP_MCP = 0x0021`).
    pub async fn call_mcp(
        &self,
        bearer: &str,
        org: Option<&str>,
        method: &str,
        params: &[u8],
    ) -> io::Result<(u32, Vec<u8>)> {
        let payload = encode_mcp_req_bin(method, params);
        self.call_http(METHOD_ZAP_MCP, bearer, org, &payload).await
    }

    /// Invokes Cloud's GraphQL surface natively over binary `POST /v1/zap` (`METHOD_ZAP_GRAPHQL = 0x0020`).
    pub async fn call_graphql(
        &self,
        bearer: &str,
        org: Option<&str>,
        query: &str,
        operation_name: &str,
        variables: &[u8],
    ) -> io::Result<(u32, Vec<u8>)> {
        let payload = encode_graphql_req_bin(query, operation_name, variables);
        self.call_http(METHOD_ZAP_GRAPHQL, bearer, org, &payload).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Built by the Go router (`zap-proto.io/go/rpc.BuildRequest` / `BuildResponse`).
    const REQ_FROM_GO: &str = "5a415000020000c810000000340000000100ffff090000000000000010000000060000000e00000002000000746f6b2e656e6869";
    const RESP_FROM_GO: &str = "5a415000020000c81000000029000000c800000009000000000000000800000005000000626f647921";

    fn unhex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn encode_matches_decode_cmd() {
        let b = encode("hanzo.act", &[("op".into(), "click".into()), ("selector".into(), "@e2".into())]);
        let mut want = vec![9, 0];
        want.extend_from_slice(b"hanzo.act");
        want.extend_from_slice(&[2, 0]);
        want.extend_from_slice(&[2, 0]);
        want.extend_from_slice(b"op");
        want.extend_from_slice(&[5, 0, 0, 0]);
        want.extend_from_slice(b"click");
        want.extend_from_slice(&[8, 0]);
        want.extend_from_slice(b"selector");
        want.extend_from_slice(&[3, 0, 0, 0]);
        want.extend_from_slice(b"@e2");
        assert_eq!(b, want);
    }

    #[test]
    fn router_envelopes_match_go_golden_vectors() {
        assert_eq!(router_request(0xFFFF0001, 9, b"tok.en", b"hi"), unhex(REQ_FROM_GO));
        assert_eq!(router_response(200, 9, b"body!"), unhex(RESP_FROM_GO));
        assert_eq!(
            router_request_parts(&unhex(REQ_FROM_GO)).unwrap(),
            (0xFFFF0001, 9, &b"tok.en"[..], &b"hi"[..])
        );
        assert_eq!(
            router_response_parts(&unhex(RESP_FROM_GO)).unwrap(),
            (200, 9, &b"body!"[..])
        );
    }

    #[test]
    fn mcp_and_graphql_binary_codecs_roundtrip() {
        let mcp = encode_mcp_req_bin("tools/list", br#"{"cursor":null}"#);
        let (m, p) = decode_mcp_req_bin(&mcp).unwrap();
        assert_eq!(m, "tools/list");
        assert_eq!(p, br#"{"cursor":null}"#);

        let gql = encode_graphql_req_bin("{ zap { wireVersion } }", "Q", br#"{"x":1}"#);
        let (q, op, vars) = decode_graphql_req_bin(&gql).unwrap();
        assert_eq!(q, "{ zap { wireVersion } }");
        assert_eq!(op, "Q");
        assert_eq!(vars, br#"{"x":1}"#);
    }

    #[test]
    fn http_base_for_rejects_plain_zap_fail_closed() {
        assert!(http_base_for("zap://api.hanzo.ai").is_err());
        assert!(http_base_for("ZAP://127.0.0.1:9650").is_err());
        assert!(http_base_for("zap+pq://").is_err());
        assert_eq!(http_base_for("zap+pq://api.hanzo.ai/").unwrap(), "https://api.hanzo.ai");
        assert_eq!(http_base_for("https://api.hanzo.ai/").unwrap(), "https://api.hanzo.ai");
    }

    #[tokio::test]
    async fn zap_client_mints_caches_and_recovers_zpt1_ticket_for_mcp() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen_caps = Arc::new(Mutex::new(Vec::<(u32, Vec<u8>)>::new()));
        let seen_clone = Arc::clone(&seen_caps);

        let server = tokio::spawn(async move {
            let mut ticket = b"ZPT1".to_vec();
            ticket.extend_from_slice(&[0xABu8; 32]);

            for step in 0..4usize {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut raw = Vec::new();
                let mut buf = [0u8; 4096];
                let body_start;
                let content_len;
                loop {
                    let n = sock.read(&mut buf).await.unwrap();
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&buf[..n]);
                    if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&raw[..pos]).to_string();
                        content_len = head
                            .lines()
                            .find_map(|l| {
                                let lo = l.to_ascii_lowercase();
                                lo.strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap())
                            })
                            .unwrap_or(0);
                        body_start = pos + 4;
                        while raw.len() < body_start + content_len {
                            let m = sock.read(&mut buf).await.unwrap();
                            if m == 0 {
                                break;
                            }
                            raw.extend_from_slice(&buf[..m]);
                        }
                        let req_env = &raw[body_start..body_start + content_len];
                        let (method, promise, cap, payload) = router_request_parts(req_env).unwrap();
                        seen_clone.lock().unwrap().push((method, cap.to_vec()));

                        let resp_env = match (step, method) {
                            (0, METHOD_ZAP_TICKET) => router_response(200, promise, &ticket),
                            (1, METHOD_ZAP_MCP) => {
                                let (rpc_m, _) = decode_mcp_req_bin(payload).unwrap();
                                assert_eq!(rpc_m, "tools/call");
                                router_response(200, promise, br#"{"result":{"ok":true}}"#)
                            }
                            (2, METHOD_ZAP_MCP) => {
                                // Simulate expired/rotated ticket -> server returns 401
                                router_response(401, promise, b"ticket expired")
                            }
                            (3, METHOD_ZAP_MCP) => {
                                // Client retries with original bearer
                                assert_eq!(cap, b"sk-test-bearer");
                                router_response(200, promise, br#"{"result":{"recovered":true}}"#)
                            }
                            other => panic!("unexpected step/method: {other:?}"),
                        };
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: {ZAP_CONTENT_TYPE}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            resp_env.len()
                        );
                        sock.write_all(hdr.as_bytes()).await.unwrap();
                        sock.write_all(&resp_env).await.unwrap();
                        break;
                    }
                }
            }
        });

        let client = ZapClient::with_ticket_config(
            format!("http://{addr}"),
            reqwest::Client::new(),
            Duration::from_secs(300),
            Duration::from_secs(60),
        );

        let (st1, b1) = client
            .call_mcp("sk-test-bearer", Some("hanzo"), "tools/call", br#"{"name":"iam"}"#)
            .await
            .unwrap();
        assert_eq!(st1, 200);
        assert_eq!(b1, br#"{"result":{"ok":true}}"#);

        // Second call reuses cached ZPT1 ticket, hits 401, and transparently retries with bearer.
        let (st2, b2) = client
            .call_mcp("sk-test-bearer", None, "tools/call", br#"{"name":"iam"}"#)
            .await
            .unwrap();
        assert_eq!(st2, 200);
        assert_eq!(b2, br#"{"result":{"recovered":true}}"#);

        server.await.unwrap();
        let caps = seen_caps.lock().unwrap();
        assert_eq!(caps.len(), 4);
        assert_eq!(caps[0].0, METHOD_ZAP_TICKET);
        assert_eq!(caps[0].1, b"sk-test-bearer");
        assert_eq!(caps[1].0, METHOD_ZAP_MCP);
        assert!(is_session_ticket(&caps[1].1), "call 1 must present ZPT1 ticket");
        assert_eq!(caps[2].0, METHOD_ZAP_MCP);
        assert!(is_session_ticket(&caps[2].1), "call 2 must present cached ZPT1 ticket");
        assert_eq!(caps[3].0, METHOD_ZAP_MCP);
        assert_eq!(caps[3].1, b"sk-test-bearer", "401 retry must fall back to IAM bearer");
    }
}
