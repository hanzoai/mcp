//! The processes under each terminal emulator: which pty each tab has, what
//! runs in its foreground, and where. Linux reads /proc, macOS libproc.

use super::mux::{self, Pane};
use crate::Act;
use anyhow::{bail, Result};

/// One process.
#[derive(Clone, Debug, Default)]
pub(crate) struct Process {
    pub pid: u32,
    pub ppid: u32,
    /// Process group.
    pub pgrp: u32,
    /// Foreground process group of its terminal.
    pub tpgid: u32,
    /// Its controlling pty, as a device path.
    pub tty: Option<String>,
    pub name: String,
    /// Start time in the platform's own units, to tell a reused pid apart.
    pub start: u64,
}

pub(crate) trait Table: Send {
    /// `roots` and everything descended from them.
    fn under(&mut self, roots: &[u32]) -> Vec<Process>;
    fn args(&mut self, pid: u32) -> Vec<String>;
    fn cwd(&mut self, pid: u32) -> Option<String>;
    /// The pty's window size in rows and columns.
    fn size(&mut self, tty: &str) -> Option<(u16, u16)>;
    fn host(&self) -> String;
    fn home(&self) -> String;
    /// This process.
    fn me(&self) -> u32;

    /// Every process there is.
    fn all(&mut self) -> Vec<Process> {
        Vec::new()
    }
    /// Unix seconds at which it started.
    fn started(&mut self, _: &Process) -> u64 {
        0
    }
    /// Processor time it has used, in milliseconds.
    fn cpu(&mut self, _: u32) -> u64 {
        0
    }
    /// One variable of a process's environment.
    fn env(&mut self, _: u32, _: &str) -> Option<String> {
        None
    }
    /// The end of what a process writes to a file, when it writes to one.
    fn output(&mut self, _: u32) -> Option<String> {
        None
    }
    /// The panes of the `tmux` and `screen` servers among `all`.
    fn panes(&mut self, _: &[Process]) -> Vec<Pane> {
        Vec::new()
    }
    /// The last `lines` of a pane.
    fn capture(&mut self, _: &Pane, _: usize) -> Option<String> {
        None
    }
    /// Sends text or one key to a pane.
    fn press(&mut self, _: &Pane, _: &Act) -> Result<()> {
        bail!("this pane takes no input")
    }
    /// Asks a process, or with a negative id its group, to end.
    fn end(&mut self, _: i64) -> Result<()> {
        bail!("processes cannot be ended here")
    }
    /// Starts `program` in `folder` in a new detached session; gives the pid
    /// its pane runs.
    fn start(&mut self, _: &str, _: &str) -> Result<u32> {
        bail!("nothing can be started here")
    }
}

/// The running system.
#[derive(Default)]
pub(crate) struct System {
    /// Parent of every pid seen, so that only new processes are read.
    #[cfg(target_os = "linux")]
    parents: std::collections::HashMap<u32, u32>,
    #[cfg(target_os = "linux")]
    scans: u32,
}

/// Every process reachable downward from `roots`, given each pid's parent.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn descend(roots: &[u32], parents: &std::collections::HashMap<u32, u32>) -> Vec<u32> {
    let mut children: std::collections::HashMap<u32, Vec<u32>> = Default::default();
    for (&pid, &parent) in parents {
        children.entry(parent).or_default().push(pid);
    }
    let mut seen = std::collections::HashSet::new();
    let mut queue = roots.to_vec();
    let mut out = Vec::new();
    while let Some(pid) = queue.pop() {
        if seen.insert(pid) {
            out.push(pid);
            queue.extend(children.get(&pid).into_iter().flatten());
        }
    }
    out.sort_unstable();
    out
}

