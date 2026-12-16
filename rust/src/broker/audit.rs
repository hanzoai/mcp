//! Audit receipts: one JSON line per decision the broker makes, in `<root>/broker/audit.jsonl`.
//!
//! Each receipt carries the hash of the one before it (`prev`) and its own (`hash`, BLAKE3 over
//! `prev` and the receipt's canonical body), so a line edited, dropped from the middle or
//! reordered breaks the chain at that line and [`verify`] says where. The newest receipt's
//! `seq` and `hash` are also kept in `audit.head`, so receipts cut off the end are found too.
//! Every text field passes through `redact` before it is written: a receipt names what was
//! asked and what was decided, never a credential.
//!
//! What this does not do: the chain has no key. Whoever can write the broker's directory as the
//! person's OS user can rewrite the whole file and its head consistently. The fs tool refuses
//! that to agents and the sandbox hides the directory from tools; against the OS user itself,
//! the chain is evidence, not proof.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::Write;

use super::jcs::canonical;
use super::state::{now, Lock, Paths};
use hanzo_actions::redact::redact;

const GENESIS: &str = "0000000000000000000000000000000000000000000000000000000000000000";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Receipt {
    pub seq: u64,
    pub at: String,
    /// `install`, `reject`, `request`, `approve`, `deny`, `revoke`, `call`, `connect`, `refresh`, `mode`, ...
    pub kind: String,
    pub agent: String,
    /// What it was about: a listing, `listing/tool`, a provider, a request id.
    pub subject: String,
    /// HIP-1335 permissions the decision was about.
    pub permissions: Vec<String>,
    /// `ok`, `denied` or `error`.
    pub outcome: String,
    pub reason: String,
    pub prev: String,
    pub hash: String,
}

/// What a caller says happened; [`append`] numbers, dates, redacts and chains it.
pub struct Event<'a> {
    pub kind: &'a str,
    pub agent: &'a str,
    pub subject: &'a str,
    pub permissions: &'a [String],
    pub outcome: &'a str,
    pub reason: &'a str,
}

fn body_hash(prev: &str, r: &Receipt) -> String {
    let mut v = serde_json::to_value(r).unwrap_or(Value::Null);
    if let Value::Object(m) = &mut v {
        m.remove("hash");
    }
    let mut h = blake3::Hasher::new();
    h.update(prev.as_bytes());
    h.update(canonical(&v).as_bytes());
    h.finalize().to_hex().to_string()
}

fn last(paths: &Paths) -> std::io::Result<Option<Receipt>> {
    let text = match std::fs::read_to_string(paths.audit()) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    match text.lines().rev().find(|l| !l.trim().is_empty()) {
        Some(line) => serde_json::from_str(line)
            .map(Some)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, format!("audit tail: {e}"))),
        None => Ok(None),
    }
}

#[derive(Debug, Serialize, Deserialize, PartialEq)]
struct Head {
    seq: u64,
    hash: String,
}

fn head_path(paths: &Paths) -> std::path::PathBuf {
    paths.broker().join("audit.head")
}

fn read_head(paths: &Paths) -> std::io::Result<Option<Head>> {
    match std::fs::read(head_path(paths)) {
        Ok(b) => serde_json::from_slice(&b)
            .map(Some)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, format!("audit.head: {e}"))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Checks that `audit.jsonl`'s tail and `audit.head` agree, so a truncated or desynced chain
/// can never be silently healed by appending over it.
fn checked_tail(paths: &Paths) -> std::io::Result<Option<Receipt>> {
    let head = read_head(paths)?;
    let tail = last(paths)?;
    match (&head, &tail) {
        (None, None) => Ok(None),
        (Some(h), Some(r)) if h.seq == r.seq && h.hash == r.hash => Ok(tail),
        (Some(h), Some(r)) => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!(
                "audit chain head mismatch: audit.head is seq {} ({}), audit.jsonl ends at seq {} ({})",
                h.seq, h.hash, r.seq, r.hash
            ),
        )),
        (Some(h), None) => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("audit chain truncated: audit.head is seq {}, audit.jsonl is empty", h.seq),
        )),
        (None, Some(r)) => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("audit.head is missing while audit.jsonl has seq {}", r.seq),
        )),
    }
}

