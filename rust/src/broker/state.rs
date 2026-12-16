//! What the broker remembers, under `<root>/broker` (root is `$HANZO_HOME`, else `~/.hanzo`):
//! the policy mode, the installed tools, the consent requests, the grants a person made, the
//! cloud connections it knows of, and the audit chain. Every file is written whole to a
//! temporary name and renamed over the old one, under one lock, so two MCP processes never
//! interleave a write.

use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// HIP-1471 §7's deployment modes, as they bear on the broker. Until a person chooses, the mode is
/// `local`: nothing leaves the machine by default.
///
/// - `local`: the device only. Local tools run with no network; no connection reaches the
///   cloud; secrets come from the device's own sealed store (the OS keychain).
/// - `hybrid`: the device by default, named capabilities in Hanzo Cloud by consented grant.
///   Connections run through Hanzo Cloud's broker; secrets from the device.
/// - `sovereign`: infrastructure the operator controls, no Hanzo-hosted dependency at run time.
///   Hanzo Cloud's connection broker is such a dependency, so connections are unavailable;
///   secrets from the operator's KMS (`HANZO_KMS_URL`).
/// - `cloud`: Hanzo Cloud; connections through its broker; secrets from KMS.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Local,
    Hybrid,
    Sovereign,
    Cloud,
}

