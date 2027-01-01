//! `fs` — the filesystem on one axis (HIP-0300), with python-sdk
//! `hanzo_tools.fs.FsTool`'s contract: the same actions, the same parameters
//! (`uri`, `path` accepted for it), the same answers in the unified
//! `{ok, data, error, meta}` envelope.
//!
//! Every file answer carries its content hash (`sha256:<hex>`), and
//! `apply_patch` — the one way to edit an existing file — takes that hash as
//! an optional precondition: sent, an edit made against a stale read is refused
//! rather than applied; omitted, `old_text` must match the file exactly once,
//! so one call edits a file without a read first. `write` only creates.

use anyhow::Result;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

use super::{envelope_err, envelope_ok};

const ACTIONS: &[(&str, &str)] = &[
    ("read", "Read file contents (returns hash)"),
    ("write", "Create new files only"),
    ("stat", "File metadata including hash"),
    ("list", "Directory listing"),
    ("apply_patch", "Edit: uri, old_text (must match exactly once), new_text; base_hash optional"),
    ("patch", "Apply Rust-style patch format (Rust parity)"),
    ("search_text", "Text search"),
    ("mv", "Move or rename file/directory"),
    ("mkdir", "Create directory"),
    ("rm", "Remove (requires confirm=true)"),
];

const DESCRIPTION: &str = r#"Unified filesystem tool (HIP-0300).

Actions:
- read: Read file contents (returns hash)
- write: Create new files only
- stat: File metadata including hash
- list: Directory listing
- apply_patch: uri, old_text (must match exactly once), new_text. One call edits; no
  read is needed first. base_hash is optional: pass the hash read/stat returned to
  refuse the edit if the file changed since.
- patch: Apply Rust-style patch format (Rust parity)
- search_text: Text search
- mkdir: Create directory
- rm: Remove (requires confirm=true)

IMPORTANT: apply_patch is the ONLY way to edit existing files.
patch supports Rust grammar format: *** Begin Patch / *** Update File: / @@ / -old +new
"#;

/// Arguments for the fs tool.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FsToolArgs {
    #[serde(default)]
    pub action: String,
    /// Absolute path or `file://` URI.
    #[serde(alias = "path")]
    pub uri: Option<String>,
    pub content: Option<String>,
    pub encoding: Option<String>,
    /// read: first line, 0-based. list/search_text page through `cursor`.
    pub offset: Option<usize>,
    pub limit: Option<usize>,
    pub cursor: Option<String>,
    pub depth: Option<usize>,
    /// list: a name glob; search_text: the regex.
    pub pattern: Option<String>,
    /// search_text: a file glob.
    pub glob: Option<String>,
    pub old_text: Option<String>,
    pub new_text: Option<String>,
    pub base_hash: Option<String>,
    /// patch: the patch text.
    pub input: Option<String>,
    pub destination: Option<String>,
    #[serde(default)]
    pub confirm: bool,
}

/// A refusal with its unified error code.
struct Refused(&'static str, String);

type Answer = std::result::Result<Value, Refused>;

fn invalid(msg: impl Into<String>) -> Refused {
    Refused("INVALID_PARAMS", msg.into())
}

fn io(e: std::io::Error) -> Refused {
    Refused("INTERNAL_ERROR", e.to_string())
}

/// `sha256:<hex>` of the bytes.
pub fn content_hash(b: &[u8]) -> String {
    format!("sha256:{:x}", Sha256::digest(b))
}

fn file_uri(p: &Path) -> String {
    format!("file://{}", p.canonicalize().unwrap_or_else(|_| p.to_path_buf()).display())
}

/// An absolute path from `uri`, `file://` stripped.
fn path(uri: Option<&str>) -> std::result::Result<PathBuf, Refused> {
    let raw = uri.filter(|u| !u.is_empty()).ok_or_else(|| invalid("Path is required"))?;
    let p = PathBuf::from(raw.strip_prefix("file://").unwrap_or(raw));
    if !p.is_absolute() {
        return Err(invalid("Path must be absolute"));
    }
    Ok(p)
}

fn mime(p: &Path) -> Option<&'static str> {
    match p.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        _ => None,
    }
}

/// File system tool.
pub struct FsTool;

impl FsTool {
    pub fn new() -> Self {
        Self
    }

