//! The applications installed on this computer: what `open` may be given.

use std::path::PathBuf;

/// One application: the name a person calls it and the one it opens under.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct App {
    pub name: String,
    pub id: String,
}

fn var(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).map(PathBuf::from)
}

/// Where this system keeps the entries of its applications.
fn roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if cfg!(target_os = "macos") {
        roots.push("/Applications".into());
        roots.push("/System/Applications".into());
        // The simulators and tools Xcode carries inside itself.
        roots.push("/Applications/Xcode.app/Contents/Developer/Applications".into());
        roots.extend(var("HOME").map(|h| h.join("Applications")));
    } else if cfg!(target_os = "windows") {
        for base in ["ProgramData", "APPDATA"] {
            roots.extend(var(base).map(|p| p.join("Microsoft/Windows/Start Menu/Programs")));
        }
    } else {
        roots.extend(
            var("XDG_DATA_HOME")
                .or_else(|| var("HOME").map(|h| h.join(".local/share")))
                .map(|p| p.join("applications")),
        );
        let shared = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| {
            "/usr/local/share:/usr/share:/var/lib/flatpak/exports/share:/var/lib/snapd/desktop"
                .into()
        });
        roots.extend(
            shared
                .split(':')
                .map(|d| PathBuf::from(d).join("applications")),
        );
    }
    roots
}

/// The name a desktop entry shows, when it is an application with a window.
fn entry(text: &str) -> Option<String> {
    let mut lines = text.lines().skip_while(|l| l.trim() != "[Desktop Entry]");
    lines.next()?;
    let mut name = None;
    for line in lines.take_while(|l| !l.starts_with('[')) {
        match line.split_once('=').map(|(k, v)| (k.trim(), v.trim())) {
            Some(("Name", v)) => name = name.or(Some(v.to_string())),
            Some(("NoDisplay" | "Hidden" | "Terminal", "true")) => return None,
            Some(("Type", v)) if v != "Application" => return None,
            _ => {}
        }
    }
    name
}

/// The program a desktop entry runs, when running it alone is the application.
fn runs(text: &str) -> Option<String> {
    let mut lines = text.lines().skip_while(|l| l.trim() != "[Desktop Entry]");
    lines.next()?;
    lines
        .take_while(|l| !l.starts_with('['))
        .find_map(|l| l.strip_prefix("Exec="))
        .and_then(crate::brain::apps::program)
}

/// Every application, the person's own entries first.
pub fn installed() -> Vec<App> {
    let mut apps: Vec<App> = Vec::new();
    let mut folders = roots();
    folders.reverse();
    while let Some(folder) = folders.pop() {
        let Ok(entries) = std::fs::read_dir(&folder) else {
            continue;
        };
        for item in entries.flatten() {
            let path = item.path();
            let file = item.file_name().to_string_lossy().into_owned();
            let kind = path.extension().and_then(|e| e.to_str()).unwrap_or("");
            let found = match kind {
                "desktop" if cfg!(target_os = "linux") => {
                    let text = std::fs::read_to_string(&path).unwrap_or_default();
                    entry(&text).map(|name| {
                        // Asked for by its program, it opens under its entry too.
                        if let Some(program) = runs(&text) {
                            apps.push(App {
                                name: program,
                                id: file.clone(),
                            });
                        }
                        App { name, id: file }
                    })
                }
                "app" if cfg!(target_os = "macos") => path.file_stem().map(|s| {
                    let name = s.to_string_lossy().into_owned();
                    App {
                        id: name.clone(),
                        name,
                    }
                }),
                "lnk" if cfg!(target_os = "windows") => path.file_stem().map(|s| App {
                    name: s.to_string_lossy().into_owned(),
                    id: path.to_string_lossy().into_owned(),
                }),
                _ => {
                    // Menus nest: Utilities on macOS, groups in the Start menu.
                    if path.is_dir() && kind.is_empty() {
                        folders.push(path);
                    }
                    None
                }
            };
            if let Some(app) = found {
                if !apps.iter().any(|a| a.id == app.id) {
                    apps.push(app);
                }
            }
        }
    }
    apps
}

/// The one `target` names: its id, else the name it shows, whatever the case.
pub fn find<'a>(apps: &'a [App], target: &str) -> Option<&'a App> {
    let target = target.trim();
    apps.iter()
        .find(|a| a.id == target)
        .or_else(|| apps.iter().find(|a| a.name.eq_ignore_ascii_case(target)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_application_with_a_window_is_an_entry() {
        let shown = "[Desktop Entry]\nType=Application\nName=Calculator\nExec=calc\n[Desktop Action x]\nName=Other\n";
        assert_eq!(entry(shown).as_deref(), Some("Calculator"));
        for hidden in ["Terminal=true", "NoDisplay=true", "Type=Link"] {
            assert_eq!(
                entry(&format!("[Desktop Entry]\nName=Vim\n{hidden}\n")),
                None
            );
        }
        let apps = [App {
            name: "Calculator".into(),
            id: "org.gnome.Calculator.desktop".into(),
        }];
        assert!(find(&apps, "calculator").is_some());
        assert!(find(&apps, "crontab").is_none());
    }

    #[test]
    fn a_program_opens_under_its_entry() {
        let shown = "[Desktop Entry]\nName=Calculator\nExec=/usr/bin/gnome-calculator %U\n";
        assert_eq!(runs(shown).as_deref(), Some("gnome-calculator"));
        assert_eq!(
            runs("[Desktop Entry]\nName=G\nExec=flatpak run org.gimp.GIMP\n"),
            None
        );
    }

    #[test]
    fn an_id_is_taken_before_a_name_and_only_the_entry_itself_is_read() {
        let app = |name: &str, id: &str| App {
            name: name.into(),
            id: id.into(),
        };
        let apps = [app("term", "a.desktop"), app("Other", "term")];
        assert_eq!(find(&apps, " term "), Some(&apps[1]));
        assert_eq!(find(&apps, "TERM"), Some(&apps[0]));
        let text = "[Other]\nName=No\n[Desktop Entry]\nName[de]=Rechner\nName=Calc\nName=Two\n[Desktop Action x]\nExec=other\n";
        assert_eq!(entry(text).as_deref(), Some("Calc"));
        assert_eq!(runs(text), None);
        assert_eq!(entry("Name=Loose\n"), None);
    }
}