impl Mode {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "local" => Some(Mode::Local),
            "hybrid" => Some(Mode::Hybrid),
            "sovereign" => Some(Mode::Sovereign),
            "cloud" => Some(Mode::Cloud),
            _ => None,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Local => "local",
            Mode::Hybrid => "hybrid",
            Mode::Sovereign => "sovereign",
            Mode::Cloud => "cloud",
        }
    }
    /// Whether Hanzo Cloud's connection broker may be reached.
    pub fn connections(self) -> bool {
        matches!(self, Mode::Hybrid | Mode::Cloud)
    }
    /// Whether secrets come from the device's sealed store (else from KMS).
    pub fn device_secrets(self) -> bool {
        matches!(self, Mode::Local | Mode::Hybrid)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Policy {
    #[serde(default)]
    pub mode: Mode,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Installed {
    /// The listing's `name`.
    pub name: String,
    pub version: String,
    /// `artifact.hash`: the files.
    pub digest: String,
    /// `sha256:` of the canonical manifest: the declarations a person consented against.
    pub manifest: String,
    /// The publisher org and the key that signed it; a name stays with them.
    #[serde(default)]
    pub publisher: String,
    pub key_id: String,
    pub installed_at: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Registry {
    #[serde(default)]
    pub tools: Vec<Installed>,
    /// Who each listing name belongs to, kept after an uninstall.
    #[serde(default)]
    pub owners: Vec<Owner>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Owner {
    pub name: String,
    pub publisher: String,
    pub key_id: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum RequestStatus {
    Pending,
    Approved,
    Denied,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConsentRequest {
    pub id: String,
    pub agent: String,
    /// The installed listing the permissions are for; none for a connector.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listing: Option<String>,
    pub permissions: Vec<String>,
    /// The release asked about (the installed manifest's digest); none for a connector.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release: Option<String>,
    /// What a person is shown beside the permissions: the secrets the listing would read.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secrets: Vec<String>,
    pub reason: String,
    pub created_at: String,
    pub status: RequestStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_at: Option<String>,
    /// Seconds a grant made from this request lasts; `None` until revoked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl_secs: Option<u64>,
}

/// HIP-1335's delegation: a narrower grant, to one agent, for one listing (or none, for a
/// connector), with an expiry.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Grant {
    pub agent: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listing: Option<String>,
    pub permission: String,
    /// The release consented to: the installed manifest's digest when the person approved. An
    /// upgrade, a downgrade or another publisher's package under the same name is a different
    /// release and needs a new consent. None for a connector.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release: Option<String>,
    pub granted_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    /// The consent request it came from.
    pub request: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Consent {
    #[serde(default)]
    pub requests: Vec<ConsentRequest>,
    #[serde(default)]
    pub grants: Vec<Grant>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ConnectionStatus {
    Pending,
    Active,
    Revoked,
}

/// A connection to an outside account, held by Hanzo Cloud's broker. The token stays there:
/// this record is its id, provider and when it expires, nothing that unlocks it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Connection {
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub status: ConnectionStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    /// The device flow the person is completing, while `pending`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flow: Option<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Connections {
    #[serde(default)]
    pub connections: Vec<Connection>,
}

pub fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

pub fn expired(at: &Option<String>) -> bool {
    match at.as_deref().map(chrono::DateTime::parse_from_rfc3339) {
        Some(Ok(t)) => t <= chrono::Utc::now(),
        // An expiry nobody can read is an expiry that has passed.
        Some(Err(_)) => true,
        None => false,
    }
}

/// The broker's directories.
#[derive(Debug, Clone)]
pub struct Paths {
    pub root: PathBuf,
}

impl Paths {
    /// `$HANZO_HOME`, else `~/.hanzo`.
    pub fn from_env() -> Self {
        let root = std::env::var_os("HANZO_HOME")
            .map(PathBuf::from)
            .filter(|p| !p.as_os_str().is_empty())
            .or_else(|| dirs::home_dir().map(|h| h.join(".hanzo")))
            .unwrap_or_else(|| PathBuf::from(".hanzo"));
        Self { root }
    }
    pub fn at(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }
    pub fn broker(&self) -> PathBuf {
        self.root.join("broker")
    }
    pub fn tools(&self) -> PathBuf {
        self.root.join("tools")
    }
    pub fn tool_dir(&self, name: &str, version: &str) -> PathBuf {
        self.tools().join(name).join(version)
    }
    /// Where a tool may keep its own data; its HOME and working directory when it runs.
    pub fn tool_data(&self, name: &str) -> PathBuf {
        self.tools().join(name).join(".data")
    }
    pub fn trust(&self) -> PathBuf {
        self.root.join("trust").join("keys.json")
    }
    pub fn policy(&self) -> PathBuf {
        self.broker().join("policy.json")
    }
    pub fn registry(&self) -> PathBuf {
        self.broker().join("registry.json")
    }
    pub fn consent(&self) -> PathBuf {
        self.broker().join("consent.json")
    }
    pub fn connections(&self) -> PathBuf {
        self.broker().join("connections.json")
    }
    pub fn audit(&self) -> PathBuf {
        self.broker().join("audit.jsonl")
    }
    fn lock(&self) -> PathBuf {
        self.broker().join(".lock")
    }

    /// The directories only the broker writes: its state, the trusted keys, the installed tools.
    pub fn held(&self) -> [PathBuf; 3] {
        [self.broker(), self.root.join("trust"), self.tools()]
    }

    /// Whether `path` is, or (with `whole`) contains, state only the broker may write. The path
    /// is resolved as the kernel would ([`resolved`]): a symlink elsewhere that points in here,
    /// or a `..` that climbs back in, is in here. On macOS and Windows (case-insensitive
    /// filesystems by default), comparison is case-insensitive so `~/.hanzo/Trust/keys.json`
    /// cannot bypass protection before `trust/` exists.
    pub fn protects(&self, path: &Path, whole: bool) -> bool {
        self.protects_with_case(path, whole, cfg!(any(target_os = "macos", target_os = "windows")))
    }

    /// Like [`Self::protects`], with explicit case-sensitivity control for testing.
    pub fn protects_with_case(&self, path: &Path, whole: bool, case_insensitive: bool) -> bool {
        let target = resolved(path);
        self.held().iter().map(|d| resolved(d)).any(|d| {
            if case_insensitive {
                starts_with_folded(&target, &d) || (whole && starts_with_folded(&d, &target))
            } else {
                target.starts_with(&d) || (whole && d.starts_with(&target))
            }
        })
    }

    /// Checks whether an already-opened file or directory's OS metadata `(dev, ino)` matches any
    /// protected broker directory (`broker/`, `trust/`, `tools/`) or its existing contents.
    /// Used alongside `O_NOFOLLOW` to close concurrent symlink-swap TOCTOU races at the FD layer.
    #[cfg(unix)]
    pub fn protects_meta(&self, meta: &std::fs::Metadata) -> bool {
        use std::os::unix::fs::MetadataExt;
        let target_id = (meta.dev(), meta.ino());
        for dir in self.held() {
            if let Ok(dm) = std::fs::symlink_metadata(&dir) {
                if (dm.dev(), dm.ino()) == target_id {
                    return true;
                }
                for entry in walkdir::WalkDir::new(&dir).follow_links(false).max_depth(4).into_iter().flatten() {
                    if let Ok(em) = entry.metadata() {
                        if (em.dev(), em.ino()) == target_id {
                            return true;
                        }
                    }
                }
            }
        }
        false
    }

    #[cfg(not(unix))]
    pub fn protects_meta(&self, _meta: &std::fs::Metadata) -> bool {
        false
    }
}

/// Platform `O_NOFOLLOW` flag for `OpenOptionsExt::custom_flags` on Unix, without requiring a
/// direct `libc` crate dependency.
#[cfg(unix)]
pub const O_NOFOLLOW: i32 = {
    #[cfg(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly"
    ))]
    {
        0x0100
    }
    #[cfg(all(target_os = "linux", any(target_arch = "aarch64", target_arch = "arm", target_arch = "powerpc64", target_arch = "powerpc")))]
    {
        0o100000
    }
    #[cfg(all(target_os = "linux", not(any(target_arch = "aarch64", target_arch = "arm", target_arch = "powerpc64", target_arch = "powerpc"))))]
    {
        0o400000
    }
    #[cfg(not(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly",
        target_os = "linux"
    )))]
    {
        0
    }
};