    pub async fn execute_value(&self, args: FsToolArgs) -> Result<Value> {
        let action = if args.action.is_empty() { "help" } else { args.action.as_str() };
        if let Some(Refused(code, msg)) = protected(action, &args) {
            return Ok(envelope_err("fs", action, code, msg));
        }
        let answer = match action {
            "read" => read(&args),
            "write" => write(&args),
            "stat" => stat(&args),
            "list" => list(&args),
            "apply_patch" => apply_patch(&args),
            "patch" => patch(&args),
            "search_text" => search_text(&args),
            "mv" => mv(&args),
            "mkdir" => mkdir(&args),
            "rm" => rm(&args),
            "help" => Ok(json!({
                "tool": "fs",
                "actions": ACTIONS.iter().map(|(a, d)| json!({"name": a, "description": d})).collect::<Vec<_>>(),
            })),
            other => Err(invalid(format!(
                "Unknown action '{other}'. Available: {}",
                ACTIONS.iter().map(|(a, _)| *a).collect::<Vec<_>>().join(", ")
            ))),
        };
        Ok(match answer {
            Ok(data) => envelope_ok("fs", action, data),
            Err(Refused(code, msg)) => envelope_err("fs", action, code, msg),
        })
    }

    pub async fn execute(&self, args: FsToolArgs) -> Result<String> {
        Ok(self.execute_value(args).await?.to_string())
    }
}

/// Refuses a change to the local tool broker's consent, trust, audit and installed-tool state.
/// Those record what a person allowed, and what they allowed it for; an agent that could write
/// them could allow itself anything. A remove or move of a directory that holds them is refused
/// too, and paths are resolved as the kernel would, `..` and symlinks included.
fn protected(action: &str, a: &FsToolArgs) -> Option<Refused> {
    let mut targets: Vec<(PathBuf, bool)> = Vec::new();
    let named = |u: Option<&str>| u.filter(|u| !u.is_empty()).map(|raw| PathBuf::from(raw.strip_prefix("file://").unwrap_or(raw)));
    match action {
        "write" | "apply_patch" | "mkdir" => targets.extend(named(a.uri.as_deref()).map(|p| (p, false))),
        "rm" => targets.extend(named(a.uri.as_deref()).map(|p| (p, true))),
        "mv" => {
            targets.extend(named(a.uri.as_deref()).map(|p| (p, true)));
            targets.extend(named(a.destination.as_deref()).map(|p| (p, true)));
        }
        "patch" => {
            let cwd = std::env::current_dir().unwrap_or_default();
            if let Some(input) = a.input.as_deref() {
                targets.extend(parse_patch(input).into_iter().map(|f| (cwd.join(&f.path), false)));
            }
        }
        _ => return None,
    }
    let broker = crate::broker::state::Paths::from_env();
    for (target, whole) in targets {
        if broker.protects(&target, whole) {
            return Some(Refused(
                "PROTECTED",
                format!("{} is the tool broker's consent, trust or installed-tool state; a person changes it with hanzo-mcp broker", target.display()),
            ));
        }
    }
    None
}

impl Default for FsTool {
    fn default() -> Self {
        Self::new()
    }
}

fn read(a: &FsToolArgs) -> Answer {
    use std::fmt::Write as _;

    let p = path(a.uri.as_deref())?;
    let meta = match std::fs::metadata(&p) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(Refused("NOT_FOUND", format!("File not found: {}", p.display())));
        }
        Err(e) => return Err(io(e)),
    };
    if !meta.is_file() {
        return Err(invalid(format!("Not a file: {}", p.display())));
    }
    let raw = std::fs::read(&p).map_err(io)?;
    // An image is pixels, not text: the server sends it as an MCP image block.
    if let Some(m) = mime(&p) {
        return Ok(json!({
            "uri": file_uri(&p), "hash": content_hash(&raw), "mime": m, "size": raw.len(),
            "image": { "data": base64::engine::general_purpose::STANDARD.encode(&raw), "mimeType": m },
        }));
    }
    let text = String::from_utf8_lossy(&raw);
    let (offset, limit) = (a.offset.unwrap_or(0), a.limit.unwrap_or(2000));
    let mut total_lines = 0usize;
    let mut rendered = String::with_capacity(raw.len().min(limit.saturating_mul(128)) + 64);
    let mut shown_count = 0usize;
    for l in text.split_inclusive('\n') {
        let line_idx = total_lines;
        total_lines += 1;
        if line_idx < offset || shown_count >= limit {
            continue;
        }
        if shown_count > 0 {
            rendered.push('\n');
        }
        let l = l.trim_end_matches(['\n', '\r']);
        let _ = write!(rendered, "{:6}│", line_idx + 1);
        if l.len() <= 2000 {
            rendered.push_str(l);
        } else if let Some((cut, _)) = l.char_indices().nth(2000) {
            rendered.push_str(&l[..cut]);
            rendered.push_str("...");
        } else {
            rendered.push_str(l);
        }
        shown_count += 1;
    }
    Ok(json!({
        "uri": file_uri(&p), "text": rendered, "hash": content_hash(&raw),
        "total_lines": total_lines, "offset": offset, "limit": limit,
    }))
}

