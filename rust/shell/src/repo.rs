//! Whether git can be run in a folder without running anything the repository
//! chose: its config names no program, it has no hooks and no submodule.

use std::path::{Path, PathBuf};

/// The keys of a repository's own config that name nothing to run.
fn harmless(section: &str, key: &str) -> bool {
    match section {
        "core" => matches!(
            key,
            "repositoryformatversion" | "filemode" | "bare" | "logallrefupdates" | "ignorecase" | "precomposeunicode" | "symlinks"
        ),
        "remote" => matches!(key, "url" | "pushurl" | "fetch" | "tagopt" | "prune"),
        "branch" => matches!(key, "remote" | "merge" | "rebase" | "vscode-merge-base"),
        "user" => matches!(key, "name" | "email" | "signingkey"),
        _ => false,
    }
}

fn config(text: &str) -> bool {
    let mut section = String::new();
    text.lines().map(str::trim).all(|line| {
        if line.is_empty() || line.starts_with(['#', ';']) {
            true
        } else if line.ends_with('\\') {
            false
        } else if let Some(head) = line.strip_prefix('[') {
            let Some(head) = head.strip_suffix(']') else {
                return false;
            };
            section = head
                .split([' ', '.'])
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();
            true
        } else {
            let key = line.split('=').next().unwrap_or("").trim();
            harmless(&section, &key.to_ascii_lowercase())
        }
    })
}

/// The git directory that serves `folder`, and the one that holds its config.
fn find(folder: &Path) -> Option<(PathBuf, PathBuf)> {
    for dir in folder.ancestors() {
        let dot = dir.join(".git");
        if dot.is_dir() {
            return Some((dot.clone(), dot));
        }
        if dot.is_file() {
            let text = std::fs::read_to_string(&dot).ok()?;
            let own = dir.join(text.trim().strip_prefix("gitdir: ")?);
            let common = match std::fs::read_to_string(own.join("commondir")) {
                Ok(c) => own.join(c.trim()),
                Err(_) => own.clone(),
            };
            return Some((own, common));
        }
        // A bare repository laid out in the folder itself is found by git too.
        if dir.join("HEAD").exists() && dir.join("objects").exists() {
            return None;
        }
    }
    None
}

/// Whether the index holds no link to another repository, which `status` and
/// `diff` would enter and obey.
fn alone(index: &Path) -> bool {
    let data = match std::fs::read(index) {
        Ok(data) => data,
        Err(e) => return e.kind() == std::io::ErrorKind::NotFound,
    };
    let word = |at: usize| Some(u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?));
    let (Some(version @ (2 | 3)), Some(entries)) = (word(4), word(8)) else {
        return false;
    };
    let mut at = 12;
    for _ in 0..entries {
        let (Some(mode), Some(flags)) = (word(at + 24), data.get(at + 60..at + 62)) else {
            return false;
        };
        if mode >> 12 == 0o16 {
            return false;
        }
        let extended = usize::from(version == 3 && flags[0] & 0x40 != 0) * 2;
        let name = at + 62 + extended;
        let Some(length) = data.get(name..).and_then(|d| d.iter().position(|&b| b == 0)) else {
            return false;
        };
        // Entries are padded with one to eight zeros to a multiple of eight.
        at += (name - at + length + 8) & !7;
    }
    true
}

pub(crate) fn quiet(folder: &Path) -> bool {
    let Some((own, common)) = find(folder) else {
        return false;
    };
    let hooks = match std::fs::read_dir(common.join("hooks")) {
        Ok(entries) => entries
            .flatten()
            .all(|e| e.file_name().to_string_lossy().ends_with(".sample")),
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    };
    hooks
        && !common.join("modules").exists()
        && !own.join("config.worktree").exists()
        && std::fs::read_to_string(common.join("config")).is_ok_and(|c| config(&c))
        && alone(&own.join("index"))
}