fn open_audit_append(paths: &Paths) -> std::io::Result<std::fs::File> {
    std::fs::create_dir_all(paths.broker())?;
    let mut opts = std::fs::OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(paths.audit())
}

fn clean(s: &str) -> String {
    super::shapes::redact_all(&redact(s))
}

/// Whether a receipt can be appended now. A decision that changes something is not made unless
/// the existing chain head matches and the audit log is actually writable: callers check this
/// under the lock before they act.
pub fn ready(paths: &Paths, _held: &Lock) -> std::io::Result<()> {
    checked_tail(paths)?;
    let _ = open_audit_append(paths)?;
    // Verify the broker directory can accept atomic `audit.head` updates too.
    let probe = tempfile::NamedTempFile::new_in(paths.broker())?;
    drop(probe);
    Ok(())
}

/// Appends a receipt for `event`. The caller holds the broker lock, which `_held` proves.
pub fn append(paths: &Paths, _held: &Lock, event: Event<'_>) -> std::io::Result<Receipt> {
    let tail = checked_tail(paths)?;
    let (seq, prev) = match &tail {
        Some(r) => (r.seq + 1, r.hash.clone()),
        None => (1, GENESIS.to_string()),
    };
    let mut r = Receipt {
        seq,
        at: now(),
        kind: clean(event.kind),
        agent: clean(event.agent),
        subject: clean(event.subject),
        permissions: event.permissions.iter().map(|s| clean(s)).collect(),
        outcome: clean(event.outcome),
        reason: clean(event.reason),
        prev: prev.clone(),
        hash: String::new(),
    };
    r.hash = body_hash(&prev, &r);
    let mut f = open_audit_append(paths)?;
    let mut line = serde_json::to_vec(&r).map_err(std::io::Error::other)?;
    line.push(b'\n');
    f.write_all(&line)?;
    f.sync_data()?;
    super::state::save(&head_path(paths), &Head { seq: r.seq, hash: r.hash.clone() })?;
    Ok(r)
}

/// Reads the chain back. `Err((seq, why))` names the first receipt that does not hold.
pub fn verify(paths: &Paths) -> Result<Vec<Receipt>, (u64, String)> {
    let head: Option<Head> = match std::fs::read(head_path(paths)) {
        Ok(b) => Some(serde_json::from_slice(&b).map_err(|e| (0, format!("audit.head: {e}")))?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err((0, e.to_string())),
    };
    let text = match std::fs::read_to_string(paths.audit()) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err((0, e.to_string())),
    };
    let mut out = Vec::new();
    let mut prev = GENESIS.to_string();
    let mut want_seq = 1u64;
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let r: Receipt = serde_json::from_str(line).map_err(|e| (want_seq, format!("not a receipt: {e}")))?;
        if r.seq != want_seq {
            return Err((want_seq, format!("expected receipt {want_seq}, found {}", r.seq)));
        }
        if r.prev != prev {
            return Err((r.seq, "prev does not match the receipt before it".into()));
        }
        if body_hash(&prev, &r) != r.hash {
            return Err((r.seq, "hash does not match the receipt's contents".into()));
        }
        prev = r.hash.clone();
        want_seq += 1;
        out.push(r);
    }
    match (&head, out.last()) {
        (None, None) => {}
        (Some(h), Some(r)) if h.seq == r.seq && h.hash == r.hash => {}
        (Some(h), _) => return Err((h.seq, format!("audit.head says receipt {} is the newest; the file ends at {}", h.seq, out.len()))),
        (None, Some(_)) => return Err((0, "audit.head is missing".into())),
    }
    Ok(out)
}