#[cfg(unix)]
pub(crate) fn host() -> String {
    let mut buf = [0u8; 256];
    // SAFETY: the buffer is writable for the length given.
    if unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) } != 0 {
        return String::new();
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

/// Reads the size from the pty without becoming its controlling terminal and
/// without reading or writing any of its bytes.
#[cfg(unix)]
fn winsize(tty: &str) -> Option<(u16, u16)> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOCTTY | libc::O_NONBLOCK)
        .open(tty)
        .ok()?;
    let mut size = libc::winsize {
        ws_row: 0,
        ws_col: 0,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: TIOCGWINSZ writes one winsize through the pointer.
    let rc = unsafe { libc::ioctl(file.as_raw_fd(), libc::TIOCGWINSZ, &mut size) };
    (rc == 0 && size.ws_col > 0).then_some((size.ws_row, size.ws_col))
}

#[cfg(target_os = "linux")]
fn stat(pid: u32) -> Option<Process> {
    parse_stat(
        pid,
        &std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?,
    )
}

/// Clock ticks a second, the unit `/proc` counts in.
#[cfg(target_os = "linux")]
fn ticks() -> u64 {
    // SAFETY: sysconf takes an integer.
    u64::try_from(unsafe { libc::sysconf(libc::_SC_CLK_TCK) })
        .ok()
        .filter(|&t| t > 0)
        .unwrap_or(100)
}

/// The value of `name` among `KEY=value` entries.
fn value<'a>(mut entries: impl Iterator<Item = &'a str>, name: &str) -> Option<String> {
    entries.find_map(|one| Some(one.strip_prefix(name)?.strip_prefix('=')?.to_string()))
}

#[cfg(target_os = "linux")]
fn environment(pid: u32, name: &str) -> Option<String> {
    let raw = std::fs::read(format!("/proc/{pid}/environ")).ok()?;
    let entries = raw.split(|&b| b == 0);
    value(entries.filter_map(|e| std::str::from_utf8(e).ok()), name)
}

#[cfg(target_os = "macos")]
fn environment(pid: u32, name: &str) -> Option<String> {
    let (count, parts) = mac::block(pid);
    value(parts.iter().skip(count).map(String::as_str), name)
}

#[cfg(target_os = "linux")]
pub(crate) fn parse_stat(pid: u32, text: &str) -> Option<Process> {
    // The name is in parentheses and may itself hold spaces or parentheses.
    let open = text.find('(')?;
    let close = text.rfind(')')?;
    let name = text.get(open + 1..close)?.to_string();
    let rest: Vec<&str> = text.get(close + 1..)?.split_whitespace().collect();
    let num = |i: usize| rest.get(i).and_then(|v| v.parse::<i64>().ok());
    let tty = num(4)?;
    let major = (tty >> 8) & 0xfff;
    let minor = (tty & 0xff) | ((tty >> 12) & 0xfff00);
    Some(Process {
        pid,
        ppid: num(1)? as u32,
        pgrp: num(2)? as u32,
        tpgid: num(5)?.max(0) as u32,
        tty: (136..=143)
            .contains(&major)
            .then(|| format!("/dev/pts/{}", (major - 136) * 256 + minor)),
        name,
        start: num(19)? as u64,
    })
}

