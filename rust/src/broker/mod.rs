//! The local tool and connection broker (hanzoai/mcp#72): one-click install of signed local MCP
//! servers, consented per agent, run in a sandbox, with connections to outside accounts held by
//! Hanzo Cloud's broker, every decision on a hash-chained audit trail.
//!
//! Reached as `hanzo resource=broker action=<...>`; no tool is added to the 19.
//!
//! The contracts it implements rather than restates: a package's manifest is HIP-1335's listing
//! manifest (see [`manifest`] for the local-package amendment), a permission is HIP-1335's one
//! vocabulary (`read:<app>`, `write:<app>`, `spend`, `sandbox`, `connector:<provider>`,
//! `network:<host>`), a grant is HIP-1335's delegation (narrower, to one agent, with an
//! expiry), modes and secret paths are HIP-1471's (§6, §7) and HIP-0136's.
//!
//! Who may do what is split on purpose:
//! - an **agent** (over MCP) may discover and install signed tools, *ask* for permissions, see
//!   and drop its own grants, call what it was granted, use, poll and revoke connections, and
//!   read the audit trail;
//! - only a **person** (the `hanzo-mcp broker` command, which Hanzo Desktop runs) may approve or
//!   deny a request, trust a publisher's key, or change the mode. An agent that could do those
//!   could consent on its own behalf, which is no consent at all.
//!
//! The agent is the one this MCP process serves, named by `HANZO_AGENT_ID` when the process was
//! started (default `default`). A tool argument cannot change it: delegation is per process.

pub mod audit;
pub mod connections;
pub mod jcs;
pub mod manifest;
pub mod sandbox;
pub mod secrets;
pub mod shapes;
pub mod state;

use serde_json::{json, Value};
use std::time::Duration;

use audit::Event;
use manifest::{TrustStore, Verified};
use state::{
    expired, load, now, save, Connection, ConnectionStatus, Connections, Consent, ConsentRequest, Grant, Installed, Lock, Mode, Paths,
    Policy, Registry, RequestStatus,
};

/// The longest a grant may last before it is asked for again: a year.
pub const MAX_TTL: u64 = 365 * 24 * 3600;

/// Environment marker injected into every child process spawned by the agent's `exec` / sub-agent
/// runners. Any broker consent, trust, or mode mutation refuses to run when this marker is set.
pub const AGENT_EXEC_ENV: &str = "HANZO_AGENT_EXEC";

/// Environment marker injected into sub-agent processes spawned by the `agent` tool.
pub const AGENT_PARENT_ENV: &str = "HANZO_AGENT_PARENT";

/// Returns true when the current process runs inside an agent-spawned execution environment.
pub fn in_agent_env() -> bool {
    std::env::var_os(AGENT_EXEC_ENV).is_some() || std::env::var_os(AGENT_PARENT_ENV).is_some()
}

/// Refuses person-only broker CLI mutations (`approve`, `deny`, `trust`, `untrust`, `mode`,
/// `revoke`, `uninstall`, `disconnect`, person `install`) when invoked from an agent-spawned
/// environment (`HANZO_AGENT_EXEC` / `HANZO_AGENT_PARENT`) OR without an interactive terminal
/// (TTY), preventing self-consent even via renamed or copied binaries.
pub fn refuse_agent_cli(action: &str) -> Option<Value> {
    use std::io::IsTerminal;
    if in_agent_env() {
        return Some(err(
            action,
            "AGENT_SELF_CONSENT",
            format!(
                "broker {action} is refused inside an agent execution environment ({AGENT_EXEC_ENV} is set); a person must run this directly"
            ),
        ));
    }
    if !std::io::stdin().is_terminal() {
        return Some(err(
            action,
            "NON_INTERACTIVE",
            format!(
                "broker {action} requires an interactive terminal (TTY) so an agent cannot self-approve"
            ),
        ));
    }
    None
}

pub const ACTIONS: &[&str] = &[
    "status", "discover", "install", "request", "grants", "revoke", "call", "connections", "connect", "poll", "reconnect", "disconnect",
    "use", "audit", "trust",
];

/// What a call to `tool` needs granted: `sandbox`, and the tool's own permissions.
pub fn required(tool: &manifest::ToolDecl) -> Vec<String> {
    let mut need = vec!["sandbox".to_string()];
    for p in &tool.permissions {
        if !need.contains(p) {
            need.push(p.clone());
        }
    }
    need
}

fn agent_ok(a: &str) -> bool {
    !a.is_empty() && a.len() <= 128 && a.chars().all(|c| c.is_ascii_alphanumeric() || "._-@/".contains(c))
}

fn ok(action: &str, data: Value) -> Value {
    json!({ "ok": true, "data": data, "error": null, "meta": { "tool": "broker", "action": action } })
}

fn err(action: &str, code: &str, message: impl Into<String>) -> Value {
    json!({ "ok": false, "data": null, "error": { "code": code, "message": message.into() }, "meta": { "tool": "broker", "action": action } })
}

fn with_receipt(mut v: Value, r: &Option<audit::Receipt>) -> Value {
    if let Some(r) = r {
        let receipt = json!({ "seq": r.seq, "hash": r.hash });
        match v.get_mut("data") {
            Some(Value::Object(d)) => {
                d.insert("receipt".into(), receipt);
            }
            _ => {
                v["receipt"] = receipt;
            }
        }
    }
    v
}

fn s<'a>(p: &'a Value, k: &str) -> Option<&'a str> {
    p.get(k).and_then(Value::as_str).map(str::trim).filter(|x| !x.is_empty())
}

fn strings(p: &Value, k: &str) -> Vec<String> {
    match p.get(k) {
        Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).map(str::to_string).collect(),
        Some(Value::String(one)) if !one.is_empty() => vec![one.clone()],
        _ => Vec::new(),
    }
}

/// A sentence saying why the mode keeps connections off.
fn no_connections(mode: Mode) -> String {
    match mode {
        Mode::Local => "Connections are off: this workspace is local, and nothing leaves this machine. A person can change the mode with: hanzo-mcp broker mode hybrid".into(),
        Mode::Sovereign => "Connections are off: a sovereign workspace has no Hanzo-hosted dependency at run time, and Hanzo Cloud holds the connection broker".into(),
        _ => String::new(),
    }
}

pub struct Broker {
    pub paths: Paths,
    pub agent: String,
    cloud: connections::Cloud,
}

type R<T> = Result<T, (String, String)>;

fn io(e: std::io::Error) -> (String, String) {
    ("STATE".to_string(), e.to_string())
}

impl Broker {
    pub fn from_env() -> Self {
        let agent = std::env::var("HANZO_AGENT_ID").ok().filter(|a| agent_ok(a)).unwrap_or_else(|| "default".into());
        Self { paths: Paths::from_env(), agent, cloud: connections::Cloud::from_env() }
    }

    /// A broker over `paths`, serving `agent`, reaching the cloud at `cloud` (`https://api.hanzo.ai`).
    pub fn at(paths: Paths, agent: &str, cloud: &str) -> Self {
        Self { paths, agent: agent.to_string(), cloud: connections::Cloud::at(cloud) }
    }

    /// The mode a person chose; `local` until they choose, and `local` if the policy file cannot
    /// be read (a mode nobody can read is the most private one).
    pub fn mode(&self) -> Mode {
        load::<Policy>(&self.paths.policy()).map(|p| p.mode).unwrap_or(Mode::Local)
    }

    pub fn trust(&self) -> std::io::Result<TrustStore> {
        load(&self.paths.trust())
    }

    fn record(&self, lock: &Lock, kind: &str, subject: &str, permissions: &[String], outcome: &str, reason: &str) -> Option<audit::Receipt> {
        audit::append(&self.paths, lock, Event { kind, agent: &self.agent, subject, permissions, outcome, reason }).ok()
    }

    /// The lock, once the audit trail can take a receipt: nothing that changes state happens
    /// unless it can be recorded.
    fn begin(&self, action: &str) -> Result<Lock, Value> {
        let lock = Lock::take(&self.paths).map_err(|e| err(action, "STATE", e.to_string()))?;
        audit::ready(&self.paths, &lock).map_err(|e| err(action, "AUDIT_UNAVAILABLE", format!("the audit trail cannot take a receipt, so nothing was done: {e}")))?;
        Ok(lock)
    }

