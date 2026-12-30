//! A desktop of its own for what sends input: a virtual display with its own
//! home, bus, processes and no network, on Linux. Everything on it ends with
//! the program that asked for it.

use anyhow::{ensure, Context, Result};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const DISPLAY: &str = ":87";
const SOCKET: &str = "/tmp/.X11-unix/X87";
const HOME: &str = "/tmp/home";
const RUN: &str = "/tmp/run";

/// Runs this program again, with `args`, on a desktop of its own, and answers
/// whether it succeeded. `None` when this is that second run: the desktop is
/// up, and lasts until the program ends.
pub fn enter(args: &[String], out: &Path) -> Result<Option<bool>> {
    if std::env::var("DISPLAY").as_deref() == Ok(DISPLAY) {
        return raise().map(|()| None);
    }
    std::fs::create_dir_all(out)?;
    let program = std::env::current_exe()?;
    let status = Command::new("bwrap")
        .args(["--ro-bind", "/", "/", "--dev-bind", "/dev", "/dev"])
        .args(["--proc", "/proc", "--tmpfs", "/tmp", "--tmpfs", "/run/user"])
        .args(["--dir", HOME, "--perms", "0700", "--dir", RUN])
        .args(["--dir", "/tmp/.X11-unix", "--ro-bind"])
        .args([&program, &program])
        .arg("--bind")
        .args([out, out])
        .args(["--unshare-net", "--unshare-pid", "--unshare-ipc"])
        .args(["--die-with-parent", "--new-session", "--clearenv"])
        .args(["--setenv", "PATH", "/usr/local/bin:/usr/bin:/bin"])
        .args(["--setenv", "HOME", HOME, "--setenv", "XDG_RUNTIME_DIR", RUN])
        .args([
            "--setenv", "LANG", "C.UTF-8", "--setenv", "DISPLAY", DISPLAY,
        ])
        .args(["--setenv", "XDG_CURRENT_DESKTOP", "GNOME"])
        .args(["--setenv", "XDG_SESSION_TYPE", "x11"])
        .args(["--setenv", "GDK_BACKEND", "x11"])
        .args(["--setenv", "GTK_MODULES", "gail:atk-bridge"])
        .args(["--setenv", "GSETTINGS_BACKEND", "memory"])
        .args(["--setenv", "LIBGL_ALWAYS_SOFTWARE", "1"])
        .args(["dbus-run-session", "--"])
        .arg(&program)
        .args(args)
        .status()
        .context("a desktop of its own needs bubblewrap")?;
    Ok(Some(status.success()))
}

fn begin(program: &str, args: &[&str]) -> Result<Child> {
    Command::new(program)
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("a desktop of its own needs {program}"))
}

/// The display, then its accessibility, then the shell and its window manager.
fn raise() -> Result<()> {
    begin(
        "Xvfb",
        &[DISPLAY, "-screen", "0", "1600x1000x24", "-nolisten", "tcp"],
    )?;
    until("the display", || Path::new(SOCKET).exists())?;
    begin(
        "/usr/libexec/at-spi-bus-launcher",
        &["--launch-immediately"],
    )?;
    until("accessibility", || {
        call(
            &["org.a11y.Bus", "/org/a11y/bus", "org.a11y.Bus.GetAddress"],
            &[],
        )
        .is_some()
    })?;
    set(
        "org.a11y.Bus",
        "/org/a11y/bus",
        "org.a11y.Status",
        "IsEnabled",
        "true",
    )?;
    begin("gnome-shell", &["--x11", "--sm-disable"])?;
    // The shell is up once it has opened its overview, over every window.
    let [name, path] = ["org.gnome.Shell", "/org/gnome/Shell"];
    let open = || get(name, path, name, "OverviewActive");
    until("the shell", || open().contains("true"))?;
    set(name, path, name, "OverviewActive", "false")?;
    until("the desktop", || open().contains("false"))
}

fn until(what: &str, mut up: impl FnMut() -> bool) -> Result<()> {
    let from = Instant::now();
    while !up() {
        ensure!(
            from.elapsed() < Duration::from_secs(30),
            "{what} did not start"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}

/// Calls a method, given as a name, a path and a method, on the session bus.
fn call([name, path, method]: &[&str; 3], args: &[&str]) -> Option<String> {
    let out = Command::new("gdbus")
        .args(["call", "--session", "--timeout", "5", "--dest", name])
        .args(["--object-path", path, "--method", method])
        .args(args)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

fn get(name: &str, path: &str, face: &str, key: &str) -> String {
    let method = "org.freedesktop.DBus.Properties.Get";
    call(&[name, path, method], &[face, key]).unwrap_or_default()
}

fn set(name: &str, path: &str, face: &str, key: &str, value: &str) -> Result<()> {
    let method = "org.freedesktop.DBus.Properties.Set";
    call(&[name, path, method], &[face, key, &format!("<{value}>")])
        .map(drop)
        .with_context(|| format!("{face} {key} was not set"))
}
