//! A local MCP plugin package, and the proof that it is the listing its publisher signed.
//!
//! The manifest is HIP-1335's one listing manifest (`kind`, `name`, `version`, `title`, `summary`,
//! `publisher`, `permissions`, `artifact`), not a second one. A local package adds two things,
//! proposed to HIP-1335 as an amendment alongside hanzoai/hips#45 (HIP-1471):
//!
//! - `artifact.files`: every file of a package directory by path and SHA-256. `artifact.hash` is
//!   the SHA-256 of the canonical JSON of `artifact.files` and `artifact.size` their total bytes,
//!   so "the bytes match the hash" keeps its HIP-1335 meaning for a directory.
//! - `mcp`: how the sandbox launches it (`command`, `args`), what it `requires` (a program on PATH,
//!   or a listing pinned as HIP-1471's `listingRef`), its non-secret `env`, the `secrets` it reads
//!   (HIP-1471 §2.11 declarations, by name; never a value), and the MCP `tools` it serves with the
//!   permissions each needs, a subset of the listing's.
//!
//! and a detached `hanzo-listing.sig`: an ed25519 signature over the manifest's canonical form
//! (HIP-1471 §3: RFC 8785 over integers and NFC strings, duplicate members refused) by a
//! publisher key the person trusts, which is what lets install verify provenance offline.
//!
//! Nothing else may be in the package: a file the manifest does not name, a symlink, a path that
//! climbs out, a digest that does not match, an untrusted key or a signature that does not verify
//! each reject the whole package before a byte of it is copied or run.

use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path};

use hanzo_actions::redact::secret;

pub const MANIFEST: &str = "hanzo-listing.json";
pub const SIGNATURE: &str = "hanzo-listing.sig";

const MAX_FILE: u64 = 64 * 1024 * 1024;
const MAX_PACKAGE: u64 = 256 * 1024 * 1024;

/// HIP-1335's listing manifest, with the local-package amendment.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    /// `plugin`: HIP-1335's first plugin form, an MCP server a sandbox launches.
    pub kind: String,
    /// One lowercase path segment; the `app` its secrets are addressed under (HIP-0136).
    pub name: String,
    pub version: String,
    pub title: String,
    pub summary: String,
    /// The publisher's IAM org id.
    pub publisher: String,
    /// What the listing asks, in HIP-1335's one permission vocabulary.
    pub permissions: Vec<String>,
    pub artifact: Artifact,
    pub mcp: Mcp,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Artifact {
    /// `sha256:<hex>` of the canonical JSON of `files`.
    pub hash: String,
    /// Total bytes of `files`.
    pub size: u64,
    /// Every file in the package, by package-relative path, as `sha256:<hex>`.
    pub files: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Mcp {
    /// A file the package lists (`bin/server`), or a program named in `requires` (`python3`).
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub requires: Vec<Requirement>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub secrets: Vec<SecretDecl>,
    pub tools: Vec<ToolDecl>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ToolDecl {
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// What a call needs beyond `sandbox`; a subset of the listing's `permissions`.
    #[serde(default)]
    pub permissions: Vec<String>,
}

/// HIP-1471 §2.11: a secret the app reads, by name. Its value lives at
/// `<org>/<app>/<NAME>@<env>` (HIP-0136) and is never in a manifest.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SecretDecl {
    pub name: String,
    pub required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// A program on PATH, or another listing pinned exactly as HIP-1471's `listingRef`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Requirement {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listing: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Signature {
    pub key_id: String,
    pub alg: String,
    /// Base64 of the 64-byte ed25519 signature over [`canonical`] of the manifest.
    pub sig: String,
}

/// The publisher keys a person chose to trust (`<root>/trust/keys.json`). Only a person adds one;
/// the agent-facing surface lists them and nothing more.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TrustStore {
    #[serde(default)]
    pub keys: Vec<TrustedKey>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrustedKey {
    pub id: String,
    /// Base64 of the 32-byte ed25519 public key.
    pub ed25519: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// Why a package was refused: a stable code a client can branch on, and a sentence.
#[derive(Debug, Clone, PartialEq)]
pub struct Rejection {
    pub code: &'static str,
    pub reason: String,
}

impl Rejection {
    pub fn new(code: &'static str, reason: impl Into<String>) -> Self {
        Self { code, reason: reason.into() }
    }
}

impl std::fmt::Display for Rejection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.reason)
    }
}

