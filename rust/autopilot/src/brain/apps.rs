//! The applications installed here. Read once, then again only when the file
//! system says a directory changed: a request never scans.

use super::find::{name, near, Name};
use super::lang::{self, edits, plain};
use super::sound;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct App {
    pub name: String,
    /// What `Act::Open` is given.
    pub open: String,
    /// Every name it goes by, folded.
    keys: Vec<String>,
    /// What the system knows it as: its entry's file, else its name.
    id: String,
}

pub(super) struct Apps {
    roots: Vec<PathBuf>,
    list: Vec<App>,
    watch: watch::Watch,
    /// The `id` of the browser the person has chosen.
    browser: fn() -> Option<String>,
}

impl Apps {
    /// Whether an application's own name is exactly `name`.
    pub fn called(&self, name: &str) -> bool {
        self.list.iter().any(|a| plain(&a.name) == name)
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }
}

/// Menus nest applications one or two folders down.
const DEPTH: u8 = 3;

/// The names one browser is asked for by; any other word for one means the
/// person's own.
const BRANDS: &[&str] = &[
    "safari",
    "firefox",
    "chrome",
    "chromium",
    "google chrome",
    "edge",
    "msedge",
    "microsoft edge",
];

/// The browser and the mail application each system comes with, then others.
const BROWSERS: &[&str] = if cfg!(target_os = "macos") {
    &["safari", "google chrome", "chrome", "firefox"]
} else if cfg!(windows) {
    &["microsoft edge", "google chrome", "firefox"]
} else {
    &["firefox", "google chrome", "chromium", "chrome"]
};
const MAIL: &[&str] = if cfg!(windows) {
    &["outlook", "mail", "thunderbird"]
} else {
    &["mail", "thunderbird", "outlook"]
};

impl Apps {
    /// The applications of this system.
    pub fn system() -> Apps {
        Apps {
            browser: default::browser,
            ..Apps::new(roots())
        }
    }

    pub fn new(roots: Vec<PathBuf>) -> Apps {
        let mut apps = Apps {
            roots,
            list: Vec::new(),
            watch: watch::Watch::default(),
            browser: || None,
        };
        apps.read();
        apps
    }

    pub(crate) fn from_installed(installed: &[crate::apps::App]) -> Apps {
        let mut list: Vec<App> = installed
            .iter()
            .map(|a| App {
                name: a.name.clone(),
                open: a.id.clone(),
                keys: names(&a.name),
                id: a.id.clone(),
            })
            .collect();
        list.sort_by(|a, b| a.name.cmp(&b.name));
        Apps {
            roots: Vec::new(),
            list,
            watch: watch::Watch::default(),
            browser: || None,
        }
    }

    fn read(&mut self) {
        let mut list = Vec::new();
        // Watched before it is read, so nothing falls between.
        let mut watch = watch::Watch::default();
        for root in &self.roots {
            // A root that is not there yet is seen through its parent.
            let mut at = root.as_path();
            while !at.is_dir() {
                match at.parent() {
                    Some(parent) => at = parent,
                    None => break,
                }
            }
            watch.add(at);
            walk(root, DEPTH, &mut watch, &mut list);
        }
        // The first root wins, as the person's own entry does.
        let mut seen = std::collections::HashSet::new();
        list.retain(|(id, _): &(String, Option<App>)| seen.insert(id.clone()));
        self.list = list.into_iter().filter_map(|(_, app)| app).collect();
        self.list.sort_by(|a, b| a.name.cmp(&b.name));
        self.watch = watch;
    }

    /// The applications a name means: exactly, by meaning, by its words, or
    /// nearly. More than one means they fit equally well.
    pub fn find(&mut self, want: &Name) -> Vec<App> {
        let mut found = self.said(want);
        // "aside browser": the word for its kind is not part of the name.
        if found.is_empty() {
            if let Some((head, last)) = want.bare.rsplit_once(' ') {
                if lang::meanings(last).contains(&"browser") {
                    found = self.said(&name(head, 0));
                }
            }
        }
        match &want.stem {
            Some(stem) if found.is_empty() => self.find(stem),
            _ => found,
        }
    }