fn starts_with_folded(path: &Path, base: &Path) -> bool {
    let mut p = path.components();
    for b in base.components() {
        let Some(pc) = p.next() else {
            return false;
        };
        if pc.as_os_str().to_string_lossy().to_lowercase() != b.as_os_str().to_string_lossy().to_lowercase() {
            return false;
        }
    }
    true
}

/// Where `path` really points, resolved the way the kernel would: component by component,
/// following each symlink as it is reached (including dangling symlinks whose target does not
/// yet exist) and applying `..` to what it resolved to, so neither a link nor a `..`
/// (`<root>/x/../broker`, or `/tmp/dangling -> <root>/broker/consent.json`) leads anywhere this
/// does not see.
pub fn resolved(path: &Path) -> PathBuf {
    resolved_depth(path, 0)
}

fn resolved_depth(path: &Path, depth: usize) -> PathBuf {
    use std::path::Component;
    const MAX_SYMLINK_DEPTH: usize = 40;
    let mut cur = PathBuf::new();
    for c in path.components() {
        match c {
            Component::Prefix(_) | Component::RootDir => cur.push(c.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                cur.pop();
            }
            Component::Normal(name) => {
                cur.push(name);
                if let Ok(real) = std::fs::canonicalize(&cur) {
                    cur = real;
                } else if depth < MAX_SYMLINK_DEPTH {
                    if let Ok(target) = std::fs::read_link(&cur) {
                        let next = if target.is_absolute() {
                            target
                        } else {
                            cur.parent().unwrap_or_else(|| Path::new("")).join(target)
                        };
                        cur = resolved_depth(&next, depth + 1);
                    }
                }
            }
        }
    }
    cur
}

/// Holds `<root>/broker/.lock` while alive. A lock older than five minutes is a crashed holder's.
pub struct Lock {
    path: PathBuf,
    token: String,
}

impl Lock {
    pub fn take(paths: &Paths) -> std::io::Result<Self> {
        std::fs::create_dir_all(paths.broker())?;
        let path = paths.lock();
        let started = Instant::now();
        loop {
            match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut f) => {
                    let mut raw = [0u8; 8];
                    getrandom::getrandom(&mut raw).map_err(|e| std::io::Error::other(e.to_string()))?;
                    let token: String = raw.iter().map(|b| format!("{b:02x}")).collect();
                    std::io::Write::write_all(&mut f, token.as_bytes())?;
                    return Ok(Self { path, token });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    let stale = std::fs::metadata(&path)
                        .and_then(|m| m.modified())
                        .ok()
                        .and_then(|t| t.elapsed().ok())
                        .is_some_and(|age| age > Duration::from_secs(STALE_SECS));
                    if stale {
                        let _ = std::fs::remove_file(&path);
                        continue;
                    }
                    if started.elapsed() > Duration::from_secs(10) {
                        return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "broker state is locked by another process"));
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(e) => return Err(e),
            }
        }
    }
}

/// A lock older than this is a crashed holder's. Long enough for the largest install's copy.
const STALE_SECS: u64 = 300;

impl Drop for Lock {
    /// Removes the lock only if it is still this holder's: one broken as stale and taken by
    /// another process is that process's to remove.
    fn drop(&mut self) {
        if std::fs::read_to_string(&self.path).is_ok_and(|t| t == self.token) {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// Reads `path` as `T`; a missing file is the default. A file that is there and does not parse
/// is an error, never silently a fresh start: that would forget every revocation.
pub fn load<T: DeserializeOwned + Default>(path: &Path) -> std::io::Result<T> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, format!("{}: {e}", path.display()))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(e),
    }
}

/// Writes `value` to `path` whole: a temporary sibling, then a rename. Owner-only on Unix.
pub fn save<T: Serialize>(path: &Path, value: &T) -> std::io::Result<()> {
    let bytes = serde_json::to_vec_pretty(value).map_err(std::io::Error::other)?;
    write_atomic(path, &bytes)
}

pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let dir = path.parent().ok_or_else(|| std::io::Error::other("no parent"))?;
    std::fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    std::io::Write::write_all(&mut tmp, bytes)?;
    tmp.as_file().sync_all()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(tmp.path(), std::fs::Permissions::from_mode(0o600))?;
    }
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}