/// A package whose signature, digests and declarations all held.
#[derive(Debug, Clone)]
pub struct Verified {
    pub manifest: Manifest,
    /// The raw manifest and signature, kept so an installed copy re-verifies the same way.
    pub manifest_bytes: Vec<u8>,
    pub signature_bytes: Vec<u8>,
    pub key_id: String,
    /// `artifact.hash`: the identity of exactly these bytes, as HIP-1471 pins a listing.
    pub digest: String,
    /// `sha256:` of the canonical manifest.
    pub manifest_digest: String,
    /// The listed files' bytes, as hashed: what install writes is what was checked.
    pub files: Vec<(String, Vec<u8>)>,
}

pub use super::jcs::canonical;

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// `artifact.hash` for a `files` map: the HIP-1471 digest of it.
pub fn files_hash(files: &BTreeMap<String, String>) -> String {
    super::jcs::digest(&serde_json::to_value(files).unwrap_or(Value::Null))
}

/// Why a permission a local plugin may ask cannot be honoured, as HIP-1471's plan names a
/// disabled capability; `None` when it can be. A listing that asks one still installs
/// ("disable, don't fail"): the tools that need it report themselves unavailable.
///
/// A sandboxed local tool's effective egress is deny with no hosts in every mode: no policy
/// layer here opens it (only platform and organization layers may, HIP-1471 §8), and holding a
/// process to one host is HIP-0143's boundary, not this one. So `network:` and `connector:` are
/// `egress-closed` everywhere; `spend` is refused because nothing from the market draws on the
/// installer's balance (HIP-1335).
pub fn unavailable(permission: &str, _mode: super::state::Mode) -> Option<String> {
    if permission.starts_with("network:") || permission.starts_with("connector:") {
        return Some(format!("egress-closed:{permission}"));
    }
    if permission == "spend" {
        return Some(format!("local-plugin-unsupported:{permission}"));
    }
    None
}

/// HIP-1471 `id`: one lowercase path segment.
pub fn id_ok(id: &str) -> bool {
    let mut c = id.chars();
    c.next().is_some_and(|f| f.is_ascii_lowercase())
        && id.len() <= 63
        && c.all(|x| x.is_ascii_lowercase() || x.is_ascii_digit() || x == '-')
}

/// HIP-1471 `semver`.
pub fn semver_ok(v: &str) -> bool {
    let (core, pre) = match v.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (v, None),
    };
    let nums: Vec<&str> = core.split('.').collect();
    let num = |n: &&str| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()) && (n.len() == 1 || !n.starts_with('0'));
    nums.len() == 3
        && nums.iter().all(num)
        && pre.is_none_or(|p| p.split('.').all(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')))
}

/// Orders two semver strings (precedence per semver 2.0.0 §11); unparsable sorts lowest.
pub fn semver_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    fn split(v: &str) -> Option<([u64; 3], Option<Vec<String>>)> {
        if !semver_ok(v) {
            return None;
        }
        let (core, pre) = match v.split_once('-') {
            Some((c, p)) => (c, Some(p.split('.').map(str::to_string).collect())),
            None => (v, None),
        };
        let n: Vec<u64> = core.split('.').map(|x| x.parse().unwrap_or(0)).collect();
        Some(([n[0], n[1], n[2]], pre))
    }
    match (split(a), split(b)) {
        (None, None) => Ordering::Equal,
        (None, _) => Ordering::Less,
        (_, None) => Ordering::Greater,
        (Some((ca, pa)), Some((cb, pb))) => ca.cmp(&cb).then_with(|| match (pa, pb) {
            (None, None) => Ordering::Equal,
            (None, Some(_)) => Ordering::Greater,
            (Some(_), None) => Ordering::Less,
            (Some(x), Some(y)) => {
                for (i, j) in x.iter().zip(y.iter()) {
                    let o = match (i.parse::<u64>(), j.parse::<u64>()) {
                        (Ok(m), Ok(n)) => m.cmp(&n),
                        (Ok(_), Err(_)) => Ordering::Less,
                        (Err(_), Ok(_)) => Ordering::Greater,
                        _ => i.cmp(j),
                    };
                    if o != Ordering::Equal {
                        return o;
                    }
                }
                x.len().cmp(&y.len())
            }
        }),
    }
}

/// HIP-1471 `digest`.
pub fn digest_ok(d: &str) -> bool {
    d.strip_prefix("sha256:").is_some_and(|h| h.len() == 64 && h.chars().all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)))
}