    fn said(&mut self, want: &Name) -> Vec<App> {
        if !self.roots.is_empty() && self.watch.changed() {
            self.read();
        }
        // "the aside tab" is a tab, whatever application is called Aside.
        let thing = matches!(
            want.role,
            Some("tab" | "page" | "link" | "menu" | "field" | "button" | "check")
        );
        if thing || want.bare.is_empty() || lang::is("w.article", &want.bare) {
            return Vec::new();
        }
        let meant = lang::meanings(&want.bare);
        let tier = |app: &App| -> Option<u8> {
            // Its own name before what another is called in some language.
            if app.keys.contains(&want.bare) {
                return Some(u8::from(plain(&app.name) != want.bare));
            }
            if app
                .keys
                .iter()
                .any(|k| lang::meanings(k).iter().any(|m| meant.contains(m)))
            {
                return Some(2);
            }
            // "calculator" is the application called "GNOME Calculator".
            // Two letters are too little to be part of a name.
            if want.bare.chars().count() == 2 && want.bare.chars().all(|c| c.is_ascii_alphabetic())
            {
                return None;
            }
            if app
                .keys
                .iter()
                .any(|k| k.split(' ').any(|w| w == want.bare) || k.replace(' ', "") == want.bare)
            {
                return Some(3);
            }
            // Every word said is a word of the name: "t3 code".
            let holds = |k: &String| {
                want.bare.len() >= 3
                    && want
                        .bare
                        .split(' ')
                        .all(|w| k.split([' ', '-']).any(|h| h == w))
            };
            if app.keys.iter().any(holds) {
                return Some(4);
            }
            if app.keys.iter().any(|k| near(&want.bare, k)) {
                return Some(5);
            }
            // Said in other letters, or one word heard wrong: "male".
            let heard = |k: &String| {
                if want.bare.is_ascii() {
                    !want.bare.contains(' ')
                        && want.bare.len() >= 4
                        && want.bare.len() == k.len()
                        && want.bare.as_bytes()[0] == k.as_bytes()[0]
                        && edits(&want.bare, k) <= 2
                        && sound::of(&want.bare) == sound::of(k)
                } else {
                    sound::alike(&want.bare, k)
                }
            };
            app.keys.iter().any(heard).then_some(6)
        };
        let best = self.list.iter().filter_map(tier).min();
        let mut found: Vec<App> = self
            .list
            .iter()
            .filter(|a| best.is_some() && tier(a) == best)
            .cloned()
            .collect();
        // One application entered twice is one.
        found.dedup_by(|a, b| plain(&a.name) == plain(&b.name));
        // "the browser" is the one the person has chosen.
        let generic = meant.contains(&"browser") && !BRANDS.contains(&want.bare.as_str());
        if generic {
            let chosen = (self.browser)().map(|id| plain(&id));
            let own = self.list.iter().find(|a| Some(plain(&a.id)) == chosen);
            if let Some(app) = own {
                return vec![app.clone()];
            }
        }
        // Where the choice cannot be told, or a named one is not installed, one
        // of those the system comes with. Several of one name are asked about.
        for (kind, order) in [("browser", BROWSERS), ("mail", MAIL)] {
            let several = found.len() > 1 && (kind == "mail" || generic);
            if meant.contains(&kind) && (several || found.is_empty()) {
                let pick = order
                    .iter()
                    .find_map(|name| self.list.iter().find(|a| a.keys.iter().any(|k| k == name)));
                if let Some(app) = pick {
                    return vec![app.clone()];
                }
            }
        }
        found
    }
}