    /// `v` with its receipt, or an error saying the change was made but not recorded.
    fn receipted(action: &str, v: Value, r: Option<audit::Receipt>) -> Value {
        match r {
            Some(_) => with_receipt(v, &r),
            None => err(action, "AUDIT_UNAVAILABLE", "done, but its receipt could not be written; check the disk and hanzo-mcp broker audit"),
        }
    }

    /// Records one event under its own lock.
    fn note(&self, kind: &str, subject: &str, permissions: &[String], outcome: &str, reason: &str) -> Option<audit::Receipt> {
        let lock = Lock::take(&self.paths).ok()?;
        self.record(&lock, kind, subject, permissions, outcome, reason)
    }

    // -- the agent's surface --------------------------------------------------

    pub async fn execute(&self, action: &str, p: &Value) -> Value {
        match action {
            "status" => self.status(),
            "discover" => self.discover(),
            "install" => match s(p, "path") {
                Some(path) => self.install(std::path::Path::new(path), false),
                None => err(action, "INVALID_ARGS", "install: path (a package directory) is required"),
            },
            "request" => self.request(p),
            "grants" => self.grants(),
            "revoke" => self.revoke(p),
            "call" => self.call(p).await,
            "connections" => self.connections(),
            "connect" => self.connect(p).await,
            "poll" => self.poll(p).await,
            "reconnect" => self.reconnect(p).await,
            "disconnect" => self.disconnect(p).await,
            "use" => self.use_connection(p).await,
            "audit" => self.audit(p),
            "trust" => self.trust_list(),
            _ => err(action, "UNKNOWN_ACTION", format!("Unknown action: {action}. Available: {}", ACTIONS.join(", "))),
        }
    }

    fn status(&self) -> Value {
        let mode = self.mode();
        let chain = audit::verify(&self.paths);
        let registry: Registry = load(&self.paths.registry()).unwrap_or_default();
        ok(
            "status",
            json!({
                "agent": self.agent,
                "mode": mode.as_str(),
                "connections": if mode.connections() { "available".to_string() } else { format!("disabled: {}", no_connections(mode)) },
                "secrets": if mode.device_secrets() { "device keychain" } else { "KMS" },
                "installed": registry.tools.len(),
                "offlineSandbox": match sandbox::offline_support() { Ok(()) => json!(true), Err(why) => json!(why) },
                "audit": match chain { Ok(r) => json!({ "intact": true, "receipts": r.len() }), Err((seq, why)) => json!({ "intact": false, "brokenAt": seq, "why": why }) },
                "root": self.paths.root,
            }),
        )
    }

    fn trust_list(&self) -> Value {
        match self.trust() {
            Ok(t) => ok(
                "trust",
                json!({ "keys": t.keys.iter().map(|k| json!({ "id": k.id, "name": k.name })).collect::<Vec<_>>(),
                        "add": "Only a person adds a key: hanzo-mcp broker trust <id> <base64-ed25519-public-key>" }),
            ),
            Err(e) => err("trust", "STATE", e.to_string()),
        }
    }

    /// Re-verifies one installed listing from disk against the keys trusted now.
    fn reverify(&self, inst: &Installed, trust: &TrustStore) -> Result<Verified, manifest::Rejection> {
        let v = manifest::verify_dir(&self.paths.tool_dir(&inst.name, &inst.version), trust)?;
        if v.digest != inst.digest || v.manifest_digest != inst.manifest {
            return Err(manifest::Rejection::new("CHANGED", format!("{} on disk is {}, installed as {}", inst.name, v.digest, inst.digest)));
        }
        self.dependencies(&v.manifest)?;
        Ok(v)
    }

    fn dependencies(&self, m: &manifest::Manifest) -> Result<(), manifest::Rejection> {
        let registry: Registry = load(&self.paths.registry()).unwrap_or_default();
        for r in &m.mcp.requires {
            if let Some(p) = &r.program {
                if which::which(p).is_err() {
                    return Err(manifest::Rejection::new("MISSING_DEPENDENCY", format!("program {p} is not on PATH")));
                }
            }
            if let Some(l) = &r.listing {
                let pinned = registry
                    .tools
                    .iter()
                    .any(|i| &i.name == l && Some(&i.version) == r.version.as_ref() && Some(&i.digest) == r.digest.as_ref());
                if !pinned {
                    return Err(manifest::Rejection::new(
                        "MISSING_DEPENDENCY",
                        format!("listing {l}@{} ({}) is not installed", r.version.as_deref().unwrap_or("?"), r.digest.as_deref().unwrap_or("?")),
                    ));
                }
            }
        }
        Ok(())
    }

    /// Each tool, what it needs, and whether this runtime and mode can run it (HIP-1471's
    /// "disable, don't fail": an unavailable tool says why; the rest of the listing still runs).
    fn tools_view(m: &manifest::Manifest, mode: Mode) -> Vec<Value> {
        m.mcp
            .tools
            .iter()
            .map(|t| {
                let need = required(t);
                let off: Vec<String> = need.iter().filter_map(|p| manifest::unavailable(p, mode)).collect();
                json!({ "name": t.name, "description": t.description, "requires": need, "available": off.is_empty(), "disabled": off })
            })
            .collect()
    }

    /// The listing's asks this runtime cannot honour in `mode`, with HIP-1471's reasons.
    fn disabled(m: &manifest::Manifest, mode: Mode) -> Vec<String> {
        m.permissions.iter().filter_map(|p| manifest::unavailable(p, mode)).collect()
    }

    fn discover(&self) -> Value {
        let trust = match self.trust() {
            Ok(t) => t,
            Err(e) => return err("discover", "STATE", e.to_string()),
        };
        let registry: Registry = match load(&self.paths.registry()) {
            Ok(r) => r,
            Err(e) => return err("discover", "STATE", e.to_string()),
        };
        let tools: Vec<Value> = registry
            .tools
            .iter()
            .map(|inst| match self.reverify(inst, &trust) {
                Ok(v) => json!({
                    "listing": inst.name, "version": inst.version, "title": v.manifest.title, "verified": true,
                    "digest": inst.digest, "publisher": v.manifest.publisher, "signedBy": v.key_id,
                    "permissions": v.manifest.permissions,
                    "secrets": v.manifest.mcp.secrets.iter().map(|x| &x.name).collect::<Vec<_>>(),
                    "disabled": Self::disabled(&v.manifest, self.mode()),
                    "tools": Self::tools_view(&v.manifest, self.mode()),
                }),
                Err(r) => json!({ "listing": inst.name, "version": inst.version, "verified": false, "code": r.code, "reason": r.reason }),
            })
            .collect();
        ok("discover", json!({ "tools": tools }))
    }