/// HIP-1335's one permission vocabulary, exactly HIP-1471's `#/$defs/grant` pattern.
pub fn permission_ok(p: &str) -> bool {
    let label = |s: &str| {
        !s.is_empty()
            && s.len() <= 63
            && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
            && !s.starts_with('-')
            && !s.ends_with('-')
    };
    if p == "spend" || p == "sandbox" {
        return true;
    }
    if let Some(app) = p.strip_prefix("read:").or_else(|| p.strip_prefix("write:")) {
        return id_ok(app);
    }
    if let Some(provider) = p.strip_prefix("connector:") {
        return provider.chars().next().is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
            && provider.len() <= 63
            && provider.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    }
    if let Some(host) = p.strip_prefix("network:") {
        let labels: Vec<&str> = host.split('.').collect();
        return labels.len() >= 2 && labels.iter().all(|l| label(l));
    }
    false
}

fn tool_name_ok(n: &str) -> bool {
    !n.is_empty() && n.len() <= 64 && n.chars().all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c))
}

fn program_ok(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= 64
        && n != "."
        && n != ".."
        && n.chars().all(|c| c.is_ascii_alphanumeric() || "_.+-".contains(c))
}

/// HIP-1471's secret name.
fn secret_name_ok(n: &str) -> bool {
    n.chars().next().is_some_and(|c| c.is_ascii_uppercase())
        && n.len() <= 63
        && n.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

fn env_name_ok(n: &str) -> bool {
    n.chars().next().is_some_and(|c| c.is_ascii_uppercase() || c == '_')
        && n.len() <= 64
        && n.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

/// Variables that change what code runs or where it reads from; a manifest may not set them.
fn env_reserved(n: &str) -> bool {
    matches!(
        n,
        "PATH"
            | "HOME"
            | "TMPDIR"
            | "NODE_OPTIONS"
            | "NODE_PATH"
            | "PYTHONPATH"
            | "PYTHONSTARTUP"
            | "PYTHONHOME"
            | "PYTHONUSERBASE"
            | "PERL5OPT"
            | "PERL5LIB"
            | "RUBYOPT"
            | "RUBYLIB"
            | "JAVA_TOOL_OPTIONS"
            | "_JAVA_OPTIONS"
            | "JDK_JAVA_OPTIONS"
            | "BASH_ENV"
            | "ENV"
            | "ZDOTDIR"
            | "SHELLOPTS"
            | "BASHOPTS"
            | "PROMPT_COMMAND"
            | "IFS"
            | "GCONV_PATH"
            | "LOCPATH"
            | "GIT_SSH_COMMAND"
            | "GIT_EXEC_PATH"
            | "RUSTC_WRAPPER"
    ) || n.starts_with("LD_")
        || n.starts_with("DYLD_")
        || n.starts_with("HANZO_")
}

/// A package-relative path made only of plain names.
fn rel_ok(p: &str) -> bool {
    if p.is_empty() || p.len() > 512 || p.contains('\\') || p.contains('\0') {
        return false;
    }
    Path::new(p).components().all(|c| matches!(c, Component::Normal(_)))
}

/// Every string in `v`, for the credential-shape sweep (HIP-1471 WB006).
fn strings(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::String(s) => out.push(s.clone()),
        Value::Array(a) => a.iter().for_each(|x| strings(x, out)),
        Value::Object(m) => m.iter().for_each(|(k, x)| {
            out.push(k.clone());
            strings(x, out)
        }),
        _ => {}
    }
}

/// Checks the manifest's own declarations, after its signature has held.
pub fn validate(m: &Manifest, raw: &Value) -> Result<(), Rejection> {
    let bad = |r: String| Err(Rejection::new("INVALID_MANIFEST", r));
    let mut all = Vec::new();
    strings(raw, &mut all);
    if let Some(shape) = all.iter().find_map(|s| super::shapes::credential(s)) {
        return Err(Rejection::new("RAW_SECRET", format!("the manifest holds a string shaped like a credential ({shape}, HIP-1471 WB006); declare secrets by name")));
    }
    if m.kind != "plugin" {
        return bad(format!("kind {:?}: a local MCP package is a HIP-1335 plugin", m.kind));
    }
    if !id_ok(&m.name) {
        return bad(format!("name {:?} is not one lowercase path segment", m.name));
    }
    if !semver_ok(&m.version) {
        return bad(format!("version {:?} is not semver", m.version));
    }
    if m.title.trim().is_empty() || m.title.len() > 128 || m.summary.trim().is_empty() || m.summary.len() > 512 {
        return bad("title (1-128) and summary (1-512) are required".into());
    }
    if !id_ok(&m.publisher) {
        return bad(format!("publisher {:?} is not an org id", m.publisher));
    }

    let asked: BTreeSet<&str> = m.permissions.iter().map(String::as_str).collect();
    if let Some(p) = m.permissions.iter().find(|p| !permission_ok(p)) {
        return bad(format!("permission {p:?} is not in HIP-1335's vocabulary"));
    }
    if !asked.contains("sandbox") {
        return bad("a local plugin runs code, so it asks `sandbox`".into());
    }

    let files = &m.artifact.files;
    let mut folded_paths = BTreeSet::new();
    for (path, digest) in files {
        if !rel_ok(path) || path == MANIFEST || path == SIGNATURE {
            return bad(format!("file {path:?} is not a plain path inside the package"));
        }
        if !folded_paths.insert(path.to_ascii_lowercase()) {
            return bad(format!("file {path:?} collides case-insensitively with another file in artifact.files"));
        }
        if !digest_ok(digest) {
            return bad(format!("file {path:?}: digest must be sha256:<64 lowercase hex>"));
        }
    }
    if files_hash(files) != m.artifact.hash {
        return Err(Rejection::new("DIGEST_MISMATCH", "artifact.hash is not the hash of artifact.files"));
    }

    let mcp = &m.mcp;
    let programs: BTreeSet<&str> = mcp.requires.iter().filter_map(|r| r.program.as_deref()).collect();
    if mcp.command.contains('/') {
        if !files.contains_key(&mcp.command) {
            return bad(format!("mcp.command {:?} is not a file the package lists", mcp.command));
        }
    } else if !programs.contains(mcp.command.as_str()) {
        return bad(format!("mcp.command {:?} is neither a listed file nor a required program", mcp.command));
    }
    for r in &mcp.requires {
        let ok = match (&r.program, &r.listing) {
            (Some(p), None) => r.version.is_none() && r.digest.is_none() && program_ok(p),
            (None, Some(l)) => id_ok(l) && r.version.as_deref().is_some_and(semver_ok) && r.digest.as_deref().is_some_and(digest_ok),
            _ => false,
        };
        if !ok {
            return bad(format!("requirement {r:?}: a program, or a listing pinned by version and digest"));
        }
    }
    for (name, value) in &mcp.env {
        if !env_name_ok(name) || env_reserved(name) {
            return bad(format!("env {name:?} may not be set by a package"));
        }
        if secret(name) || super::shapes::credential(value).is_some() {
            return Err(Rejection::new("RAW_SECRET", format!("env {name} reads as a credential; declare it under mcp.secrets by name")));
        }
    }
    let mut names = BTreeSet::new();
    for s in &mcp.secrets {
        if !secret_name_ok(&s.name) || env_reserved(&s.name) || mcp.env.contains_key(&s.name) || !names.insert(s.name.as_str()) {
            return bad(format!("secret {:?} is not a HIP-1471 secret name, or repeats", s.name));
        }
    }
    if mcp.tools.is_empty() {
        return bad("a package serves at least one tool".into());
    }
    let mut seen = BTreeSet::new();
    for t in &mcp.tools {
        if !tool_name_ok(&t.name) || !seen.insert(t.name.as_str()) {
            return bad(format!("tool name {:?} is invalid or repeated", t.name));
        }
        if let Some(p) = t.permissions.iter().find(|p| !asked.contains(p.as_str())) {
            return bad(format!("tool {} needs {p}, which the listing does not ask", t.name));
        }
    }
    Ok(())
}

/// Verifies `sig` over `manifest_bytes` against `trust`, then the manifest's declarations.
pub fn verify_signed(manifest_bytes: &[u8], signature_bytes: &[u8], trust: &TrustStore) -> Result<(Manifest, String), Rejection> {
    let value: Value = super::jcs::parse(manifest_bytes)
        .map_err(|e| Rejection::new("INVALID_MANIFEST", format!("{MANIFEST} is not canonicalizable JSON (HIP-1471 section 3): {e}")))?;
    let sig: Signature = serde_json::from_slice(signature_bytes)
        .map_err(|e| Rejection::new("BAD_SIGNATURE", format!("{SIGNATURE} is not a signature record: {e}")))?;
    if sig.alg != "ed25519" {
        return Err(Rejection::new("BAD_SIGNATURE", format!("alg {} is not ed25519", sig.alg)));
    }
    let key = trust
        .keys
        .iter()
        .find(|k| k.id == sig.key_id)
        .ok_or_else(|| Rejection::new("UNTRUSTED_KEY", format!("signed by {:?}, a key this machine does not trust", sig.key_id)))?;
    let b64 = base64::engine::general_purpose::STANDARD;
    let public = b64
        .decode(key.ed25519.trim())
        .map_err(|_| Rejection::new("UNTRUSTED_KEY", format!("trusted key {} is not base64", key.id)))?;
    let signature = b64.decode(sig.sig.trim()).map_err(|_| Rejection::new("BAD_SIGNATURE", "signature is not base64"))?;
    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, &public)
        .verify(canonical(&value).as_bytes(), &signature)
        .map_err(|_| Rejection::new("BAD_SIGNATURE", format!("signature does not verify against key {}", key.id)))?;
    let manifest: Manifest = serde_json::from_value(value.clone()).map_err(|e| Rejection::new("INVALID_MANIFEST", format!("{MANIFEST}: {e}")))?;
    validate(&manifest, &value)?;
    Ok((manifest, sig.key_id))
}