/// Each entry with the id that hides a later one of the same name. `None` is an
/// entry that says not to be shown.
fn walk(dir: &Path, depth: u8, watch: &mut watch::Watch, out: &mut Vec<(String, Option<App>)>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    watch.add(dir);
    for entry in entries.flatten() {
        let path = entry.path();
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        let file = entry.file_name().to_string_lossy().into_owned();
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        match ext {
            "desktop" => {
                if let Ok(text) = std::fs::read_to_string(&path) {
                    out.push((file.clone(), desktop(&file, &text)));
                }
            }
            "app" | "lnk" => {
                let mut keys = names(&stem);
                keys.extend(translated(&path));
                let app = App {
                    open: stem.clone(),
                    keys,
                    id: stem.clone(),
                    name: stem,
                };
                out.push((file, Some(app)));
            }
            _ if depth > 0 && path.is_dir() => walk(&path, depth - 1, watch, out),
            _ => {}
        }
    }
}

/// The folders a bundle keeps its names in, for the languages requests are
/// read in.
const TONGUES: &[&str] = &[
    "zh-Hans", "zh-Hant", "zh_CN", "zh_TW", "fr", "ko", "pl", "es", "es-419",
];

/// What a bundle is called in other languages, from its strings files.
fn translated(bundle: &Path) -> Vec<String> {
    let resources = bundle.join("Contents/Resources");
    let mut out = Vec::new();
    for tongue in TONGUES {
        let file = resources.join(format!("{tongue}.lproj/InfoPlist.strings"));
        let Ok(bytes) = std::fs::read(file) else {
            continue;
        };
        for line in text(&bytes).lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim().trim_matches('"');
            if matches!(key, "CFBundleDisplayName" | "CFBundleName") {
                let value = value.trim().trim_end_matches(';').trim_matches('"');
                out.push(plain(value));
            }
        }
    }
    out
}