#[cfg(target_os = "linux")]
impl Table for System {
    fn under(&mut self, roots: &[u32]) -> Vec<Process> {
        let Ok(dir) = std::fs::read_dir("/proc") else {
            return Vec::new();
        };
        let pids: std::collections::HashSet<u32> = dir
            .flatten()
            .filter_map(|e| e.file_name().to_str()?.parse().ok())
            .collect();
        // A pid can be reused between scans; read everything again now and then.
        self.scans = self.scans.wrapping_add(1);
        if self.scans.is_multiple_of(60) {
            self.parents.clear();
        }
        self.parents.retain(|pid, _| pids.contains(pid));
        for &pid in &pids {
            if let std::collections::hash_map::Entry::Vacant(new) = self.parents.entry(pid) {
                if let Some(p) = stat(pid) {
                    new.insert(p.ppid);
                }
            }
        }
        descend(roots, &self.parents)
            .into_iter()
            .filter_map(stat)
            .collect()
    }
    fn all(&mut self) -> Vec<Process> {
        let Ok(dir) = std::fs::read_dir("/proc") else {
            return Vec::new();
        };
        dir.flatten()
            .filter_map(|e| e.file_name().to_str()?.parse().ok())
            .filter_map(stat)
            .collect()
    }
    fn started(&mut self, p: &Process) -> u64 {
        let boot = std::fs::read_to_string("/proc/stat")
            .ok()
            .and_then(|s| {
                s.lines()
                    .find_map(|l| l.strip_prefix("btime ")?.parse().ok())
            })
            .unwrap_or(0u64);
        boot + p.start / ticks()
    }
    fn cpu(&mut self, pid: u32) -> u64 {
        let text = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
        let rest = text.rsplit_once(')').map_or("", |(_, r)| r);
        let spent: u64 = rest
            .split_whitespace()
            .skip(11)
            .take(2)
            .filter_map(|v| v.parse::<u64>().ok())
            .sum();
        spent * 1000 / ticks()
    }
    fn output(&mut self, pid: u32) -> Option<String> {
        use std::io::{Read, Seek, SeekFrom};
        const END: u64 = 16 * 1024;
        let path = format!("/proc/{pid}/fd/1");
        if !std::fs::metadata(&path).ok()?.is_file() {
            return None;
        }
        let mut file = std::fs::File::open(path).ok()?;
        let length = file.seek(SeekFrom::End(0)).ok()?;
        file.seek(SeekFrom::Start(length.saturating_sub(END)))
            .ok()?;
        let mut out = Vec::new();
        file.take(END).read_to_end(&mut out).ok()?;
        Some(String::from_utf8_lossy(&out).into_owned())
    }
    fn env(&mut self, pid: u32, name: &str) -> Option<String> {
        environment(pid, name)
    }
    fn panes(&mut self, all: &[Process]) -> Vec<Pane> {
        mux::panes(self, all)
    }
    fn capture(&mut self, pane: &Pane, lines: usize) -> Option<String> {
        mux::capture(pane, lines)
    }
    fn press(&mut self, pane: &Pane, act: &Act) -> Result<()> {
        mux::press(pane, act)
    }
    fn start(&mut self, folder: &str, program: &str) -> Result<u32> {
        mux::start(folder, program)
    }
    fn end(&mut self, id: i64) -> Result<()> {
        let id = libc::pid_t::try_from(id)?;
        // SAFETY: kill takes two integers.
        if unsafe { libc::kill(id, libc::SIGTERM) } != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok(())
    }
    fn args(&mut self, pid: u32) -> Vec<String> {
        let raw = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
        raw.split(|&b| b == 0)
            .filter(|a| !a.is_empty())
            .map(|a| String::from_utf8_lossy(a).into_owned())
            .collect()
    }
    fn cwd(&mut self, pid: u32) -> Option<String> {
        std::fs::read_link(format!("/proc/{pid}/cwd"))
            .ok()
            .map(|p| p.to_string_lossy().into_owned())
    }
    fn size(&mut self, tty: &str) -> Option<(u16, u16)> {
        winsize(tty)
    }
    fn host(&self) -> String {
        host()
    }
    fn home(&self) -> String {
        std::env::var("HOME").unwrap_or_default()
    }
    fn me(&self) -> u32 {
        std::process::id()
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use super::Process;
    use std::ffi::{c_void, CStr};

    /// `struct proc_bsdshortinfo`, readable for processes of any user. `login`
    /// runs as root between a terminal and the person's shell.
    #[repr(C)]
    struct Short {
        pid: u32,
        ppid: u32,
        pgid: u32,
        status: u32,
        comm: [libc::c_char; 16],
        flags: u32,
        ids: [u32; 6],
        rfu: u32,
    }
    const SHORT: libc::c_int = 13;

    fn info<T>(pid: u32, flavor: libc::c_int) -> Option<T> {
        let size = std::mem::size_of::<T>() as libc::c_int;
        let mut out = std::mem::MaybeUninit::<T>::zeroed();
        // SAFETY: the buffer holds `size` bytes, and T is plain integers.
        unsafe {
            let n = libc::proc_pidinfo(
                pid as libc::c_int,
                flavor,
                0,
                out.as_mut_ptr().cast::<c_void>(),
                size,
            );
            (n == size).then(|| out.assume_init())
        }
    }

    fn text(chars: &[libc::c_char]) -> String {
        chars
            .iter()
            .take_while(|&&c| c != 0)
            .map(|&c| c as u8 as char)
            .collect()
    }

    pub fn parent(pid: u32) -> Option<u32> {
        info::<Short>(pid, SHORT).map(|i| i.ppid)
    }

    pub fn process(pid: u32) -> Option<Process> {
        if let Some(i) = info::<libc::proc_bsdinfo>(pid, libc::PROC_PIDTBSDINFO) {
            return Some(Process {
                pid,
                ppid: i.pbi_ppid,
                pgrp: i.pbi_pgid,
                tpgid: i.e_tpgid,
                tty: device(i.e_tdev),
                name: text(&i.pbi_comm),
                start: i.pbi_start_tvsec * 1_000_000 + i.pbi_start_tvusec,
            });
        }
        let s = info::<Short>(pid, SHORT)?;
        Some(Process {
            pid,
            ppid: s.ppid,
            pgrp: s.pgid,
            name: text(&s.comm),
            ..Process::default()
        })
    }

    fn device(dev: u32) -> Option<String> {
        if dev == u32::MAX || dev == 0 {
            return None;
        }
        // SAFETY: devname returns a static string or null.
        unsafe {
            let name = libc::devname(dev as libc::dev_t, libc::S_IFCHR);
            (!name.is_null()).then(|| format!("/dev/{}", CStr::from_ptr(name).to_string_lossy()))
        }
    }

    pub fn pids() -> Vec<u32> {
        // SAFETY: a null buffer asks for the count.
        let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
        let mut pids = vec![0 as libc::pid_t; count.max(0) as usize + 64];
        let bytes = (pids.len() * std::mem::size_of::<libc::pid_t>()) as libc::c_int;
        // SAFETY: the buffer holds `bytes` bytes.
        let n = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
        pids.truncate(n.max(0) as usize);
        pids.into_iter()
            .filter(|&p| p > 0)
            .map(|p| p as u32)
            .collect()
    }

    /// The kernel counts in its own time units.
    #[allow(deprecated)]
    pub fn cpu(pid: u32) -> u64 {
        let Some(i) = info::<libc::proc_taskinfo>(pid, libc::PROC_PIDTASKINFO) else {
            return 0;
        };
        let mut base = libc::mach_timebase_info { numer: 0, denom: 0 };
        // SAFETY: the call fills the struct it is given.
        unsafe { libc::mach_timebase_info(&mut base) };
        let units = u128::from(i.pti_total_user) + u128::from(i.pti_total_system);
        let ns = units * u128::from(base.numer) / u128::from(base.denom.max(1));
        u64::try_from(ns / 1_000_000).unwrap_or(u64::MAX)
    }

    pub fn cwd(pid: u32) -> Option<String> {
        let i = info::<libc::proc_vnodepathinfo>(pid, libc::PROC_PIDVNODEPATHINFO)?;
        let path: Vec<u8> = i
            .pvi_cdir
            .vip_path
            .iter()
            .flatten()
            .take_while(|&&c| c != 0)
            .map(|&c| c as u8)
            .collect();
        (!path.is_empty()).then(|| String::from_utf8_lossy(&path).into_owned())
    }

    /// KERN_PROCARGS2: argc, the executable path, padding, then the arguments.
    pub fn args(pid: u32) -> Vec<String> {
        let (count, mut parts) = block(pid);
        parts.truncate(count);
        parts
    }

    /// The argument count, then the arguments and the environment.
    pub fn block(pid: u32) -> (usize, Vec<String>) {
        let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid as libc::c_int];
        let mut len: libc::size_t = 0;
        // SAFETY: a null buffer asks for the length.
        if unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                3,
                std::ptr::null_mut(),
                &mut len,
                std::ptr::null_mut(),
                0,
            )
        } != 0
        {
            return (0, Vec::new());
        }
        let mut buf = vec![0u8; len];
        // SAFETY: the buffer holds `len` bytes.
        if unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                3,
                buf.as_mut_ptr().cast(),
                &mut len,
                std::ptr::null_mut(),
                0,
            )
        } != 0
        {
            return (0, Vec::new());
        }
        buf.truncate(len);
        let Some((head, rest)) = buf.split_first_chunk::<4>() else {
            return (0, Vec::new());
        };
        let argc = i32::from_ne_bytes(*head).max(0) as usize;
        let mut parts = rest.split(|&b| b == 0);
        parts.next();
        let parts = parts
            .filter(|p| !p.is_empty())
            .map(|p| String::from_utf8_lossy(p).into_owned())
            .collect();
        (argc, parts)
    }
}