/// Verifies at the OS/FD layer that neither `p` nor its opened parent directory inode belongs
/// to the broker's protected directories (`broker/`, `trust/`, `tools/`).
fn verify_parent_not_protected(p: &Path) -> std::result::Result<(), Refused> {
    let broker = crate::broker::state::Paths::from_env();
    if broker.protects(p, false) {
        return Err(Refused(
            "PROTECTED",
            format!("{} is the tool broker's consent, trust or installed-tool state; a person changes it with hanzo-mcp broker", p.display()),
        ));
    }
    if let Some(parent) = p.parent() {
        if let Ok(dir_fd) = std::fs::File::open(parent) {
            if let Ok(meta) = dir_fd.metadata() {
                if broker.protects_meta(&meta) {
                    return Err(Refused(
                        "PROTECTED",
                        format!("{} resolves into protected broker state", p.display()),
                    ));
                }
            }
        }
    }
    Ok(())
}

/// Atomically creates a new regular file at `p` using `O_CREAT | O_EXCL | O_NOFOLLOW` (on Unix)
/// and verifies the opened FD's `(dev, ino)` is not inside protected broker state.
fn create_file_nofollow(p: &Path, content: &[u8]) -> std::result::Result<(), Refused> {
    use std::io::Write;
    verify_parent_not_protected(p)?;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(crate::broker::state::O_NOFOLLOW);
    }
    let mut f = opts.open(p).map_err(|e| match e.kind() {
        std::io::ErrorKind::AlreadyExists => {
            if std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink()) {
                Refused("PROTECTED", format!("Refusing to follow symlink on write: {}", p.display()))
            } else {
                Refused("CONFLICT", format!("File already exists: {}. Use apply_patch to edit.", p.display()))
            }
        }
        _ if e.raw_os_error() == Some(62) || e.raw_os_error() == Some(40) => {
            // ELOOP on macOS (62) or Linux (40): symlink encountered under O_NOFOLLOW.
            Refused("PROTECTED", format!("Refusing to follow symlink on write: {}", p.display()))
        }
        _ => io(e),
    })?;
    let meta = f.metadata().map_err(io)?;
    if !meta.file_type().is_file() || crate::broker::state::Paths::from_env().protects_meta(&meta) {
        let _ = std::fs::remove_file(p);
        return Err(Refused("PROTECTED", format!("{} resolved to protected broker state", p.display())));
    }
    f.write_all(content).map_err(io)?;
    f.sync_data().map_err(io)?;
    Ok(())
}

/// Opens an existing regular file for in-place edit using `O_NOFOLLOW` (on Unix), verifying
/// `lstat`/`fstat` `(dev, ino)` match and neither the file FD nor its parent FD is protected
/// broker state. All subsequent reads and writes operate strictly on this opened FD.
fn open_edit_nofollow(p: &Path) -> std::result::Result<std::fs::File, Refused> {
    verify_parent_not_protected(p)?;
    let lmeta = std::fs::symlink_metadata(p)
        .map_err(|_| Refused("NOT_FOUND", format!("File not found: {}", p.display())))?;
    if lmeta.file_type().is_symlink() {
        return Err(Refused("PROTECTED", format!("Refusing to follow symlink on edit: {}", p.display())));
    }
    if !lmeta.file_type().is_file() {
        return Err(Refused("NOT_FOUND", format!("File not found: {}", p.display())));
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(crate::broker::state::O_NOFOLLOW);
    }
    let f = opts.open(p).map_err(|e| {
        if e.raw_os_error() == Some(62) || e.raw_os_error() == Some(40) {
            Refused("PROTECTED", format!("Refusing to follow symlink on edit: {}", p.display()))
        } else if e.kind() == std::io::ErrorKind::NotFound {
            Refused("NOT_FOUND", format!("File not found: {}", p.display()))
        } else {
            io(e)
        }
    })?;
    let fmeta = f.metadata().map_err(io)?;
    if !fmeta.file_type().is_file() || crate::broker::state::Paths::from_env().protects_meta(&fmeta) {
        return Err(Refused("PROTECTED", format!("{} resolved to protected broker state", p.display())));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if lmeta.dev() != fmeta.dev() || lmeta.ino() != fmeta.ino() {
            return Err(Refused("PROTECTED", format!("{} changed concurrently during open", p.display())));
        }
    }
    Ok(f)
}