    /// One-click install: verify, check dependencies, copy exactly the verified bytes, register.
    /// A listing name belongs to the publisher key that first installed it; only a person
    /// (`by_person`, the CLI) may install an older version than the one active.
    pub fn install(&self, dir: &std::path::Path, by_person: bool) -> Value {
        if by_person && in_agent_env() {
            return err(
                "install",
                "AGENT_SELF_CONSENT",
                format!("person-level broker install is refused inside an agent execution environment ({AGENT_EXEC_ENV} is set)"),
            );
        }
        let trust = match self.trust() {
            Ok(t) => t,
            Err(e) => return err("install", "STATE", e.to_string()),
        };
        let subject = dir.to_string_lossy().into_owned();
        let verified = match manifest::verify_dir(dir, &trust).and_then(|v| self.dependencies(&v.manifest).map(|_| v)) {
            Ok(v) => v,
            Err(r) => {
                let receipt = self.note("reject", &subject, &[], "denied", &r.to_string());
                return with_receipt(err("install", r.code, r.reason), &receipt);
            }
        };
        let lock = match self.begin("install") {
            Ok(l) => l,
            Err(e) => return e,
        };
        let m = &verified.manifest;
        let registry: Registry = load(&self.paths.registry()).unwrap_or_default();
        // A name stays its first publisher's after an uninstall too: its secrets live at
        // `<org>/<name>/...` (HIP-0136), and another publisher must never inherit them.
        if let Some(owner) = registry.owners.iter().find(|o| o.name == m.name) {
            if owner.key_id != verified.key_id || owner.publisher != m.publisher {
                let why = format!("{} belongs to publisher {} (key {}); {} (key {}) may not install under it", m.name, owner.publisher, owner.key_id, m.publisher, verified.key_id);
                let receipt = self.record(&lock, "reject", &subject, &[], "denied", &format!("NAME_TAKEN: {why}"));
                return with_receipt(err("install", "NAME_TAKEN", why), &receipt);
            }
        }
        if let Some(active) = registry.tools.iter().find(|i| i.name == m.name) {
            let refuse = if active.key_id != verified.key_id || active.publisher != m.publisher {
                Some(("NAME_TAKEN", format!("{} is installed from publisher {} (key {}); {} (key {}) may not replace it", m.name, active.publisher, active.key_id, m.publisher, verified.key_id)))
            } else if !by_person && manifest::semver_cmp(&m.version, &active.version) == std::cmp::Ordering::Less {
                Some(("DOWNGRADE", format!("{}@{} is older than the active {}; only a person rolls back: hanzo-mcp broker install <dir>", m.name, m.version, active.version)))
            } else {
                None
            };
            if let Some((code, why)) = refuse {
                let receipt = self.record(&lock, "reject", &subject, &[], "denied", &format!("{code}: {why}"));
                return with_receipt(err("install", code, why), &receipt);
            }
        }
        match self.place(&lock, &verified) {
            Ok((outcome, inst)) => {
                let receipt = self.record(&lock, "install", &format!("{}@{}", inst.name, inst.version), &m.permissions, "ok", &format!("{outcome}; {}", inst.digest));
                Self::receipted(
                    "install",
                    ok(
                        "install",
                        json!({ "listing": inst.name, "version": inst.version, "digest": inst.digest, "publisher": m.publisher, "signedBy": inst.key_id,
                                "outcome": outcome, "permissions": m.permissions,
                                "disabled": Self::disabled(m, self.mode()), "tools": Self::tools_view(m, self.mode()),
                                "next": format!("Calls need a person's consent: broker action=request listing={} permissions=[...]", inst.name) }),
                    ),
                    receipt,
                )
            }
            Err((code, why)) => {
                let receipt = self.record(&lock, "reject", &subject, &[], "denied", &format!("{code}: {why}"));
                with_receipt(err("install", &code, why), &receipt)
            }
        }
    }

