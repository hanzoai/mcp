//! Roots explicitly registered by one MCP server. A tool call cannot change them.
use super::{parse_patch, path, FsToolArgs, Refused};
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, RwLock};

#[derive(Clone, Default)]
pub(crate) struct Roots(Arc<RwLock<Vec<Option<PathBuf>>>>);

fn denied() -> Refused {
    Refused(
        "OUTSIDE_PROJECT",
        "File access requires a configured project directory".into(),
    )
}

impl Roots {
    pub(crate) fn add(&self, dir: &Path) {
        let root = dir.canonicalize().ok().filter(|p| p.is_dir());
        if let Ok(mut roots) = self.0.write() {
            roots.push(root);
        }
    }

    pub(super) fn check(&self, action: &str, args: &FsToolArgs) -> Result<(), Refused> {
        if action == "help" {
            return Ok(());
        }
        let roots = self.0.read().map_err(|_| denied())?;
        if roots.is_empty() {
            return Ok(());
        }
        let check = |target: &Path, whole: bool| -> Result<(), Refused> {
            let resolved = resolve(target)?;
            let within = |p: &Path| roots.iter().flatten().any(|base| p.starts_with(base));
            if !within(&resolved) {
                return Err(denied());
            }
            if whole
                && roots
                    .iter()
                    .flatten()
                    .any(|base| base.starts_with(&resolved))
            {
                return Err(denied());
            }
            // An operation on a link can change the directory containing the link.
            if std::fs::symlink_metadata(target).is_ok_and(|m| m.file_type().is_symlink()) {
                let parent = target.parent().ok_or_else(denied)?;
                if !within(&resolve(parent)?) {
                    return Err(denied());
                }
            }
            Ok(())
        };
        match action {
            "patch" => {
                let cwd = std::env::current_dir().map_err(|_| denied())?;
                for file in parse_patch(args.input.as_deref().unwrap_or("")) {
                    check(&cwd.join(file.path), true)?;
                }
            }
            "search_text" if args.uri.is_none() => check(Path::new("."), false)?,
            "mv" => {
                check(&path(args.uri.as_deref())?, true)?;
                check(&path(args.destination.as_deref())?, true)?;
            }
            "read" | "stat" | "list" | "write" | "mkdir" | "search_text" | "apply_patch" | "rm" => {
                check(&path(args.uri.as_deref())?, action == "rm")?;
            }
            _ => return Err(super::invalid("Unknown filesystem action")),
        }
        Ok(())
    }
}

// New files may have missing parents. Resolve the existing prefix and append
// only normal missing components. An unreadable or dangling link is an error.
fn resolve(target: &Path) -> Result<PathBuf, Refused> {
    let mut cursor = target;
    let mut missing = Vec::new();
    loop {
        match std::fs::symlink_metadata(cursor) {
            Ok(_) => {
                let mut base = cursor.canonicalize().map_err(|_| denied())?;
                for part in missing.into_iter().rev() {
                    base.push(part)
                }
                return Ok(base);
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {
                let Some(Component::Normal(part)) = cursor.components().next_back() else {
                    return Err(denied());
                };
                missing.push(part);
                cursor = cursor.parent().ok_or_else(denied)?;
            }
            Err(_) => return Err(denied()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn request(v: serde_json::Value) -> FsToolArgs {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn roots_are_per_server_and_include_new_descendants() {
        let temp = tempfile::tempdir().unwrap();
        let here = temp.path().join("project");
        let there = temp.path().join("project copy");
        std::fs::create_dir(&here).unwrap();
        std::fs::create_dir(&there).unwrap();
        let mut args = request(json!({"uri":here.join("new/note.txt")}));
        let one = Roots::default();
        let two = Roots::default();
        let tools = one.clone();
        one.add(&here);
        two.add(&there);
        assert!(tools.check("write", &args).is_ok());
        assert!(two.check("write", &args).is_err());
        args.destination = Some(there.join("copy.txt").to_string_lossy().into_owned());
        assert!(tools.check("mv", &args).is_err());
        one.add(&there);
        assert!(tools.check("mv", &args).is_ok());
        assert!(one.check("rm", &request(json!({"uri":here}))).is_err());
    }

    #[test]
    fn invalid_root_does_not_grant_access() {
        let temp = tempfile::tempdir().unwrap();
        let roots = Roots::default();
        roots.add(&temp.path().join("missing"));
        let a = request(json!({"uri":temp.path()}));
        assert!(roots.check("list", &a).is_err());
        assert!(Roots::default().check("list", &a).is_ok());
    }

    #[tokio::test]
    async fn all_patch_paths_are_authorized_before_a_write() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("project");
        std::fs::create_dir(&root).unwrap();
        let a = root.join("one.txt");
        let b = tmp.path().join("two.txt");
        let files = Roots::default();
        files.add(&root);
        let patch = format!(
            "*** Begin Patch\n*** Add File: {}\n+one\n*** Add File: {}\n+two\n*** End Patch\n",
            a.display(),
            b.display()
        );
        let args = request(json!({"action":"patch","input":patch}));
        let result = super::super::FsTool::new()
            .execute_in(args, &files)
            .await
            .unwrap();
        let msg: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert_eq!(msg["error"]["code"], "OUTSIDE_PROJECT");
        assert!(!a.exists() && !b.exists());
    }

    #[cfg(unix)]
    #[test]
    fn links_inside_the_project_are_readable() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("project");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("LLM.md"), "test").unwrap();
        symlink("LLM.md", root.join("AGENTS.md")).unwrap();
        symlink(tmp.path(), root.join("external")).unwrap();
        symlink("absent", root.join("unresolved")).unwrap();
        let files = Roots::default();
        files.add(&root);
        for (name, valid) in [
            ("AGENTS.md", true),
            ("external/new", false),
            ("unresolved", false),
        ] {
            let args = request(json!({"path":root.join(name)}));
            assert_eq!(files.check("read", &args).is_ok(), valid)
        }
    }
}