fn write(a: &FsToolArgs) -> Answer {
    let p = path(a.uri.as_deref())?;
    let content = a.content.as_deref().ok_or_else(|| invalid("content required"))?;
    if let Some(dir) = p.parent() {
        verify_parent_not_protected(&p)?;
        std::fs::create_dir_all(dir).map_err(io)?;
    }
    create_file_nofollow(&p, content.as_bytes())?;
    Ok(json!({ "uri": file_uri(&p), "hash": content_hash(content.as_bytes()), "size": content.len() }))
}

fn stat(a: &FsToolArgs) -> Answer {
    let p = path(a.uri.as_deref())?;
    let m = std::fs::metadata(&p).map_err(|_| Refused("NOT_FOUND", format!("File not found: {}", p.display())))?;
    let hash = if m.is_file() { Some(content_hash(&std::fs::read(&p).map_err(io)?)) } else { None };
    let mtime = m.modified().ok().map(|t| chrono::DateTime::<chrono::Local>::from(t).naive_local().to_string());
    Ok(json!({
        "uri": file_uri(&p), "size": m.len(), "hash": hash, "mtime": mtime,
        "is_file": m.is_file(), "is_dir": m.is_dir(),
    }))
}

fn list(a: &FsToolArgs) -> Answer {
    let p = path(a.uri.as_deref())?;
    if !p.exists() {
        return Err(Refused("NOT_FOUND", format!("Directory not found: {}", p.display())));
    }
    if !p.is_dir() {
        return Err(invalid(format!("Not a directory: {}", p.display())));
    }
    let pattern = match a.pattern.as_deref() {
        Some(g) => Some(glob::Pattern::new(g).map_err(|e| invalid(format!("Invalid pattern: {e}")))?),
        None => None,
    };
    let (depth, limit) = (a.depth.unwrap_or(1).max(1), a.limit.unwrap_or(100));
    let start: usize = a.cursor.as_deref().and_then(|c| c.parse().ok()).unwrap_or(0);
    let mut entries = Vec::new();
    let mut total = 0;
    // Sorted within each directory, each entry before its children; an entry
    // the pattern refuses is skipped with everything under it.
    let walk = WalkDir::new(&p).min_depth(1).max_depth(depth).sort_by_file_name().into_iter().filter_entry(|e| {
        e.depth() == 0 || pattern.as_ref().is_none_or(|g| g.matches(&e.file_name().to_string_lossy()))
    });
    for e in walk.filter_map(|e| e.ok()) {
        total += 1;
        if total <= start || entries.len() >= limit {
            continue;
        }
        let is_file = e.file_type().is_file();
        entries.push(json!({
            "name": e.path().strip_prefix(&p).unwrap_or(e.path()).display().to_string(),
            "uri": file_uri(e.path()),
            "is_dir": e.file_type().is_dir(),
            "size": if is_file { e.metadata().ok().map(|m| m.len()) } else { None },
        }));
    }
    let more = total > start + entries.len();
    Ok(json!({
        "uri": file_uri(&p), "entries": entries,
        "paging": { "cursor": more.then(|| (start + entries.len()).to_string()), "more": more, "total": total },
    }))
}