const MAX_MANIFEST: u64 = 1024 * 1024;
const MAX_SIGNATURE: u64 = 64 * 1024;

/// Reads a regular file without following a symlink, verifying `(dev, ino)` between `lstat`
/// and `fstat` on Unix and enforcing `max_bytes` on the opened descriptor so a TOCTOU swap or
/// oversized file cannot slip past.
fn read_regular_nofollow(path: &Path, label: &str, max_bytes: u64) -> Result<Vec<u8>, Rejection> {
    use std::io::Read;
    let lmeta = std::fs::symlink_metadata(path)
        .map_err(|e| Rejection::new("INVALID_PACKAGE", format!("{label}: {e}")))?;
    if lmeta.file_type().is_symlink() || !lmeta.file_type().is_file() {
        return Err(Rejection::new("INVALID_PACKAGE", format!("{label} is not a regular file")));
    }
    if lmeta.len() > max_bytes {
        return Err(Rejection::new("INVALID_PACKAGE", format!("{label}: exceeds size limits")));
    }
    let file = std::fs::File::open(path)
        .map_err(|e| Rejection::new("INVALID_PACKAGE", format!("{label}: {e}")))?;
    let fmeta = file
        .metadata()
        .map_err(|e| Rejection::new("INVALID_PACKAGE", format!("{label}: {e}")))?;
    if !fmeta.file_type().is_file() {
        return Err(Rejection::new("INVALID_PACKAGE", format!("{label} is not a regular file")));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if lmeta.dev() != fmeta.dev() || lmeta.ino() != fmeta.ino() {
            return Err(Rejection::new("INVALID_PACKAGE", format!("{label} changed while being verified")));
        }
    }
    if fmeta.len() > max_bytes {
        return Err(Rejection::new("INVALID_PACKAGE", format!("{label}: exceeds size limits")));
    }
    let mut buf = Vec::with_capacity(fmeta.len().min(max_bytes) as usize);
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|e| Rejection::new("INVALID_PACKAGE", format!("{label}: {e}")))?;
    if buf.len() as u64 > max_bytes {
        return Err(Rejection::new("INVALID_PACKAGE", format!("{label}: exceeds size limits")));
    }
    Ok(buf)
}