#[cfg(target_os = "macos")]
impl Table for System {
    fn under(&mut self, roots: &[u32]) -> Vec<Process> {
        let parents = mac::pids()
            .into_iter()
            .filter_map(|p| Some((p, mac::parent(p)?)))
            .collect();
        descend(roots, &parents)
            .into_iter()
            .filter_map(mac::process)
            .collect()
    }
    fn all(&mut self) -> Vec<Process> {
        mac::pids().into_iter().filter_map(mac::process).collect()
    }
    fn started(&mut self, p: &Process) -> u64 {
        p.start / 1_000_000
    }
    fn cpu(&mut self, pid: u32) -> u64 {
        mac::cpu(pid)
    }
    fn env(&mut self, pid: u32, name: &str) -> Option<String> {
        environment(pid, name)
    }
    fn panes(&mut self, all: &[Process]) -> Vec<Pane> {
        mux::panes(self, all)
    }
    fn capture(&mut self, pane: &Pane, lines: usize) -> Option<String> {
        mux::capture(pane, lines)
    }
    fn press(&mut self, pane: &Pane, act: &Act) -> Result<()> {
        mux::press(pane, act)
    }
    fn start(&mut self, folder: &str, program: &str) -> Result<u32> {
        mux::start(folder, program)
    }
    fn end(&mut self, id: i64) -> Result<()> {
        let id = libc::pid_t::try_from(id)?;
        // SAFETY: kill takes two integers.
        if unsafe { libc::kill(id, libc::SIGTERM) } != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok(())
    }
    fn args(&mut self, pid: u32) -> Vec<String> {
        mac::args(pid)
    }
    fn cwd(&mut self, pid: u32) -> Option<String> {
        mac::cwd(pid)
    }
    fn size(&mut self, tty: &str) -> Option<(u16, u16)> {
        winsize(tty)
    }
    fn host(&self) -> String {
        host()
    }
    fn home(&self) -> String {
        std::env::var("HOME").unwrap_or_default()
    }
    fn me(&self) -> u32 {
        std::process::id()
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(crate) fn host() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_default()
}

/// Windows has no ptys: a console's processes cannot be tied to a tab, so no
/// terminal there ever gets a `tty` and none is typed into. Screens are still
/// read and classified.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
impl Table for System {
    fn under(&mut self, _roots: &[u32]) -> Vec<Process> {
        Vec::new()
    }
    fn args(&mut self, _pid: u32) -> Vec<String> {
        Vec::new()
    }
    fn cwd(&mut self, _pid: u32) -> Option<String> {
        None
    }
    fn size(&mut self, _tty: &str) -> Option<(u16, u16)> {
        None
    }
    fn host(&self) -> String {
        host()
    }
    fn home(&self) -> String {
        std::env::var("USERPROFILE").unwrap_or_default()
    }
    fn me(&self) -> u32 {
        std::process::id()
    }
}