fn apply_patch(a: &FsToolArgs) -> Answer {
    use std::io::{Read, Seek, SeekFrom, Write};
    let p = path(a.uri.as_deref())?;
    let old = a.old_text.as_deref().ok_or_else(|| invalid("old_text required"))?;
    let new = a.new_text.as_deref().ok_or_else(|| invalid("new_text required"))?;
    // base_hash is optional (hanzo-inc/cloud#758): requiring a read first cost a
    // model a refused call, a read and a retry per edit. Without it, the unique
    // match below is the guard.
    let base = a.base_hash.as_deref().filter(|b| !b.is_empty());
    let mut f = open_edit_nofollow(&p)?;
    let mut content = String::new();
    f.read_to_string(&mut content).map_err(io)?;
    let current = content_hash(content.as_bytes());
    if let Some(base) = base.filter(|b| *b != current) {
        return Err(Refused(
            "CONFLICT",
            format!("File has changed since last read (base_hash mismatch): expected {base}, actual {current}"),
        ));
    }
    match content.matches(old).count() {
        0 => return Err(Refused("NOT_FOUND", "old_text not found in file".into())),
        1 => {}
        n => return Err(invalid(format!("old_text found {n} times. Make it more specific."))),
    }
    let next = content.replacen(old, new, 1);
    f.set_len(0).map_err(io)?;
    f.seek(SeekFrom::Start(0)).map_err(io)?;
    f.write_all(next.as_bytes()).map_err(io)?;
    f.sync_data().map_err(io)?;
    Ok(json!({ "uri": file_uri(&p), "hash": content_hash(next.as_bytes()), "previous_hash": current }))
}

/// One file operation of a Rust-grammar patch.
#[derive(Debug, Clone, PartialEq)]
pub enum PatchOp {
    Add,
    Update,
    Delete,
}

/// One file of a patch: its hunks, or for Add its whole content.
#[derive(Debug, Clone)]
pub struct PatchFile {
    pub op: PatchOp,
    pub path: String,
    pub hunks: Vec<PatchHunk>,
    pub content: String,
}

#[derive(Debug, Clone, Default)]
pub struct PatchHunk {
    pub context: String,
    pub old_lines: Vec<String>,
    pub new_lines: Vec<String>,
}

/// Parse `*** Begin Patch` / `*** Add|Update|Delete File:` / `@@` / `-old` `+new`.
pub fn parse_patch(text: &str) -> Vec<PatchFile> {
    let mut files = Vec::new();
    let mut file: Option<PatchFile> = None;
    let mut hunk: Option<PatchHunk> = None;
    let close = |file: &mut Option<PatchFile>, hunk: &mut Option<PatchHunk>, files: &mut Vec<PatchFile>| {
        if let Some(mut f) = file.take() {
            f.hunks.extend(hunk.take());
            files.push(f);
        }
        *hunk = None;
    };
    for line in text.trim().lines() {
        if matches!(line.trim(), "*** Begin Patch" | "*** End Patch") {
            continue;
        }
        let op = [("*** Add File:", PatchOp::Add), ("*** Update File:", PatchOp::Update), ("*** Delete File:", PatchOp::Delete)]
            .into_iter()
            .find_map(|(tag, op)| line.strip_prefix(tag).map(|p| (op, p.trim().to_string())));
        if let Some((op, path)) = op {
            close(&mut file, &mut hunk, &mut files);
            file = Some(PatchFile { op, path, hunks: Vec::new(), content: String::new() });
            continue;
        }
        let Some(f) = file.as_mut() else { continue };
        if line.starts_with("@@") {
            f.hunks.extend(hunk.take());
            hunk = Some(PatchHunk { context: line.trim().to_string(), ..Default::default() });
        } else if f.op == PatchOp::Add {
            f.content.push_str(line.strip_prefix('+').unwrap_or(line));
            f.content.push('\n');
        } else if let Some(h) = hunk.as_mut() {
            if let Some(l) = line.strip_prefix('-') {
                h.old_lines.push(l.to_string());
            } else if let Some(l) = line.strip_prefix('+') {
                h.new_lines.push(l.to_string());
            } else if let Some(l) = line.strip_prefix(' ') {
                h.old_lines.push(l.to_string());
                h.new_lines.push(l.to_string());
            }
        }
    }
    close(&mut file, &mut hunk, &mut files);
    files
}

/// A unified-diff range (`@@ -1,3 +1,4 @@`) is not text of the file.
static DIFF_RANGE: once_cell::sync::Lazy<regex::Regex> =
    once_cell::sync::Lazy::new(|| regex::Regex::new(r"^-\d+(,\d+)? \+\d+(,\d+)? @@").unwrap());