    fn place(&self, _held: &Lock, v: &Verified) -> R<(&'static str, Installed)> {
        let m = &v.manifest;
        let mut registry: Registry = load(&self.paths.registry()).map_err(io)?;
        let dest = self.paths.tool_dir(&m.name, &m.version);
        if dest.exists() {
            let trust = self.trust().map_err(io)?;
            return match manifest::verify_dir(&dest, &trust) {
                // The same release is the same manifest over the same bytes; a manifest re-signed
                // over the same files (wider permissions, say) is a different release.
                Ok(existing) if existing.digest == v.digest && existing.manifest_digest == v.manifest_digest => Ok(("already installed", self.activate(&mut registry, v)?)),
                _ => Err((
                    "VERSION_CONFLICT".into(),
                    format!("{}@{} is already installed with different contents; a listing never republishes a version", m.name, m.version),
                )),
            };
        }
        let parent = self.paths.tools().join(&m.name);
        std::fs::create_dir_all(&parent).map_err(io)?;
        let tmp = tempfile::Builder::new().prefix(".tmp-").tempdir_in(&parent).map_err(io)?;
        let write = |rel: &str, bytes: &[u8], exec: bool| -> std::io::Result<()> {
            let p = tmp.path().join(rel);
            if let Some(d) = p.parent() {
                std::fs::create_dir_all(d)?;
            }
            std::fs::write(&p, bytes)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&p, std::fs::Permissions::from_mode(if exec { 0o755 } else { 0o644 }))?;
            }
            let _ = exec;
            Ok(())
        };
        write(manifest::MANIFEST, &v.manifest_bytes, false).map_err(io)?;
        write(manifest::SIGNATURE, &v.signature_bytes, false).map_err(io)?;
        for (rel, bytes) in &v.files {
            write(rel, bytes, *rel == m.mcp.command).map_err(io)?;
        }
        let staged = tmp.keep();
        std::fs::rename(&staged, &dest).map_err(|e| {
            let _ = std::fs::remove_dir_all(&staged);
            io(e)
        })?;
        Ok(("installed", self.activate(&mut registry, v)?))
    }

    fn activate(&self, registry: &mut Registry, v: &Verified) -> R<Installed> {
        let inst = Installed {
            name: v.manifest.name.clone(),
            version: v.manifest.version.clone(),
            digest: v.digest.clone(),
            manifest: v.manifest_digest.clone(),
            publisher: v.manifest.publisher.clone(),
            key_id: v.key_id.clone(),
            installed_at: now(),
        };
        registry.tools.retain(|i| i.name != inst.name);
        registry.tools.push(inst.clone());
        registry.tools.sort_by(|a, b| a.name.cmp(&b.name));
        if !registry.owners.iter().any(|o| o.name == inst.name) {
            registry.owners.push(state::Owner { name: inst.name.clone(), publisher: inst.publisher.clone(), key_id: inst.key_id.clone() });
        }
        save(&self.paths.registry(), registry).map_err(io)?;
        Ok(inst)
    }

    /// Asks a person for permissions: for an installed listing (a subset of what it asks), or
    /// `connector:<provider>` with no listing.
    fn request(&self, p: &Value) -> Value {
        let permissions = strings(p, "permissions");
        if permissions.is_empty() {
            return err("request", "INVALID_ARGS", "request: permissions (one or more, HIP-1335's vocabulary) are required");
        }
        if let Some(bad) = permissions.iter().find(|x| !manifest::permission_ok(x)) {
            return err("request", "INVALID_ARGS", format!("{bad:?} is not a permission (read:<app>, write:<app>, spend, sandbox, connector:<provider>, network:<host>)"));
        }
        let listing = s(p, "listing").map(str::to_string);
        let ttl = match p.get("ttlSecs") {
            None | Some(Value::Null) => None,
            Some(v) => match v.as_u64().filter(|t| (1..=MAX_TTL).contains(t)) {
                Some(t) => Some(t),
                None => return err("request", "INVALID_ARGS", format!("ttlSecs is whole seconds from 1 to {MAX_TTL} (a year)")),
            },
        };
        let mut secrets_shown = Vec::new();
        let mut release = None;
        match &listing {
            Some(name) => {
                let registry: Registry = load(&self.paths.registry()).unwrap_or_default();
                let Some(inst) = registry.tools.iter().find(|i| &i.name == name) else {
                    return err("request", "NOT_INSTALLED", format!("{name} is not installed"));
                };
                let trust = self.trust().unwrap_or_default();
                let v = match self.reverify(inst, &trust) {
                    Ok(v) => v,
                    Err(r) => return err("request", r.code, r.reason),
                };
                if let Some(extra) = permissions.iter().find(|x| !v.manifest.permissions.contains(x)) {
                    return err("request", "INVALID_ARGS", format!("{name} does not ask {extra}; a grant is never wider than the listing's ask"));
                }
                if permissions.iter().any(|x| x == "sandbox") {
                    secrets_shown = v.manifest.mcp.secrets.iter().map(|x| format!("{} (from {}, signed {})", x.name, v.manifest.publisher, v.key_id)).collect();
                }
                release = Some(inst.manifest.clone());
            }
            None => {
                if let Some(x) = permissions.iter().find(|x| !x.starts_with("connector:")) {
                    return err("request", "INVALID_ARGS", format!("{x} is asked for a listing: name it with listing="));
                }
            }
        }
        let reason = s(p, "reason").unwrap_or("").to_string();
        let lock = match self.begin("request") {
            Ok(l) => l,
            Err(e) => return e,
        };
        let mut consent: Consent = match load(&self.paths.consent()) {
            Ok(c) => c,
            Err(e) => return err("request", "STATE", e.to_string()),
        };
        let mut raw = [0u8; 6];
        if getrandom::getrandom(&mut raw).is_err() {
            return err("request", "STATE", "no randomness for a request id");
        }
        let id = format!("req_{}", raw.iter().map(|b| format!("{b:02x}")).collect::<String>());
        consent.requests.push(ConsentRequest {
            id: id.clone(),
            agent: self.agent.clone(),
            listing: listing.clone(),
            release: release.clone(),
            permissions: permissions.clone(),
            secrets: secrets_shown.clone(),
            reason: hanzo_actions::redact::redact(&reason),
            created_at: now(),
            status: RequestStatus::Pending,
            decided_at: None,
            ttl_secs: ttl,
        });
        if let Err(e) = save(&self.paths.consent(), &consent) {
            return err("request", "STATE", e.to_string());
        }
        let receipt = self.record(&lock, "request", &format!("{id} {}", listing.as_deref().unwrap_or("-")), &permissions, "ok", &reason);
        Self::receipted(
            "request",
            ok(
                "request",
                json!({ "request": id, "status": "pending", "listing": listing, "permissions": permissions, "secrets": secrets_shown,
                        "next": format!("A person approves this in Hanzo Desktop, or with: hanzo-mcp broker approve {id}") }),
            ),
            receipt,
        )
    }

    fn live_grants(&self, consent: &Consent) -> Vec<Grant> {
        consent.grants.iter().filter(|g| g.agent == self.agent && !expired(&g.expires_at)).cloned().collect()
    }

    /// Whether this agent holds `permission` on exactly this release of `listing` (both `None`
    /// for a connector).
    fn holds(&self, consent: &Consent, listing: Option<&str>, release: Option<&str>, permission: &str) -> bool {
        self.live_grants(consent)
            .iter()
            .any(|g| g.listing.as_deref() == listing && g.release.as_deref() == release && g.permission == permission)
    }

    fn grants(&self) -> Value {
        match load::<Consent>(&self.paths.consent()) {
            Ok(c) => ok(
                "grants",
                json!({
                    "agent": self.agent,
                    "grants": self.live_grants(&c),
                    "pending": c.requests.iter().filter(|r| r.agent == self.agent && r.status == RequestStatus::Pending)
                        .map(|r| json!({ "request": r.id, "listing": r.listing, "permissions": r.permissions })).collect::<Vec<_>>(),
                }),
            ),
            Err(e) => err("grants", "STATE", e.to_string()),
        }
    }

    /// Drops this agent's grants: one permission (on a listing, or a connector), or everything a
    /// request granted. Giving up a privilege needs nobody's approval.
    fn revoke(&self, p: &Value) -> Value {
        let permission = s(p, "permission");
        let listing = s(p, "listing");
        let request = s(p, "request");
        if permission.is_none() && request.is_none() {
            return err("revoke", "INVALID_ARGS", "revoke: permission (with listing, unless a connector) or request is required");
        }
        let lock = match self.begin("revoke") {
            Ok(l) => l,
            Err(e) => return e,
        };
        let mut consent: Consent = match load(&self.paths.consent()) {
            Ok(c) => c,
            Err(e) => return err("revoke", "STATE", e.to_string()),
        };
        let mut dropped = Vec::new();
        consent.grants.retain(|g| {
            let hit = g.agent == self.agent
                && ((permission == Some(g.permission.as_str()) && g.listing.as_deref() == listing) || request == Some(g.request.as_str()));
            if hit {
                dropped.push(g.permission.clone());
            }
            !hit
        });
        if !dropped.is_empty() {
            if let Err(e) = save(&self.paths.consent(), &consent) {
                return err("revoke", "STATE", e.to_string());
            }
        }
        let subject = request.or(listing).unwrap_or("-");
        let receipt = self.record(&lock, "revoke", subject, &dropped, "ok", "agent dropped its own grant");
        Self::receipted("revoke", ok("revoke", json!({ "revoked": dropped, "listing": listing })), receipt)
    }

    async fn call(&self, p: &Value) -> Value {
        let (Some(listing), Some(name)) = (s(p, "listing"), s(p, "name")) else {
            return err("call", "INVALID_ARGS", "call: listing (an installed listing) and name (its MCP tool) are required");
        };
        let subject = format!("{listing}/{name}");
        let arguments = p.get("arguments").cloned().unwrap_or_else(|| json!({}));
        let deny = |code: &str, why: String, permissions: &[String]| {
            let receipt = self.note("call", &subject, permissions, "denied", &format!("{code}: {why}"));
            with_receipt(err("call", code, why), &receipt)
        };
        let trust = match self.trust() {
            Ok(t) => t,
            Err(e) => return err("call", "STATE", e.to_string()),
        };
        let registry: Registry = load(&self.paths.registry()).unwrap_or_default();
        let Some(inst) = registry.tools.iter().find(|i| i.name == listing) else {
            return deny("NOT_INSTALLED", format!("{listing} is not installed"), &[]);
        };
        let verified = match self.reverify(inst, &trust) {
            Ok(v) => v,
            Err(r) => return deny(r.code, r.reason, &[]),
        };
        let m = &verified.manifest;
        let Some(decl) = m.mcp.tools.iter().find(|t| t.name == name) else {
            return deny("UNKNOWN_TOOL", format!("{listing} declares no tool {name}"), &[]);
        };
        let needed = required(decl);
        let mode = self.mode();
        let off: Vec<String> = needed.iter().filter_map(|p| manifest::unavailable(p, mode)).collect();
        if !off.is_empty() {
            return deny("DISABLED", format!("{listing}/{name} is unavailable in this runtime and mode: {}", off.join(", ")), &needed);
        }
        let consent: Consent = match load(&self.paths.consent()) {
            Ok(c) => c,
            Err(e) => return err("call", "STATE", e.to_string()),
        };
        let missing: Vec<String> = needed.iter().filter(|n| !self.holds(&consent, Some(listing), Some(&inst.manifest), n)).cloned().collect();
        if !missing.is_empty() {
            return deny(
                "PERMISSION_DENIED",
                format!("agent {} has not been granted {} on {listing}@{}; ask with broker action=request listing={listing} permissions={missing:?}", self.agent, missing.join(", "), inst.version),
                &needed,
            );
        }
        let mut granted = Vec::new();
        for sec in &m.mcp.secrets {
            match secrets::resolve(&m.name, &sec.name, mode, self.cloud.api()).await {
                Ok(Some(v)) => granted.push((sec.name.clone(), v)),
                Ok(None) if !sec.required => {}
                Ok(None) => {
                    return deny("SECRET_UNAVAILABLE", format!("required secret {} is not set at {}", sec.name, secrets::path(&m.name, &sec.name)), &needed)
                }
                Err(why) if sec.required => return deny("SECRET_UNAVAILABLE", format!("{}: {why}", sec.name), &needed),
                Err(_) => {}
            }
        }
        let limit = Duration::from_millis(p.get("timeoutMs").and_then(Value::as_u64).unwrap_or(60_000).clamp(1_000, 300_000));
        let package = self.paths.tool_dir(&inst.name, &inst.version);
        let data = self.paths.tool_data(&inst.name);
        let manifest = m.clone();
        let tool_name = name.to_string();
        let mut hide: Vec<std::path::PathBuf> = [
            "/tmp",
            "/private/tmp",
            "/var/tmp",
            "/private/var/tmp",
            "/Users/Shared",
            "/private/var/folders",
            "/var/folders",
            "/dev/shm",
            "/home",
            "/root",
            "/mnt",
            "/media",
            "/srv",
            "/opt",
            "/sys",
        ]
        .iter()
        .map(std::path::PathBuf::from)
        .collect();
        hide.extend(dirs::home_dir());
        hide.push(self.paths.root.clone());
        // Checked again as late as it can be: what runs is what was verified and consented to,
        // and the agent's consent grant has neither expired nor been revoked while secrets resolved.
        if let Err(r) = self.reverify(inst, &trust) {
            return deny(r.code, r.reason, &needed);
        }
        let latest_consent: Consent = match load(&self.paths.consent()) {
            Ok(c) => c,
            Err(e) => return err("call", "STATE", e.to_string()),
        };
        let still_missing: Vec<String> = needed
            .iter()
            .filter(|n| !self.holds(&latest_consent, Some(listing), Some(&inst.manifest), n))
            .cloned()
            .collect();
        if !still_missing.is_empty() {
            return deny(
                "PERMISSION_DENIED",
                format!("agent {} no longer holds {} on {listing}@{}", self.agent, still_missing.join(", "), inst.version),
                &needed,
            );
        }
        // Code runs only if the run can be recorded.
        if let Err(e) = self.begin("call") {
            return e;
        }
        let joined = tokio::task::spawn_blocking(move || {
            let launch = sandbox::Launch { package: &package, data: &data, manifest: &manifest, secrets: granted, limit, hide };
            sandbox::call(&launch, &tool_name, arguments)
        })
        .await;
        match joined {
            Ok(Ok(result)) => {
                let receipt = self.note("call", &subject, &needed, "ok", "");
                Self::receipted("call", ok("call", json!({ "listing": listing, "name": name, "result": result })), receipt)
            }
            Ok(Err(f)) => {
                let receipt = self.note("call", &subject, &needed, "error", &format!("{}: {}", f.code, f.reason));
                with_receipt(err("call", f.code, f.reason), &receipt)
            }
            Err(e) => err("call", "SPAWN_FAILED", e.to_string()),
        }
    }

    // -- connections ----------------------------------------------------------

    fn off(&self, action: &str) -> Option<Value> {
        let mode = self.mode();
        (!mode.connections()).then(|| err(action, "DISABLED_IN_MODE", no_connections(mode)))
    }

    fn provider<'a>(&self, action: &str, p: &'a Value) -> Result<&'a str, Value> {
        match s(p, "provider") {
            Some(x) if connections::provider_ok(x) => Ok(x),
            _ => Err(err(action, "INVALID_ARGS", format!("{action}: provider (lowercase id, e.g. github) is required"))),
        }
    }

    fn put_connection(&self, _held: &Lock, c: Connection) -> std::io::Result<()> {
        let mut all: Connections = load(&self.paths.connections())?;
        all.connections.retain(|x| x.provider != c.provider);
        all.connections.push(c);
        all.connections.sort_by(|a, b| a.provider.cmp(&b.provider));
        save(&self.paths.connections(), &all)
    }

    fn get_connection(&self, provider: &str) -> Option<Connection> {
        load::<Connections>(&self.paths.connections()).ok()?.connections.into_iter().find(|c| c.provider == provider)
    }

    fn view(c: &Connection) -> Value {
        json!({ "provider": c.provider, "id": c.id, "status": connections::status_str(c.status), "expiresAt": c.expires_at, "updatedAt": c.updated_at })
    }

    fn connections(&self) -> Value {
        let local: Connections = match load(&self.paths.connections()) {
            Ok(c) => c,
            Err(e) => return err("connections", "STATE", e.to_string()),
        };
        let mode = self.mode();
        let mut data = json!({ "mode": mode.as_str(), "connections": local.connections.iter().map(Self::view).collect::<Vec<_>>() });
        if !mode.connections() {
            data["state"] = json!(format!("disabled: {}", no_connections(mode)));
        }
        ok("connections", data)
    }

    async fn connect(&self, p: &Value) -> Value {
        if let Some(off) = self.off("connect") {
            return off;
        }
        let provider = match self.provider("connect", p) {
            Ok(x) => x,
            Err(e) => return e,
        };
        if self.get_connection(provider).is_some_and(|c| c.status == ConnectionStatus::Active) {
            return err(
                "connect",
                "ALREADY_CONNECTED",
                format!("{provider} is already connected; disconnect it first before starting a new flow"),
            );
        }
        // Fail closed before reaching the cloud if the audit trail cannot accept a receipt.
        if let Err(e) = self.begin("connect") {
            return e;
        }
        let label = s(p, "label").unwrap_or("default");
        match self.cloud.call("post_connection_by_provider_device", json!({ "provider": provider, "label": label })).await {
            Ok(answer) => {
                let Some(flow) = answer.get("flow").and_then(Value::as_str).map(str::to_string) else {
                    return err("connect", "UPSTREAM", "the cloud started no device flow");
                };
                let lock = match self.begin("connect") {
                    Ok(l) => l,
                    Err(e) => return e,
                };
                let existing = self.get_connection(provider);
                if existing.as_ref().is_some_and(|c| c.status == ConnectionStatus::Active) {
                    return err(
                        "connect",
                        "ALREADY_CONNECTED",
                        format!("{provider} is already connected; disconnect it first before starting a new flow"),
                    );
                }
                // Preserve local Revoked status while a new device flow is pending so an
                // unconsented `connect` call can never clear a revocation before the person
                // actually completes the OAuth flow and `poll` confirms `connected`.
                let (status, id) = match existing {
                    Some(c) if c.status == ConnectionStatus::Revoked => (ConnectionStatus::Revoked, c.id),
                    _ => (ConnectionStatus::Pending, None),
                };
                let rec = Connection { provider: provider.into(), id, status, expires_at: None, flow: Some(flow), updated_at: now() };
                if let Err(e) = self.put_connection(&lock, rec) {
                    return err("connect", "STATE", e.to_string());
                }
                let receipt = self.record(&lock, "connect", provider, &[], "ok", "device flow started");
                Self::receipted("connect", ok("connect", connections::device_view(&answer)), receipt)
            }
            Err(why) => err("connect", "UPSTREAM", why),
        }
    }

    async fn poll(&self, p: &Value) -> Value {
        if let Some(off) = self.off("poll") {
            return off;
        }
        let provider = match self.provider("poll", p) {
            Ok(x) => x,
            Err(e) => return e,
        };
        let Some(flow) = self.get_connection(provider).and_then(|c| c.flow) else {
            return err("poll", "NOT_CONNECTING", format!("no device flow is open for {provider}; call connect first"));
        };
        if let Err(e) = self.begin("poll") {
            return e;
        }
        match self.cloud.call("post_connection_by_provider_device_by_flow_poll", json!({ "provider": provider, "flow": flow })).await {
            Ok(answer) => {
                let status = answer.get("status").and_then(Value::as_str).unwrap_or("pending").to_string();
                if status != "connected" {
                    return ok("poll", json!({ "provider": provider, "status": status }));
                }
                let Some((id, exp)) = connections::connector(&answer) else {
                    return err("poll", "UPSTREAM", "connected, but the cloud named no connector");
                };
                let lock = match self.begin("poll") {
                    Ok(l) => l,
                    Err(e) => return e,
                };
                let rec = Connection { provider: provider.into(), id: Some(id), status: ConnectionStatus::Active, expires_at: exp, flow: None, updated_at: now() };
                let view = Self::view(&rec);
                if let Err(e) = self.put_connection(&lock, rec) {
                    return err("poll", "STATE", e.to_string());
                }
                let receipt = self.record(&lock, "connect", provider, &[], "ok", "connected");
                Self::receipted("poll", ok("poll", view), receipt)
            }
            Err(why) => err("poll", "UPSTREAM", why),
        }
    }

    /// Refreshes `c` with the cloud; the refreshed record, or why not.
    async fn refresh(&self, c: &Connection) -> Result<Connection, String> {
        let id = c.id.clone().ok_or("the connection has no id yet")?;
        let answer = self.cloud.call("post_connection_by_id_refresh", json!({ "id": id })).await?;
        let (id, exp) = connections::connector(&answer).ok_or("the cloud refreshed no connector")?;
        let rec = Connection { provider: c.provider.clone(), id: Some(id), status: ConnectionStatus::Active, expires_at: exp, flow: None, updated_at: now() };
        let lock = Lock::take(&self.paths).map_err(|e| e.to_string())?;
        audit::ready(&self.paths, &lock).map_err(|e| format!("audit trail unavailable: {e}"))?;
        // A revoke that landed while the refresh was in flight wins.
        if self.get_connection(&c.provider).is_some_and(|now| now.status == ConnectionStatus::Revoked) {
            return Err(format!("{} was revoked", c.provider));
        }
        self.put_connection(&lock, rec.clone()).map_err(|e| e.to_string())?;
        self.record(&lock, "refresh", &rec.provider, &[], "ok", "credential refreshed");
        Ok(rec)
    }

    async fn reconnect(&self, p: &Value) -> Value {
        if let Some(off) = self.off("reconnect") {
            return off;
        }
        let provider = match self.provider("reconnect", p) {
            Ok(x) => x,
            Err(e) => return e,
        };
        if !self.holds(&load(&self.paths.consent()).unwrap_or_default(), None, None, &format!("connector:{provider}")) {
            return err("reconnect", "PERMISSION_DENIED", format!("agent {} has not been granted connector:{provider}", self.agent));
        }
        match self.get_connection(provider) {
            Some(c) if c.status == ConnectionStatus::Active => match self.refresh(&c).await {
                Ok(rec) => ok("reconnect", Self::view(&rec)),
                Err(why) => err("reconnect", "UPSTREAM", why),
            },
            Some(c) if c.status == ConnectionStatus::Revoked => err("reconnect", "REVOKED", format!("{provider} was revoked; connect it again")),
            _ => err("reconnect", "NOT_CONNECTED", format!("{provider} is not connected")),
        }
    }

    /// An agent revokes a connection it was granted (one it was not granted is the person's).
    async fn disconnect(&self, p: &Value) -> Value {
        let provider = match self.provider("disconnect", p) {
            Ok(x) => x.to_string(),
            Err(e) => return e,
        };
        if !self.holds(&load(&self.paths.consent()).unwrap_or_default(), None, None, &format!("connector:{provider}")) {
            return err("disconnect", "PERMISSION_DENIED", format!("agent {} has not been granted connector:{provider}; a person disconnects it with hanzo-mcp broker disconnect {provider}", self.agent));
        }
        self.disconnect_provider(&provider).await
    }

    /// Revokes a connection: locally at once, with every agent's `connector:<provider>` grant,
    /// then upstream when the mode allows reaching the cloud. The person's CLI calls this directly.
    pub async fn disconnect_provider(&self, provider: &str) -> Value {
        let Some(mut c) = self.get_connection(provider) else {
            return err("disconnect", "NOT_CONNECTED", format!("{provider} is not connected"));
        };
        let permission = format!("connector:{provider}");
        {
            let lock = match self.begin("disconnect") {
                Ok(l) => l,
                Err(e) => return e,
            };
            c.status = ConnectionStatus::Revoked;
            c.flow = None;
            c.updated_at = now();
            if let Err(e) = self.put_connection(&lock, c.clone()) {
                return err("disconnect", "STATE", e.to_string());
            }
            match load::<Consent>(&self.paths.consent()) {
                Ok(mut consent) => {
                    consent.grants.retain(|g| g.permission != permission);
                    if let Err(e) = save(&self.paths.consent(), &consent) {
                        return err("disconnect", "STATE", e.to_string());
                    }
                }
                Err(e) => return err("disconnect", "STATE", e.to_string()),
            }
        }
        let mode = self.mode();
        let upstream = match &c.id {
            _ if !mode.connections() => json!(format!("not sent: the {} mode does not reach the cloud; revoke it there from a hybrid or cloud workspace", mode.as_str())),
            None => json!("nothing to revoke upstream"),
            Some(id) => match self.cloud.call("delete_connection_by_id", json!({ "id": id })).await {
                Ok(a) => json!({ "disconnected": a.get("disconnected").cloned().unwrap_or(json!(true)) }),
                Err(why) => json!({ "error": why }),
            },
        };
        let receipt = self.note("revoke", provider, std::slice::from_ref(&permission), "ok", "connection revoked");
        Self::receipted("disconnect", ok("disconnect", json!({ "provider": provider, "status": "revoked", "upstream": upstream })), receipt)
    }

    /// Runs a provider action through the cloud, which holds the credential.
    async fn use_connection(&self, p: &Value) -> Value {
        let provider = match self.provider("use", p) {
            Ok(x) => x,
            Err(e) => return e,
        };
        let permission = format!("connector:{provider}");
        let subject = format!("{provider}/{}", s(p, "op").unwrap_or(""));
        let deny = |code: &str, why: String| {
            let receipt = self.note("use", &subject, std::slice::from_ref(&permission), "denied", &format!("{code}: {why}"));
            with_receipt(err("use", code, why), &receipt)
        };
        let mode = self.mode();
        if !mode.connections() {
            return deny("DISABLED_IN_MODE", no_connections(mode));
        }
        let Some(op) = s(p, "op") else {
            return err("use", "INVALID_ARGS", "use: op (the provider action, e.g. create_issue) is required");
        };
        let consent: Consent = load(&self.paths.consent()).unwrap_or_default();
        if !self.holds(&consent, None, None, &permission) {
            return deny("PERMISSION_DENIED", format!("agent {} has not been granted {permission}", self.agent));
        }
        let mut c = match self.get_connection(provider) {
            Some(c) if c.status == ConnectionStatus::Active => c,
            Some(c) if c.status == ConnectionStatus::Revoked => return deny("REVOKED", format!("{provider} was revoked")),
            _ => return deny("NOT_CONNECTED", format!("{provider} is not connected")),
        };
        if expired(&c.expires_at) {
            c = match self.refresh(&c).await {
                Ok(rec) => rec,
                Err(why) => return deny("EXPIRED", format!("{provider}'s credential expired and did not refresh: {why}")),
            };
        }
        // An outside account is acted on only if the act can be recorded.
        if let Err(e) = self.begin("use") {
            return e;
        }
        let body = json!({ "provider": provider, "action": op, "input": p.get("input").cloned().unwrap_or_else(|| json!({})) });
        let answer = self.cloud.call("post_provider_by_provider_run", body).await;
        // A call the cloud refused as expired is never repeated here: `run` may have acted before
        // it failed, and a write run twice is a second issue, a second email. The credential is
        // refreshed and the agent is told to call again.
        if let Err(why) = &answer {
            if connections::says_expired(why) {
                let (code, msg) = match self.refresh(&c).await {
                    Ok(_) => ("EXPIRED_REFRESHED", format!("{provider}'s credential had lapsed and is refreshed; the call was not repeated, so call again: {why}")),
                    Err(again) => ("EXPIRED", format!("{provider}'s credential lapsed and did not refresh: {why}; {again}")),
                };
                return deny(code, msg);
            }
        }
        match answer {
            Ok(a) => {
                let receipt = self.note("use", &subject, std::slice::from_ref(&permission), "ok", "");
                Self::receipted("use", ok("use", json!({ "provider": provider, "op": op, "output": a.get("output").cloned().unwrap_or(a) })), receipt)
            }
            Err(why) => {
                let receipt = self.note("use", &subject, std::slice::from_ref(&permission), "error", &why);
                with_receipt(err("use", "UPSTREAM", why), &receipt)
            }
        }
    }

    fn audit(&self, p: &Value) -> Value {
        let limit = p.get("limit").and_then(Value::as_u64).unwrap_or(20).min(500) as usize;
        match audit::verify(&self.paths) {
            Ok(all) => {
                let tail: Vec<_> = all.iter().rev().take(limit).cloned().collect();
                ok("audit", json!({ "intact": true, "receipts": all.len(), "recent": tail }))
            }
            Err((seq, why)) => err("audit", "AUDIT_BROKEN", format!("receipt {seq}: {why}")),
        }
    }

    /// Enforces broker mode, consent grants, and local revocation for direct `hanzo` tool
    /// calls targeting the cloud `provider` subsystem so an agent cannot bypass `broker`.
    pub fn authorize_provider_op(
        &self,
        action: &str,
        p: &serde_json::Map<String, Value>,
    ) -> Result<(), (&'static str, String)> {
        let mode = self.mode();
        if !mode.connections() {
            return Err(("DISABLED_IN_MODE", no_connections(mode)));
        }
        let norm = action.trim().to_ascii_lowercase().replace('-', "_");
        // Connection lifecycle and unscoped listing operations must run through
        // `hanzo resource=broker` so device flow handles stay hidden, revocations are enforced
        // locally, cross-provider enumeration is prevented, and receipts are logged.
        if matches!(
            norm.as_str(),
            "post_connection_by_provider_device"
                | "post_connection_by_provider_device_by_flow_poll"
                | "post_connection_by_id_refresh"
                | "delete_connection_by_id"
                | "post_provider_by_provider_connect"
                | "post_provider_by_provider_disconnect"
                | "post_provider_telegram_connect"
                | "get_connection"
                | "get_connection_providers"
                | "get_provider"
        ) || norm.ends_with("_connect")
            || norm.ends_with("_disconnect")
        {
            let _ = self.note("use", &format!("provider/{norm}"), &[], "denied", "PERMISSION_DENIED: lifecycle op bypass");
            return Err((
                "PERMISSION_DENIED",
                format!(
                    "provider {action} manages connection lifecycle or unscoped listing and must go through hanzo resource=broker so consent, revocation, and audit receipts are enforced"
                ),
            ));
        }
        let provider = match self.extract_provider(&norm, p) {
            Ok(Some(prov)) if connections::provider_ok(&prov) => prov,
            Ok(_) => {
                let _ = self.note("use", &format!("provider/{norm}"), &[], "denied", "PERMISSION_DENIED: unattributed provider op");
                return Err((
                    "PERMISSION_DENIED",
                    format!(
                        "provider {action} requires an explicit connector:<provider> broker grant; use hanzo resource=broker"
                    ),
                ));
            }
            Err((code, why)) => {
                let _ = self.note("use", &format!("provider/{norm}"), &[], "denied", &format!("{code}: {why}"));
                return Err((code, why));
            }
        };
        let permission = format!("connector:{provider}");
        let consent: Consent = load(&self.paths.consent()).unwrap_or_default();
        if !self.holds(&consent, None, None, &permission) {
            let _ = self.note(
                "use",
                &format!("provider/{provider}/{norm}"),
                std::slice::from_ref(&permission),
                "denied",
                "PERMISSION_DENIED",
            );
            return Err((
                "PERMISSION_DENIED",
                format!(
                    "agent {} has not been granted {permission}; ask with hanzo resource=broker action=request permissions=[\"{permission}\"]",
                    self.agent
                ),
            ));
        }
        if self.get_connection(&provider).is_some_and(|c| c.status == ConnectionStatus::Revoked) {
            let _ = self.note(
                "use",
                &format!("provider/{provider}/{norm}"),
                std::slice::from_ref(&permission),
                "denied",
                "REVOKED",
            );
            return Err(("REVOKED", format!("{provider} was revoked locally")));
        }
        Ok(())
    }

    /// Enforces broker mode, consent grants, and local revocation for `connectors` / `connection`
    /// actions routed through `hanzo` or the legacy `connectors` tool.
    pub fn authorize_connector_op(
        &self,
        action: &str,
        p: &serde_json::Map<String, Value>,
    ) -> Result<(), (&'static str, String)> {
        let mode = self.mode();
        if !mode.connections() {
            return Err(("DISABLED_IN_MODE", no_connections(mode)));
        }
        let norm_action = action.trim().to_ascii_lowercase();
        if norm_action == "list" {
            return Ok(());
        }
        let raw_conn = p
            .get("connector")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|x| !x.is_empty())
            .map(|s| s.to_ascii_lowercase().replace('-', "_"));
        let Some(conn) = raw_conn.filter(|x| connections::provider_ok(x)) else {
            let _ = self.note("use", &format!("connectors/{norm_action}"), &[], "denied", "PERMISSION_DENIED: missing connector");
            return Err((
                "PERMISSION_DENIED",
                format!(
                    "connectors {action} requires a named connector with a connector:<provider> broker grant"
                ),
            ));
        };
        let canonical = match conn.as_str() {
            "twitter" => "x",
            "postiz" | "post" => "hanzo_post",
            "gcal" | "calendar" => "google_calendar",
            "gdrive" | "drive" => "google_drive",
            "ga" | "analytics" => "google_analytics",
            "teams" => "microsoft_teams",
            other => other,
        };
        let consent: Consent = load(&self.paths.consent()).unwrap_or_default();
        let perm_canon = format!("connector:{canonical}");
        let perm_raw = format!("connector:{conn}");
        let granted = self.holds(&consent, None, None, &perm_canon) || self.holds(&consent, None, None, &perm_raw);
        if !granted {
            let _ = self.note(
                "use",
                &format!("connectors/{canonical}/{norm_action}"),
                std::slice::from_ref(&perm_canon),
                "denied",
                "PERMISSION_DENIED",
            );
            return Err((
                "PERMISSION_DENIED",
                format!(
                    "agent {} has not been granted {perm_canon}; ask with hanzo resource=broker action=request permissions=[\"{perm_canon}\"]",
                    self.agent
                ),
            ));
        }
        if self.get_connection(canonical).is_some_and(|c| c.status == ConnectionStatus::Revoked)
            || self.get_connection(&conn).is_some_and(|c| c.status == ConnectionStatus::Revoked)
        {
            let _ = self.note(
                "use",
                &format!("connectors/{canonical}/{norm_action}"),
                std::slice::from_ref(&perm_canon),
                "denied",
                "REVOKED",
            );
            return Err(("REVOKED", format!("{canonical} was revoked locally")));
        }
        Ok(())
    }

    fn extract_provider(
        &self,
        norm_action: &str,
        p: &serde_json::Map<String, Value>,
    ) -> Result<Option<String>, (&'static str, String)> {
        let param_prov = p
            .get("provider")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|x| !x.is_empty())
            .map(str::to_ascii_lowercase);
        let stripped = norm_action
            .strip_prefix("get_")
            .or_else(|| norm_action.strip_prefix("post_"))
            .or_else(|| norm_action.strip_prefix("put_"))
            .or_else(|| norm_action.strip_prefix("patch_"))
            .or_else(|| norm_action.strip_prefix("delete_"))
            .unwrap_or(norm_action);
        // An action that explicitly names a provider (e.g. `post_provider_slack_messages`) is
        // always bound to that provider. A caller cannot spoof a different `provider` parameter
        // (e.g. `{"provider": "github"}`) to borrow another provider's grant.
        if let Some(rest) = stripped.strip_prefix("provider_") {
            if !rest.starts_with("by_") {
                if let Some(seg) = rest.split('_').next().filter(|s| !s.is_empty()) {
                    if let Some(supplied) = &param_prov {
                        if supplied != seg {
                            return Err((
                                "PERMISSION_DENIED",
                                format!(
                                    "provider parameter {supplied:?} does not match action target {seg:?}; refusing cross-provider spoof"
                                ),
                            ));
                        }
                    }
                    return Ok(Some(seg.to_string()));
                }
            } else if let Some(prov) = param_prov {
                return Ok(Some(prov));
            }
        }
        if let Some(id) = p.get("id").and_then(Value::as_str).map(str::trim).filter(|x| !x.is_empty()) {
            if let Ok(all) = load::<Connections>(&self.paths.connections()) {
                if let Some(c) = all.connections.into_iter().find(|c| c.id.as_deref() == Some(id)) {
                    return Ok(Some(c.provider));
                }
            }
            if let Some((prefix, _)) = id.split_once(':') {
                if !prefix.is_empty() {
                    return Ok(Some(prefix.to_ascii_lowercase()));
                }
            }
        }
        Ok(None)
    }

    // -- the person's surface (the `hanzo-mcp broker` command, never MCP) -----

    /// Every request still waiting for a person, from every agent.
    pub fn pending(&self) -> Value {
        match load::<Consent>(&self.paths.consent()) {
            Ok(c) => ok("requests", json!({ "pending": c.requests.iter().filter(|r| r.status == RequestStatus::Pending).collect::<Vec<_>>() })),
            Err(e) => err("requests", "STATE", e.to_string()),
        }
    }

    /// Approves a pending request: its permissions become grants for the agent that asked.
    pub fn approve(&self, request: &str, ttl_secs: Option<u64>) -> Value {
        self.decide(request, true, ttl_secs)
    }

    pub fn deny(&self, request: &str) -> Value {
        self.decide(request, false, None)
    }

    fn decide(&self, request: &str, yes: bool, ttl_override: Option<u64>) -> Value {
        let action = if yes { "approve" } else { "deny" };
        if in_agent_env() {
            return err(
                action,
                "AGENT_SELF_CONSENT",
                format!("broker {action} is refused inside an agent execution environment ({AGENT_EXEC_ENV} is set)"),
            );
        }
        if ttl_override.is_some_and(|t| !(1..=MAX_TTL).contains(&t)) {
            return err(action, "INVALID_ARGS", format!("--ttl-secs is whole seconds from 1 to {MAX_TTL} (a year)"));
        }
        let lock = match self.begin(action) {
            Ok(l) => l,
            Err(e) => return e,
        };
        let mut consent: Consent = match load(&self.paths.consent()) {
            Ok(c) => c,
            Err(e) => return err(action, "STATE", e.to_string()),
        };
        let Some(req) = consent.requests.iter_mut().find(|r| r.id == request) else {
            return err(action, "UNKNOWN_REQUEST", format!("no request {request}"));
        };
        if req.status != RequestStatus::Pending {
            return err(action, "ALREADY_DECIDED", format!("{request} is already {:?}", req.status).to_lowercase());
        }
        // The person decides about the release that was asked about. If what is installed under
        // the name has changed since, the request is about something no longer there.
        if yes {
            if let Some(release) = &req.release {
                let registry: Registry = load(&self.paths.registry()).unwrap_or_default();
                let current = registry.tools.iter().find(|i| Some(&i.name) == req.listing.as_ref()).map(|i| &i.manifest);
                if current != Some(release) {
                    return err(action, "STALE_REQUEST", format!("{request} asked about a release of {} that is no longer installed; the agent asks again", req.listing.as_deref().unwrap_or("?")));
                }
            }
        }
        req.status = if yes { RequestStatus::Approved } else { RequestStatus::Denied };
        req.decided_at = Some(now());
        let req = req.clone();
        if yes {
            let ttl = ttl_override.or(req.ttl_secs);
            let expires_at = ttl
                .filter(|t| *t <= MAX_TTL)
                .map(|t| (chrono::Utc::now() + chrono::Duration::seconds(t as i64)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true));
            for permission in &req.permissions {
                consent.grants.retain(|g| !(g.agent == req.agent && g.listing == req.listing && &g.permission == permission));
                consent.grants.push(Grant {
                    agent: req.agent.clone(),
                    listing: req.listing.clone(),
                    permission: permission.clone(),
                    release: req.release.clone(),
                    granted_at: now(),
                    expires_at: expires_at.clone(),
                    request: req.id.clone(),
                });
            }
        }
        if let Err(e) = save(&self.paths.consent(), &consent) {
            return err(action, "STATE", e.to_string());
        }
        let subject = format!("{request} {}", req.listing.as_deref().unwrap_or("-"));
        let receipt =
            audit::append(&self.paths, &lock, Event { kind: action, agent: &req.agent, subject: &subject, permissions: &req.permissions, outcome: "ok", reason: "decided by a person" }).ok();
        Self::receipted(
            action,
            ok(action, json!({ "request": request, "agent": req.agent, "listing": req.listing, "permissions": req.permissions, "secrets": req.secrets, "status": format!("{action}d") })),
            receipt,
        )
    }

    pub fn set_mode(&self, mode: Mode) -> Value {
        if in_agent_env() {
            return err(
                "mode",
                "AGENT_SELF_CONSENT",
                format!("broker mode is refused inside an agent execution environment ({AGENT_EXEC_ENV} is set)"),
            );
        }
        let lock = match self.begin("mode") {
            Ok(l) => l,
            Err(e) => return e,
        };
        if let Err(e) = save(&self.paths.policy(), &Policy { mode }) {
            return err("mode", "STATE", e.to_string());
        }
        let receipt = audit::append(&self.paths, &lock, Event { kind: "mode", agent: "person", subject: mode.as_str(), permissions: &[], outcome: "ok", reason: "" }).ok();
        Self::receipted("mode", ok("mode", json!({ "mode": mode.as_str() })), receipt)
    }

    pub fn add_trust(&self, id: &str, public_b64: &str, name: Option<&str>) -> Value {
        if in_agent_env() {
            return err(
                "trust",
                "AGENT_SELF_CONSENT",
                format!("broker trust is refused inside an agent execution environment ({AGENT_EXEC_ENV} is set)"),
            );
        }
        use base64::Engine;
        let key = base64::engine::general_purpose::STANDARD.decode(public_b64.trim()).unwrap_or_default();
        if key.len() != 32 || id.is_empty() || id.len() > 128 {
            return err("trust", "INVALID_ARGS", "trust: an id and a base64 32-byte ed25519 public key");
        }
        let lock = match self.begin("trust") {
            Ok(l) => l,
            Err(e) => return e,
        };
        let mut t = match self.trust() {
            Ok(t) => t,
            Err(e) => return err("trust", "STATE", e.to_string()),
        };
        t.keys.retain(|k| k.id != id);
        t.keys.push(manifest::TrustedKey { id: id.into(), ed25519: public_b64.trim().into(), name: name.map(str::to_string) });
        if let Err(e) = save(&self.paths.trust(), &t) {
            return err("trust", "STATE", e.to_string());
        }
        let receipt = audit::append(&self.paths, &lock, Event { kind: "trust", agent: "person", subject: id, permissions: &[], outcome: "ok", reason: "" }).ok();
        Self::receipted("trust", ok("trust", json!({ "trusted": id })), receipt)
    }

    /// Stops trusting a publisher key. Listings it signed stop verifying, so none of them runs.
    pub fn untrust(&self, id: &str) -> Value {
        if in_agent_env() {
            return err(
                "untrust",
                "AGENT_SELF_CONSENT",
                format!("broker untrust is refused inside an agent execution environment ({AGENT_EXEC_ENV} is set)"),
            );
        }
        let lock = match self.begin("untrust") {
            Ok(l) => l,
            Err(e) => return e,
        };
        let mut t = match self.trust() {
            Ok(t) => t,
            Err(e) => return err("untrust", "STATE", e.to_string()),
        };
        let before = t.keys.len();
        t.keys.retain(|k| k.id != id);
        if t.keys.len() == before {
            return err("untrust", "UNKNOWN_KEY", format!("{id} is not trusted"));
        }
        if let Err(e) = save(&self.paths.trust(), &t) {
            return err("untrust", "STATE", e.to_string());
        }
        let receipt = audit::append(&self.paths, &lock, Event { kind: "untrust", agent: "person", subject: id, permissions: &[], outcome: "ok", reason: "" }).ok();
        Self::receipted("untrust", ok("untrust", json!({ "untrusted": id })), receipt)
    }

    /// Takes back a grant from an agent: one permission on a listing (or a connector), or all of
    /// that agent's grants with `permission` `None`.
    pub fn take_back(&self, agent: &str, listing: Option<&str>, permission: Option<&str>) -> Value {
        if in_agent_env() {
            return err(
                "revoke",
                "AGENT_SELF_CONSENT",
                format!("broker revoke is refused inside an agent execution environment ({AGENT_EXEC_ENV} is set)"),
            );
        }
        let lock = match self.begin("revoke") {
            Ok(l) => l,
            Err(e) => return e,
        };
        let mut consent: Consent = match load(&self.paths.consent()) {
            Ok(c) => c,
            Err(e) => return err("revoke", "STATE", e.to_string()),
        };
        let mut dropped = Vec::new();
        consent.grants.retain(|g| {
            let hit = g.agent == agent
                && match (listing, permission) {
                    (_, Some(p)) => g.permission == p && g.listing.as_deref() == listing,
                    (Some(l), None) => g.listing.as_deref() == Some(l),
                    (None, None) => true,
                };
            if hit {
                dropped.push(g.permission.clone());
            }
            !hit
        });
        if let Err(e) = save(&self.paths.consent(), &consent) {
            return err("revoke", "STATE", e.to_string());
        }
        let receipt = audit::append(&self.paths, &lock, Event { kind: "revoke", agent, subject: listing.unwrap_or("-"), permissions: &dropped, outcome: "ok", reason: "revoked by a person" }).ok();
        Self::receipted("revoke", ok("revoke", json!({ "agent": agent, "revoked": dropped })), receipt)
    }

    /// Removes an installed listing: its registry entry, every grant on it, its package files and
    /// its data directory.
    pub fn uninstall(&self, listing: &str) -> Value {
        if in_agent_env() {
            return err(
                "uninstall",
                "AGENT_SELF_CONSENT",
                format!("broker uninstall is refused inside an agent execution environment ({AGENT_EXEC_ENV} is set)"),
            );
        }
        let lock = match self.begin("uninstall") {
            Ok(l) => l,
            Err(e) => return e,
        };
        let mut registry: Registry = match load(&self.paths.registry()) {
            Ok(r) => r,
            Err(e) => return err("uninstall", "STATE", e.to_string()),
        };
        if !registry.tools.iter().any(|i| i.name == listing) || !manifest::id_ok(listing) {
            return err("uninstall", "NOT_INSTALLED", format!("{listing} is not installed"));
        }
        registry.tools.retain(|i| i.name != listing);
        let mut consent: Consent = load(&self.paths.consent()).unwrap_or_default();
        consent.grants.retain(|g| g.listing.as_deref() != Some(listing));
        if let Err(e) = save(&self.paths.registry(), &registry).and_then(|_| save(&self.paths.consent(), &consent)) {
            return err("uninstall", "STATE", e.to_string());
        }
        let removed = std::fs::remove_dir_all(self.paths.tools().join(listing)).is_ok();
        let receipt = audit::append(&self.paths, &lock, Event { kind: "uninstall", agent: "person", subject: listing, permissions: &[], outcome: "ok", reason: "" }).ok();
        Self::receipted("uninstall", ok("uninstall", json!({ "listing": listing, "filesRemoved": removed })), receipt)
    }
}