/// A strings file as text: UTF-16 with a byte order mark, else UTF-8.
fn text(bytes: &[u8]) -> String {
    let wide = |unit: fn([u8; 2]) -> u16| {
        let pairs = bytes[2..].as_chunks::<2>().0;
        let units: Vec<u16> = pairs.iter().copied().map(unit).collect();
        String::from_utf16_lossy(&units)
    };
    match bytes {
        [0xff, 0xfe, ..] => wide(u16::from_le_bytes),
        [0xfe, 0xff, ..] => wide(u16::from_be_bytes),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// A name, and without the note in brackets after it.
fn names(name: &str) -> Vec<String> {
    let mut out = vec![plain(name)];
    if let Some((short, _)) = name.split_once(" (") {
        out.push(plain(short));
    }
    out
}

/// A desktop entry, by the freedesktop.org specification.
fn desktop(file: &str, text: &str) -> Option<App> {
    let mut inside = false;
    let (mut name, mut exec, mut keys) = (None, None, Vec::new());
    for line in text.lines() {
        if line.starts_with('[') {
            inside = line.trim() == "[Desktop Entry]";
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if !inside {
            continue;
        }
        let (key, value) = (key.trim(), value.trim());
        match key {
            "Name" => {
                name = Some(value.to_string());
                keys.extend(names(value));
            }
            "Exec" => exec = Some(value.to_string()),
            "Type" if value != "Application" => return None,
            "NoDisplay" | "Hidden" if value == "true" => return None,
            _ if key.starts_with("Name[") => keys.push(plain(value)),
            _ => {}
        }
    }
    let name = name?;
    Some(App {
        open: program(exec.as_deref()?).unwrap_or_else(|| file.to_string()),
        name,
        keys,
        id: file.to_string(),
    })
}

/// The program an `Exec` line runs, when running it alone is the application.
pub(crate) fn program(exec: &str) -> Option<String> {
    let first = exec.split_whitespace().next()?.trim_matches('"');
    let program = first.rsplit('/').next()?;
    let wrapper = matches!(
        program,
        "env" | "flatpak" | "snap" | "sh" | "bash" | "python" | "python3" | "gtk-launch" | "pkexec"
    );
    (!wrapper && !program.starts_with('-')).then(|| program.to_string())
}

fn roots() -> Vec<PathBuf> {
    let env = |key: &str| std::env::var_os(key).map(PathBuf::from);
    let home = env("HOME").or_else(|| env("USERPROFILE"));
    if cfg!(target_os = "macos") {
        home.map(|h| h.join("Applications"))
            .into_iter()
            .chain([
                "/Applications".into(),
                "/System/Applications".into(),
                // The simulators and tools Xcode carries inside itself.
                "/Applications/Xcode.app/Contents/Developer/Applications".into(),
            ])
            .collect()
    } else if cfg!(windows) {
        ["APPDATA", "ProgramData"]
            .iter()
            .filter_map(|k| env(k))
            .map(|d| d.join("Microsoft/Windows/Start Menu/Programs"))
            .collect()
    } else {
        let own = env("XDG_DATA_HOME").or_else(|| home.map(|h| h.join(".local/share")));
        let shared = std::env::var("XDG_DATA_DIRS")
            .ok()
            .filter(|d| !d.is_empty())
            .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
        own.clone()
            .into_iter()
            .chain(own.map(|d| d.join("flatpak/exports/share")))
            .chain(shared.split(':').map(PathBuf::from))
            .chain([
                "/var/lib/flatpak/exports/share".into(),
                "/var/lib/snapd/desktop".into(),
            ])
            .map(|d| d.join("applications"))
            .collect()
    }
}

/// The browser the person has chosen, as the system keeps it.
mod default {
    /// The desktop entry that opens a web address: the person's list first,
    /// then the system's.
    #[cfg(not(any(target_os = "macos", windows)))]
    pub fn browser() -> Option<String> {
        let var = |key: &str| std::env::var(key).ok().filter(|v| !v.is_empty());
        let home = var("HOME");
        let own = var("XDG_CONFIG_HOME").or_else(|| Some(format!("{}/.config", home.as_ref()?)));
        let shared = var("XDG_CONFIG_DIRS").unwrap_or_else(|| "/etc/xdg".into());
        let lists = own
            .into_iter()
            .chain(shared.split(':').map(str::to_string))
            .map(std::path::PathBuf::from)
            .chain(super::roots());
        lists
            .filter_map(|dir| std::fs::read_to_string(dir.join("mimeapps.list")).ok())
            .find_map(|list| chosen(&list))
    }

    /// The entry a `mimeapps.list` gives web addresses to.
    #[cfg(not(any(target_os = "macos", windows)))]
    pub(super) fn chosen(list: &str) -> Option<String> {
        let mut lines = list
            .lines()
            .skip_while(|l| l.trim() != "[Default Applications]");
        lines.next()?;
        let entries = lines
            .take_while(|l| !l.starts_with('['))
            .filter_map(|l| l.split_once('='))
            .filter(|(k, _)| {
                matches!(
                    k.trim(),
                    "x-scheme-handler/https" | "x-scheme-handler/http"
                )
            });
        let first = entries.filter_map(|(_, v)| v.split(';').next()).next()?;
        Some(first.trim().to_string()).filter(|v| !v.is_empty())
    }

    /// The name of the application Launch Services gives a web address to.
    #[cfg(target_os = "macos")]
    pub fn browser() -> Option<String> {
        use std::ffi::c_void;
        type Ref = *const c_void;
        const UTF8: u32 = 0x0800_0100;
        const VIEWER: u32 = 2;
        #[link(name = "CoreFoundation", kind = "framework")]
        extern "C" {
            fn CFURLCreateWithBytes(
                allocator: Ref,
                bytes: *const u8,
                length: isize,
                encoding: u32,
                base: Ref,
            ) -> Ref;
            fn CFURLGetFileSystemRepresentation(
                url: Ref,
                resolve: u8,
                buffer: *mut u8,
                room: isize,
            ) -> u8;
            fn CFRelease(object: Ref);
        }
        #[link(name = "CoreServices", kind = "framework")]
        extern "C" {
            fn LSCopyDefaultApplicationURLForURL(url: Ref, roles: u32, error: *mut Ref) -> Ref;
        }
        const PAGE: &[u8] = b"https://hanzo.ai";
        let mut path = [0u8; 1024];
        // SAFETY: the bytes and the buffer are live for their lengths, and what
        // is made here is released here.
        let found = unsafe {
            let page = CFURLCreateWithBytes(
                std::ptr::null(),
                PAGE.as_ptr(),
                PAGE.len() as isize,
                UTF8,
                std::ptr::null(),
            );
            if page.is_null() {
                return None;
            }
            let app = LSCopyDefaultApplicationURLForURL(page, VIEWER, std::ptr::null_mut());
            CFRelease(page);
            if app.is_null() {
                return None;
            }
            let ok = CFURLGetFileSystemRepresentation(app, 1, path.as_mut_ptr(), 1024);
            CFRelease(app);
            ok != 0
        };
        let end = path.iter().position(|b| *b == 0)?;
        let path = std::path::Path::new(std::str::from_utf8(path.get(..end)?).ok()?);
        found.then(|| path.file_stem()?.to_str().map(str::to_string))?
    }

    /// The name of the program Windows opens a web address with.
    #[cfg(windows)]
    pub fn browser() -> Option<String> {
        use windows_sys::Win32::UI::Shell::{AssocQueryStringW, ASSOCSTR_FRIENDLYAPPNAME};
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let (scheme, verb) = (wide("https"), wide("open"));
        let mut name = [0u16; 260];
        let mut len = name.len() as u32;
        // SAFETY: the strings end in NUL and `len` is the room in `name`.
        let result = unsafe {
            AssocQueryStringW(
                0,
                ASSOCSTR_FRIENDLYAPPNAME,
                scheme.as_ptr(),
                verb.as_ptr(),
                name.as_mut_ptr(),
                &mut len,
            )
        };
        let end = name.iter().position(|c| *c == 0)?;
        (result == 0)
            .then(|| String::from_utf16_lossy(&name[..end]))
            .filter(|n| !n.is_empty())
    }
}

#[cfg(target_os = "linux")]
mod watch {
    use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};
    use std::os::unix::ffi::OsStrExt as _;
    use std::path::Path;

    /// inotify, asked without waiting.
    #[derive(Default)]
    pub struct Watch(Option<OwnedFd>);

    impl Watch {
        pub fn add(&mut self, dir: &Path) {
            if self.0.is_none() {
                // SAFETY: a new descriptor, owned here when it is one.
                let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
                // SAFETY: `fd` is open and nothing else holds it.
                self.0 = (fd >= 0).then(|| unsafe { OwnedFd::from_raw_fd(fd) });
            }
            let (Some(fd), Ok(path)) =
                (&self.0, std::ffi::CString::new(dir.as_os_str().as_bytes()))
            else {
                return;
            };
            let mask = libc::IN_CREATE
                | libc::IN_DELETE
                | libc::IN_MOVED_FROM
                | libc::IN_MOVED_TO
                | libc::IN_CLOSE_WRITE
                | libc::IN_DELETE_SELF;
            // SAFETY: the path ends in NUL and outlives the call.
            unsafe { libc::inotify_add_watch(fd.as_raw_fd(), path.as_ptr(), mask) };
        }

        /// Whether anything happened since it was made. Without a watcher the
        /// answer is yes, so the list is never stale.
        pub fn changed(&mut self) -> bool {
            let Some(fd) = &self.0 else {
                return true;
            };
            let mut buffer = [0u8; 4096];
            // SAFETY: reads at most the buffer's length into it.
            let n = unsafe { libc::read(fd.as_raw_fd(), buffer.as_mut_ptr().cast(), buffer.len()) };
            n > 0
        }
    }
}

#[cfg(target_os = "macos")]
mod watch {
    use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};
    use std::os::unix::fs::OpenOptionsExt as _;
    use std::path::Path;

    /// kqueue on each directory, asked without waiting.
    #[derive(Default)]
    pub struct Watch {
        queue: Option<OwnedFd>,
        dirs: Vec<std::fs::File>,
    }

    impl Watch {
        pub fn add(&mut self, dir: &Path) {
            if self.queue.is_none() {
                // SAFETY: a new descriptor, owned here when it is one.
                let fd = unsafe { libc::kqueue() };
                // SAFETY: `fd` is open and nothing else holds it.
                self.queue = (fd >= 0).then(|| unsafe { OwnedFd::from_raw_fd(fd) });
            }
            let Some(queue) = &self.queue else {
                return;
            };
            let Ok(file) = std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_EVTONLY)
                .open(dir)
            else {
                return;
            };
            // SAFETY: an all-zero kevent is a valid one, then filled.
            let mut event: libc::kevent = unsafe { std::mem::zeroed() };
            event.ident = file.as_raw_fd() as libc::uintptr_t;
            event.filter = libc::EVFILT_VNODE;
            event.flags = libc::EV_ADD | libc::EV_CLEAR;
            event.fflags = libc::NOTE_WRITE | libc::NOTE_DELETE | libc::NOTE_RENAME;
            // SAFETY: one change, no events asked for.
            unsafe {
                libc::kevent(
                    queue.as_raw_fd(),
                    &event,
                    1,
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null(),
                )
            };
            self.dirs.push(file);
        }

        pub fn changed(&mut self) -> bool {
            let Some(queue) = &self.queue else {
                return true;
            };
            // SAFETY: an all-zero kevent is a valid place to write one.
            let mut event: libc::kevent = unsafe { std::mem::zeroed() };
            let now = libc::timespec {
                tv_sec: 0,
                tv_nsec: 0,
            };
            // SAFETY: room for one event, and a zero wait.
            let n = unsafe {
                libc::kevent(queue.as_raw_fd(), std::ptr::null(), 0, &mut event, 1, &now)
            };
            n != 0
        }
    }
}