fn apply_update_hunks(original: &str, hunks: &[PatchHunk]) -> std::result::Result<(String, usize), String> {
    let had_trailing_newline = original.ends_with('\n');
    let mut content = original.to_string();
    let mut applied = 0usize;

    for (idx, h) in hunks.iter().enumerate() {
        let (old, new) = (h.old_lines.join("\n"), h.new_lines.join("\n"));
        let anchor = h.context.strip_prefix("@@").unwrap_or(&h.context).trim();
        if !old.is_empty() {
            let anchor = if DIFF_RANGE.is_match(anchor) { "" } else { anchor };
            let at = content.find(anchor).ok_or_else(|| format!("Hunk {} failed to apply: anchor not found ({})", idx + 1, anchor))?;
            // From the start of the anchor's line, so a hunk may also edit that line.
            let from = content[..at].rfind('\n').map_or(0, |i| i + 1);
            if let Some(pos) = content[from..].find(&old).map(|i| from + i) {
                content.replace_range(pos..pos + old.len(), &new);
                applied += 1;
            } else {
                return Err(format!("Hunk {} failed to apply: context not found ({})", idx + 1, h.context));
            }
        } else if !new.is_empty() {
            if !anchor.is_empty() {
                if let Some(pos) = content.find(anchor) {
                    let line_end = content[pos..].find('\n').map(|i| pos + i + 1).unwrap_or(content.len());
                    let mut insertion = String::new();
                    if line_end == content.len() && !content.ends_with('\n') {
                        insertion.push('\n');
                    }
                    insertion.push_str(&new);
                    insertion.push('\n');
                    content.insert_str(line_end, &insertion);
                    applied += 1;
                } else {
                    return Err(format!("Hunk {} failed to apply: anchor not found ({})", idx + 1, anchor));
                }
            } else {
                if !content.is_empty() && !content.ends_with('\n') {
                    content.push('\n');
                }
                content.push_str(&new);
                if had_trailing_newline && !content.ends_with('\n') {
                    content.push('\n');
                }
                applied += 1;
            }
        }
    }

    Ok((content, applied))
}

fn patch(a: &FsToolArgs) -> Answer {
    let input = a.input.as_deref().filter(|s| !s.trim().is_empty()).ok_or_else(|| invalid("Patch input is required"))?;
    let files = parse_patch(input);
    if files.is_empty() {
        return Err(invalid("No file operations found in patch"));
    }
    let cwd = std::env::current_dir().map_err(io)?;
    let results: Vec<Value> = files
        .iter()
        .map(|f| {
            let p = cwd.join(&f.path);
            let op = format!("{:?}", f.op).to_lowercase();
            let done = (|| -> std::result::Result<Value, String> {
                match f.op {
                    PatchOp::Add => {
                        if let Some(dir) = p.parent() {
                            verify_parent_not_protected(&p).map_err(|r| r.1)?;
                            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
                        }
                        create_file_nofollow(&p, f.content.as_bytes()).map_err(|r| r.1)?;
                        Ok(json!({ "hash": content_hash(f.content.as_bytes()) }))
                    }
                    PatchOp::Update => {
                        use std::io::{Read, Seek, SeekFrom, Write};
                        let mut fd = open_edit_nofollow(&p).map_err(|r| r.1)?;
                        let mut original = String::new();
                        fd.read_to_string(&mut original).map_err(|e| e.to_string())?;
                        let (content, applied) = apply_update_hunks(&original, &f.hunks)?;
                        fd.set_len(0).map_err(|e| e.to_string())?;
                        fd.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
                        fd.write_all(content.as_bytes()).map_err(|e| e.to_string())?;
                        fd.sync_data().map_err(|e| e.to_string())?;
                        Ok(json!({ "hash": content_hash(content.as_bytes()), "hunks_applied": applied }))
                    }
                    PatchOp::Delete if std::fs::symlink_metadata(&p).is_err() => Ok(json!({ "message": "File already deleted" })),
                    PatchOp::Delete => {
                        verify_parent_not_protected(&p).map_err(|r| r.1)?;
                        std::fs::remove_file(&p).map(|_| json!({})).map_err(|e| e.to_string())
                    }
                }
            })();
            let mut r = json!({ "op": op, "path": p.display().to_string() });
            match done {
                Ok(extra) => {
                    r["success"] = json!(true);
                    r.as_object_mut().unwrap().extend(extra.as_object().cloned().unwrap_or_default());
                }
                Err(e) => {
                    r["success"] = json!(false);
                    r["error"] = json!(e);
                }
            }
            r
        })
        .collect();
    let success = results.iter().all(|r| r["success"] == true);
    Ok(json!({ "results": results, "total": results.len(), "success": success }))
}