/// Verifies the package directory `dir`: signature, declarations, and that the directory holds
/// exactly the listed files with exactly the listed digests and total size.
pub fn verify_dir(dir: &Path, trust: &TrustStore) -> Result<Verified, Rejection> {
    let manifest_bytes = read_regular_nofollow(&dir.join(MANIFEST), MANIFEST, MAX_MANIFEST)?;
    let signature_bytes = read_regular_nofollow(&dir.join(SIGNATURE), SIGNATURE, MAX_SIGNATURE)?;
    let (manifest, key_id) = verify_signed(&manifest_bytes, &signature_bytes, trust)?;
    let listed = &manifest.artifact.files;

    let mut found = BTreeSet::new();
    let mut total = 0u64;
    for entry in walkdir::WalkDir::new(dir).follow_links(false).min_depth(1) {
        let entry = entry.map_err(|e| Rejection::new("INVALID_PACKAGE", e.to_string()))?;
        let rel = entry
            .path()
            .strip_prefix(dir)
            .map_err(|_| Rejection::new("INVALID_PACKAGE", "path outside package"))?
            .to_string_lossy()
            .replace('\\', "/");
        let ft = entry.file_type();
        if ft.is_symlink() {
            return Err(Rejection::new("INVALID_PACKAGE", format!("{rel} is a symlink; a package holds plain files")));
        }
        if ft.is_dir() || rel == MANIFEST || rel == SIGNATURE {
            continue;
        }
        if !ft.is_file() {
            return Err(Rejection::new("INVALID_PACKAGE", format!("{rel} is not a regular file; a package holds plain files")));
        }
        if !listed.contains_key(&rel) {
            return Err(Rejection::new("UNLISTED_FILE", format!("{rel} is in the package but not in artifact.files")));
        }
        let len = entry.metadata().map(|m| m.len()).unwrap_or(u64::MAX);
        total = total.saturating_add(len);
        if len > MAX_FILE || total > MAX_PACKAGE {
            return Err(Rejection::new("INVALID_PACKAGE", format!("{rel}: package exceeds size limits")));
        }
        found.insert(rel);
    }
    let mut files = Vec::with_capacity(listed.len());
    let mut size = 0u64;
    for (rel, want) in listed {
        if !found.contains(rel) {
            return Err(Rejection::new("MISSING_FILE", format!("{rel} is listed but not in the package")));
        }
        let bytes = read_regular_nofollow(&dir.join(rel), rel, MAX_FILE)?;
        size = size.saturating_add(bytes.len() as u64);
        if size > MAX_PACKAGE {
            return Err(Rejection::new("INVALID_PACKAGE", format!("{rel}: package exceeds size limits")));
        }
        let got = format!("sha256:{}", sha256_hex(&bytes));
        if &got != want {
            return Err(Rejection::new("DIGEST_MISMATCH", format!("{rel} is {got}, the manifest says {want}")));
        }
        files.push((rel.clone(), bytes));
    }
    if size != manifest.artifact.size {
        return Err(Rejection::new("DIGEST_MISMATCH", format!("the files total {size} bytes, artifact.size says {}", manifest.artifact.size)));
    }
    let digest = manifest.artifact.hash.clone();
    let raw = super::jcs::parse(&manifest_bytes).map_err(|e| Rejection::new("INVALID_MANIFEST", e))?;
    let manifest_digest = super::jcs::digest(&raw);
    Ok(Verified { manifest, manifest_bytes, signature_bytes, key_id, digest, manifest_digest, files })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn canonical_sorts_keys_at_every_depth() {
        let a = json!({"b": 1, "a": {"y": [3, {"d": 0, "c": 1}], "x": "s"}});
        assert_eq!(canonical(&a), r#"{"a":{"x":"s","y":[3,{"c":1,"d":0}]},"b":1}"#);
    }

    #[test]
    fn the_permission_vocabulary_is_hip_1335s_and_nothing_else() {
        for ok in ["read:mail", "write:base", "spend", "sandbox", "connector:google", "network:api.example.com"] {
            assert!(permission_ok(ok), "{ok}");
        }
        for bad in ["tool:notes:read", "egress:notes", "read:Mail", "network:localhost", "connector:", "admin", "read:"] {
            assert!(!permission_ok(bad), "{bad}");
        }
    }

    #[test]
    fn versions_are_semver_and_names_are_one_segment() {
        assert!(semver_ok("1.0.0") && semver_ok("2.10.3-rc.1"));
        assert!(!semver_ok("1.0") && !semver_ok("01.0.0") && !semver_ok("latest") && !semver_ok("1.0.0-"));
        assert!(id_ok("notes") && id_ok("acme-notes"));
        assert!(!id_ok("acme.notes") && !id_ok("-x") && !id_ok("Notes") && !id_ok("../x"));
    }

    #[test]
    fn semver_precedence() {
        use std::cmp::Ordering::*;
        assert_eq!(semver_cmp("1.0.0", "2.0.0"), Less);
        assert_eq!(semver_cmp("1.10.0", "1.9.0"), Greater);
        assert_eq!(semver_cmp("1.0.0-rc.1", "1.0.0"), Less);
        assert_eq!(semver_cmp("1.0.0-rc.2", "1.0.0-rc.10"), Less);
        assert_eq!(semver_cmp("1.0.0", "1.0.0"), Equal);
    }

    #[test]
    fn package_paths_cannot_climb_out() {
        assert!(rel_ok("bin/server"));
        assert!(!rel_ok("../server"));
        assert!(!rel_ok("/bin/sh"));
        assert!(!rel_ok("bin/../../x"));
        assert!(!rel_ok("a\\b"));
    }
}