#[cfg(windows)]
mod watch {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt as _;
    use std::path::Path;

    #[link(name = "kernel32")]
    extern "system" {
        fn FindFirstChangeNotificationW(path: *const u16, subtree: i32, filter: u32)
            -> *mut c_void;
        fn FindNextChangeNotification(handle: *mut c_void) -> i32;
        fn FindCloseChangeNotification(handle: *mut c_void) -> i32;
        fn WaitForSingleObject(handle: *mut c_void, millis: u32) -> u32;
    }

    /// Names of files and directories, and writes.
    const FILTER: u32 = 0x1 | 0x2 | 0x10;
    const SIGNALED: u32 = 0;

    /// A change notification for each directory, asked without waiting.
    #[derive(Default)]
    pub struct Watch(Vec<usize>);

    impl Watch {
        pub fn add(&mut self, dir: &Path) {
            let path: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
            // SAFETY: the path ends in NUL and outlives the call.
            let handle = unsafe { FindFirstChangeNotificationW(path.as_ptr(), 0, FILTER) };
            // INVALID_HANDLE_VALUE is all ones.
            if !handle.is_null() && handle as usize != usize::MAX {
                self.0.push(handle as usize);
            }
        }

        pub fn changed(&mut self) -> bool {
            if self.0.is_empty() {
                return true;
            }
            let mut changed = false;
            for &handle in &self.0 {
                let handle = handle as *mut c_void;
                // SAFETY: the handle is open until drop.
                if unsafe { WaitForSingleObject(handle, 0) } == SIGNALED {
                    // SAFETY: as above; re-arms it.
                    unsafe { FindNextChangeNotification(handle) };
                    changed = true;
                }
            }
            changed
        }
    }