/// `search_text`: a regex over the files under `uri` (a directory or one file), best files
/// first, a page of the ranked list at a time. The engine is `hanzo_trigram`, in process: no
/// `rg` is spawned, `.gitignore` and hidden files are honoured as `rg` honours them, and a
/// glob that names a document type (`*.pdf`, `*.docx`, `*.zip`) reads documents too.
fn search_text(a: &FsToolArgs) -> Answer {
    let pattern = a.pattern.as_deref().filter(|p| !p.is_empty()).ok_or_else(|| invalid("pattern required"))?;
    let target = match a.uri.as_deref() {
        Some(u) => path(Some(u))?,
        None => PathBuf::from("."),
    };
    let limit = a.limit.unwrap_or(50);
    let start: usize = a.cursor.as_deref().and_then(|c| c.parse().ok()).unwrap_or(0);

    let (root, paths) = match target.is_file() {
        true => (target.parent().map(Path::to_path_buf).unwrap_or_default(), vec![target.clone()]),
        false => (target.clone(), Vec::new()),
    };
    let mut query = crate::trigram::Query::text(&root, pattern);
    query.paths = paths;
    query.glob = a.glob.iter().cloned().collect();
    query.documents = a.glob.as_deref().is_some_and(crate::trigram::names_document);
    // One more than the page, to learn whether another page follows.
    query.limit = Some(start.saturating_add(limit).saturating_add(1));
    let hits = crate::trigram::search(&query).map_err(|e| match e {
        crate::trigram::Error::Pattern(m) => invalid(format!("Invalid regex or glob: {m}")),
        crate::trigram::Error::Io(p, e) if e.kind() == std::io::ErrorKind::NotFound => {
            Refused("NOT_FOUND", format!("Path not found: {}", p.display()))
        }
        e => Refused("INTERNAL_ERROR", e.to_string()),
    })?;
    let more = hits.len() > start.saturating_add(limit);
    let matches: Vec<Value> = hits
        .iter()
        .skip(start)
        .take(limit)
        .map(|hit| {
            let mut m = json!({
                "uri": file_uri(&root.join(&hit.path)),
                "line": hit.line,
                "text": hit.excerpt.trim(),
            });
            // A hit inside a document says where: the archive members, then the page, slide,
            // paragraph or cell. Plain files carry neither key.
            if let Some(entry) = &hit.entry {
                m["entry"] = json!(entry);
            }
            if let Some(place) = &hit.place {
                m["place"] = json!(place);
            }
            m
        })
        .collect();
    Ok(json!({
        "pattern": pattern, "matches": matches,
        "paging": { "cursor": more.then(|| (start + matches.len()).to_string()), "more": more },
    }))
}

fn mv(a: &FsToolArgs) -> Answer {
    let src = path(a.uri.as_deref())?;
    let dst = path(a.destination.as_deref()).map_err(|Refused(c, m)| Refused(c, format!("destination: {m}")))?;
    let broker = crate::broker::state::Paths::from_env();
    if broker.protects(&src, true) || broker.protects(&dst, true) {
        return Err(Refused("PROTECTED", format!("{} or {} is protected broker state", src.display(), dst.display())));
    }
    verify_parent_not_protected(&dst)?;
    if std::fs::symlink_metadata(&src).is_err() {
        return Err(Refused("NOT_FOUND", format!("Source not found: {}", src.display())));
    }
    if let Some(dir) = dst.parent() {
        std::fs::create_dir_all(dir).map_err(io)?;
    }
    verify_parent_not_protected(&dst)?;
    std::fs::rename(&src, &dst).map_err(io)?;
    Ok(json!({ "source": format!("file://{}", src.display()), "destination": file_uri(&dst), "moved": true }))
}

fn mkdir(a: &FsToolArgs) -> Answer {
    let p = path(a.uri.as_deref())?;
    if p.exists() {
        if p.is_dir() {
            return Ok(json!({ "uri": file_uri(&p), "created": false }));
        }
        return Err(Refused("CONFLICT", format!("Path exists and is not a directory: {}", p.display())));
    }
    std::fs::create_dir_all(&p).map_err(io)?;
    Ok(json!({ "uri": file_uri(&p), "created": true }))
}