    impl Drop for Watch {
        fn drop(&mut self) {
            for &handle in &self.0 {
                // SAFETY: opened by `add`, closed once.
                unsafe { FindCloseChangeNotification(handle as *mut c_void) };
            }
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
mod watch {
    use std::path::Path;

    /// No file events here, so the list is read at each request.
    #[derive(Default)]
    pub struct Watch;

    impl Watch {
        pub fn add(&mut self, _dir: &Path) {}
        pub fn changed(&mut self) -> bool {
            true
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::super::find::name;
    use super::*;

    fn entry(dir: &Path, file: &str, body: &str) {
        std::fs::write(
            dir.join(file),
            format!("[Desktop Entry]\nType=Application\n{body}\n"),
        )
        .expect("write");
    }

    fn opened(apps: &mut Apps, said: &str) -> Vec<String> {
        apps.find(&name(said, 0))
            .into_iter()
            .map(|a| a.open)
            .collect()
    }

    #[test]
    fn the_index_follows_the_directory() {
        let home = tempfile::tempdir().expect("dir");
        let dir = home.path().join("applications");
        // Not there yet: its parent is watched.
        let mut apps = Apps::new(vec![dir.clone()]);
        assert!(opened(&mut apps, "calculator").is_empty());
        std::fs::create_dir(&dir).expect("mkdir");
        entry(
            &dir,
            "org.gnome.Calculator.desktop",
            "Name=Calculator\nName[fr]=Calculatrice\nName[pl]=Kalkulator\nExec=/usr/bin/gnome-calculator %U",
        );
        entry(
            &dir,
            "hidden.desktop",
            "Name=Secret\nNoDisplay=true\nExec=x",
        );
        for said in ["calculator", "the calculatrice", "计算器", "calculadora"] {
            assert_eq!(opened(&mut apps, said), ["gnome-calculator"], "{said}");
        }
        assert!(opened(&mut apps, "secret").is_empty());
        let nested = dir.join("kde");
        std::fs::create_dir(&nested).expect("mkdir");
        entry(
            &nested,
            "a.desktop",
            "Name=GIMP\nExec=flatpak run org.gimp.GIMP",
        );
        assert_eq!(opened(&mut apps, "gimp"), ["a.desktop"]);
        entry(&nested, "b.desktop", "Name=Paint\nExec=paint");
        assert_eq!(opened(&mut apps, "paint"), ["paint"]);
        std::fs::remove_file(nested.join("b.desktop")).expect("remove");
        assert!(opened(&mut apps, "paint").is_empty());
        assert!(!apps.watch.changed(), "quiet until something happens");
    }
}

#[cfg(all(test, target_os = "linux"))]
mod browsers {
    use super::super::find::name;
    use super::*;

    fn installed(entries: &[(&str, &str)]) -> (Apps, tempfile::TempDir) {
        let dir = tempfile::tempdir().expect("dir");
        for (file, app) in entries {
            std::fs::write(
                dir.path().join(file),
                format!("[Desktop Entry]\nType=Application\nName={app}\nExec={file}-run\n"),
            )
            .expect("write");
        }
        (Apps::new(vec![dir.path().to_path_buf()]), dir)
    }

    fn found(apps: &mut Apps, said: &str) -> Vec<String> {
        apps.find(&name(said, 0))
            .into_iter()
            .map(|a| a.name)
            .collect()
    }

    #[test]
    fn a_browser_is_the_one_the_person_chose() {
        let (mut apps, _dir) = installed(&[
            ("brave.desktop", "Brave Web Browser"),
            ("firefox.desktop", "Firefox"),
        ]);
        apps.browser = || Some("brave.desktop".into());
        for said in ["browser", "the web browser"] {
            assert_eq!(found(&mut apps, said), ["Brave Web Browser"], "{said}");
        }
        assert_eq!(found(&mut apps, "firefox"), ["Firefox"]);
        // With none chosen, one of those the system comes with.
        apps.browser = || None;
        assert_eq!(found(&mut apps, "browser"), ["Firefox"]);
    }

    #[test]
    fn a_name_that_fits_several_equally_finds_them_all() {
        let (mut apps, _dir) = installed(&[
            ("a.desktop", "Chrome Beta"),
            ("b.desktop", "Chrome Canary"),
            ("c.desktop", "Code One"),
            ("d.desktop", "Code Two"),
        ]);
        assert_eq!(found(&mut apps, "chrome"), ["Chrome Beta", "Chrome Canary"]);
        assert_eq!(found(&mut apps, "code"), ["Code One", "Code Two"]);
    }

    #[test]
    fn the_list_of_defaults_gives_web_addresses_to_one_entry() {
        let list = "[Added Associations]\nx-scheme-handler/https=no.desktop;\n\n[Default Applications]\ntext/html=a.desktop\nx-scheme-handler/https=brave.desktop;firefox.desktop;\n";
        assert_eq!(default::chosen(list).as_deref(), Some("brave.desktop"));
        assert_eq!(default::chosen("[Default Applications]\n"), None);
    }
}