fn rm(a: &FsToolArgs) -> Answer {
    if !a.confirm {
        return Err(invalid("rm requires confirm=true for safety"));
    }
    let p = path(a.uri.as_deref())?;
    let broker = crate::broker::state::Paths::from_env();
    if broker.protects(&p, true) {
        return Err(Refused("PROTECTED", format!("{} is protected broker state", p.display())));
    }
    let m = std::fs::symlink_metadata(&p).map_err(|_| Refused("NOT_FOUND", format!("Path not found: {}", p.display())))?;
    if broker.protects_meta(&m) {
        return Err(Refused("PROTECTED", format!("{} is protected broker state", p.display())));
    }
    let uri = file_uri(&p);
    if m.file_type().is_dir() {
        std::fs::remove_dir_all(&p).map_err(io)?;
    } else {
        std::fs::remove_file(&p).map_err(io)?;
    }
    Ok(json!({ "uri": uri, "removed": true }))
}

/// MCP Tool Definition
#[derive(Debug, Serialize, Deserialize)]
pub struct FsToolDefinition {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

impl FsToolDefinition {
    pub fn new() -> Self {
        Self {
            name: "fs".to_string(),
            description: DESCRIPTION.to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["read", "write", "stat", "list", "apply_patch", "patch", "search_text", "mv", "mkdir", "rm", "help"],
                        "default": "help"
                    },
                    "uri": {"type": "string", "description": "Absolute path or file:// URI (path is accepted too)"},
                    "content": {"type": "string", "description": "write: the new file's content"},
                    "encoding": {"type": "string", "default": "utf-8"},
                    "offset": {"type": "integer", "description": "read: first line, 0-based", "default": 0},
                    "limit": {"type": "integer", "description": "read: lines (2000); list: entries (100); search_text: matches (50)"},
                    "cursor": {"type": "string", "description": "list/search_text: the page after this cursor"},
                    "depth": {"type": "integer", "description": "list: levels", "default": 1},
                    "pattern": {"type": "string", "description": "list: name glob; search_text: regex"},
                    "glob": {"type": "string", "description": "search_text: file glob"},
                    "old_text": {"type": "string", "description": "apply_patch (required): the text to replace; must match the file exactly once"},
                    "new_text": {"type": "string", "description": "apply_patch (required): its replacement"},
                    "base_hash": {"type": "string", "description": "apply_patch (optional): the hash read/stat returned; the edit is refused if the file changed since"},
                    "input": {"type": "string", "description": "patch: *** Begin Patch … *** End Patch"},
                    "destination": {"type": "string", "description": "mv: where to"},
                    "confirm": {"type": "boolean", "description": "rm: required", "default": false}
                },
                "required": ["action"]
            }),
        }
    }
}

impl Default for FsToolDefinition {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patch_grammar_parses_like_python() {
        let files = parse_patch(
            "*** Begin Patch\n*** Add File: a.txt\n+one\n+two\n*** Update File: b.txt\n@@ fn x\n-old\n+new\n keep\n*** Delete File: c.txt\n*** End Patch\n",
        );
        assert_eq!(files.len(), 3);
        assert_eq!((files[0].op.clone(), files[0].content.as_str()), (PatchOp::Add, "one\ntwo\n"));
        assert_eq!(files[1].hunks[0].old_lines, vec!["old", "keep"]);
        assert_eq!(files[1].hunks[0].new_lines, vec!["new", "keep"]);
        assert_eq!((files[2].op.clone(), files[2].path.as_str()), (PatchOp::Delete, "c.txt"));
    }

    #[test]
    fn hash_is_sha256_hex() {
        assert_eq!(content_hash(b"hello"), "sha256:2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824");
    }

    #[test]
    fn patch_update_rejects_unmatched_hunk_without_partial_apply() {
        let files = parse_patch(
            "*** Begin Patch\n*** Update File: u.txt\n@@\n-alpha\n+ALPHA\n@@\n-does-not-exist\n+X\n*** End Patch\n",
        );
        let res = apply_update_hunks("alpha\nbeta\ngamma\n", &files[0].hunks);
        assert!(res.is_err());
    }

    #[test]
    fn patch_update_honors_anchor_for_pure_insertion() {
        let files = parse_patch(
            "*** Begin Patch\n*** Update File: u.txt\n@@ alpha\n+inserted\n*** End Patch\n",
        );
        let (updated, applied) = apply_update_hunks("alpha\nbeta\ngamma\n", &files[0].hunks).unwrap();
        assert_eq!(applied, 1);
        assert_eq!(updated, "alpha\ninserted\nbeta\ngamma\n");
    }
}
